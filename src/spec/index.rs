//! Build and validate `index.json` from a spec repository.

use crate::spec::{
    Fatal, INDEX_FORMAT, Problem, SpecResult,
    parse::{
        ComponentDef, Decision, Statement, Term, is_decision_path, parse_components,
        parse_decision, parse_statements, parse_terms,
    },
    pattern::{IgnorePattern, inside_match},
    render_sorted_json, sha256_hex,
    words::{blank_quotes, matches, words},
};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::{Command, Stdio};

pub const LANGUAGES: &[&str] = &[
    "bash",
    "c",
    "clojure",
    "cpp",
    "csharp",
    "css",
    "dart",
    "elixir",
    "erlang",
    "fish",
    "fsharp",
    "go",
    "haskell",
    "html",
    "java",
    "javascript",
    "js",
    "jsx",
    "kotlin",
    "lean",
    "lua",
    "objc",
    "objective-c",
    "objectivec",
    "ocaml",
    "perl",
    "php",
    "powershell",
    "python",
    "ruby",
    "rust",
    "scala",
    "shell",
    "sql",
    "swift",
    "tla",
    "ts",
    "tsx",
    "typescript",
    "zig",
    "zsh",
];

const EXEMPT_FIELDS: &[&str] = &["was", "kept", "note", "ignore"];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TermEntry {
    pub file: String,
    pub ignore: Vec<String>,
    pub kept: Option<String>,
    pub line: usize,
    pub never: Vec<String>,
    pub note: Vec<String>,
    pub since: String,
    pub source: String,
    pub status: String,
    pub text: String,
    pub was: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatementEntry {
    pub applies: Vec<String>,
    pub critical: bool,
    pub editorial: Vec<String>,
    pub evidence: Vec<String>,
    pub file: String,
    pub hash: String,
    pub line: usize,
    pub note: Vec<String>,
    #[serde(rename = "replaced-by")]
    pub replaced_by: Option<String>,
    pub source: String,
    pub status: String,
    pub text: String,
    pub version: u64,
    pub was: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexData {
    pub areas: Vec<String>,
    pub components: BTreeMap<String, ComponentDef>,
    pub format: u64,
    pub statements: BTreeMap<String, StatementEntry>,
    pub terms: BTreeMap<String, TermEntry>,
}

#[derive(Clone, Debug)]
pub struct Spec {
    pub terms: Vec<Term>,
    pub statements: Vec<Statement>,
    pub components: IndexMap<String, ComponentDef>,
    pub areas: Vec<String>,
    pub decisions: BTreeMap<String, Decision>,
    pub problems: Vec<Problem>,
}

pub fn is_spec_repository(root: &Path) -> bool {
    root.join("glossary.md").is_file() && root.join("components.json").is_file()
}

pub fn text_hash(text: &str) -> String {
    format!("sha256:{}", sha256_hex(text.as_bytes()))
}

pub fn term_key(name: &str) -> String {
    name.to_lowercase().replace(' ', "-")
}

fn read_source_utf8(root: &Path, rel: &str) -> SpecResult<String> {
    let data = super::scan::read_bytes(root, rel, crate::storage::MAX_FILE).map_err(|why| {
        Fatal::one(Problem::new(
            rel,
            1,
            format!("cannot read {rel}: {why}"),
            "use a regular source file up to 8 MiB",
        ))
    })?;
    match std::str::from_utf8(&data) {
        Ok(s) => Ok(s.strip_prefix('\u{feff}').unwrap_or(s).to_owned()),
        Err(err) => {
            let pos = err.valid_up_to();
            let line = data[..pos].iter().filter(|&&b| b == b'\n').count() + 1;
            let byte = data[pos];
            Err(Fatal::one(Problem::new(
                rel,
                line,
                format!("byte 0x{byte:02x} is not UTF-8"),
                format!("save {rel} as UTF-8"),
            )))
        }
    }
}

fn sorted_md_files(dir: &Path) -> SpecResult<Vec<String>> {
    if !dir.is_dir() {
        return Ok(Vec::new());
    }
    let rd = std::fs::read_dir(dir).map_err(|err| {
        let rel = dir.file_name().and_then(|s| s.to_str()).unwrap_or(".");
        Fatal::one(Problem::new(
            rel,
            1,
            format!("cannot read {rel}: {err}"),
            format!("make {rel} a readable directory"),
        ))
    })?;
    let mut names = Vec::new();
    for entry in rd {
        let entry = entry.map_err(|err| {
            Fatal::one(Problem::new(
                ".",
                1,
                format!("cannot read directory entry: {err}"),
                "check directory permissions",
            ))
        })?;
        if let Some(name) = entry.file_name().to_str()
            && name.ends_with(".md")
        {
            names.push(name.to_owned());
        }
    }
    names.sort();
    Ok(names)
}

pub fn load_spec(root: &Path) -> SpecResult<Spec> {
    let mut problems = Vec::new();
    let components_text = read_source_utf8(root, "components.json")?;
    let (components, areas, more) = parse_components("components.json", &components_text);
    problems.extend(more);

    let glossary_text = read_source_utf8(root, "glossary.md")?;
    let (terms, more) = parse_terms("glossary.md", &glossary_text);
    problems.extend(more);

    let mut statements = Vec::new();
    for name in sorted_md_files(&root.join("behaviour"))? {
        let rel = format!("behaviour/{name}");
        let body = read_source_utf8(root, &rel)?;
        let (stmts, more) = parse_statements(&rel, &body);
        statements.extend(stmts);
        problems.extend(more);
    }

    let mut decisions: BTreeMap<String, Decision> = BTreeMap::new();
    for name in sorted_md_files(&root.join("decisions"))? {
        let rel = format!("decisions/{name}");
        let body = read_source_utf8(root, &rel)?;
        let (decision, more) = parse_decision(&rel, &name, &body);
        problems.extend(more);
        let Some(decision) = decision else {
            continue;
        };
        if let Some(existing) = decisions.get(&decision.number) {
            problems.push(Problem::new(
                &rel,
                1,
                format!(
                    "decision number {} is also used by {}",
                    decision.number, existing.file
                ),
                "give this decision the next unused number",
            ));
        } else {
            decisions.insert(decision.number.clone(), decision);
        }
    }

    let mut spec = Spec {
        terms,
        statements,
        components,
        areas,
        decisions,
        problems,
    };
    apply_spec_rules(&mut spec);
    Ok(spec)
}

fn apply_spec_rules(spec: &mut Spec) {
    let decision_files: BTreeSet<String> =
        spec.decisions.values().map(|d| d.file.clone()).collect();

    for d in spec.decisions.values() {
        if !d.superseded_by.is_empty() && !spec.decisions.contains_key(&d.superseded_by) {
            spec.problems.push(Problem::new(
                &d.file,
                d.status_line,
                format!("superseded by {}, which does not exist", d.superseded_by),
                "name an existing decision number",
            ));
        }
    }

    let check_source = |file: &str, value: &str, line: usize, problems: &mut Vec<Problem>| {
        if !value.is_empty() && is_decision_path(value) && !decision_files.contains(value) {
            problems.push(Problem::new(
                file,
                line,
                format!("source {value} does not exist"),
                format!("add the decision record {value}, or point the source at an existing one"),
            ));
        }
    };

    let mut by_name: IndexMap<String, usize> = IndexMap::new();
    for (idx, term) in spec.terms.iter().enumerate() {
        let key = term_key(&term.name);
        if let Some(&first_idx) = by_name.get(&key) {
            let first = &spec.terms[first_idx];
            spec.problems.push(Problem::new(
                &term.file,
                term.line,
                format!("term \"{}\" is defined twice", term.name),
                format!("merge it with the entry at {}:{}", first.file, first.line),
            ));
        } else {
            by_name.insert(key, idx);
        }
        check_source(
            &term.file,
            &term.source.0,
            term.source.1,
            &mut spec.problems,
        );
    }

    let mut retired: IndexMap<String, usize> = IndexMap::new();
    for (idx, term) in spec.terms.iter().enumerate() {
        for (name, line) in &term.was {
            if let Some(&owner_idx) = retired.get(name)
                && owner_idx != idx
            {
                spec.problems.push(Problem::new(
                    &term.file,
                    *line,
                    format!(
                        "retired name \"{name}\" is also retired by term[{}]",
                        spec.terms[owner_idx].name
                    ),
                    "record each retired name under one term",
                ));
            }
            retired.entry(name.clone()).or_insert(idx);
            let rkey = term_key(name);
            if let Some(&cur_idx) = by_name.get(&rkey) {
                spec.problems.push(Problem::new(
                    &term.file,
                    *line,
                    format!(
                        "retired name \"{name}\" is the name of term[{}]",
                        spec.terms[cur_idx].name
                    ),
                    "a current term cannot also be a retired name; remove one of them",
                ));
            }
        }
    }

    let term_segments: BTreeSet<String> = spec.terms.iter().map(|t| term_key(&t.name)).collect();
    let mut repositories = BTreeSet::new();
    for comp in spec.components.values() {
        for repo in &comp.repositories {
            if let Some((_, repo_name)) = repo.split_once('/') {
                repositories.insert(repo_name.to_lowercase());
            }
        }
    }

    let mut by_id: IndexMap<String, usize> = IndexMap::new();
    for (idx, stmt) in spec.statements.iter().enumerate() {
        if let Some(&first_idx) = by_id.get(&stmt.id) {
            let first = &spec.statements[first_idx];
            spec.problems.push(Problem::new(
                &stmt.file,
                stmt.line,
                format!("statement id {} is used twice", stmt.id),
                format!(
                    "ids are never reused; give this statement a new id (first use at {}:{})",
                    first.file, first.line
                ),
            ));
        } else {
            by_id.insert(stmt.id.clone(), idx);
        }
    }

    let mut former: IndexMap<String, usize> = IndexMap::new();
    for (idx, stmt) in spec.statements.iter().enumerate() {
        for (old, line) in &stmt.was {
            if by_id.contains_key(old) {
                spec.problems.push(Problem::new(
                    &stmt.file,
                    *line,
                    format!(
                        "former id {old} of {} is the id of a current statement",
                        stmt.id
                    ),
                    "ids are never reused; remove the 'was' field or rename the other statement",
                ));
            }
            if let Some(&owner_idx) = former.get(old)
                && owner_idx != idx
            {
                spec.problems.push(Problem::new(
                    &stmt.file,
                    *line,
                    format!(
                        "former id {old} is also claimed by {}",
                        spec.statements[owner_idx].id
                    ),
                    "record a former id under one statement",
                ));
            }
            former.entry(old.clone()).or_insert(idx);
        }
    }

    let known_components: Vec<&str> = spec.components.keys().map(String::as_str).collect();
    let mut sorted_components = known_components;
    sorted_components.sort_unstable();

    for stmt in &spec.statements {
        let segments: Vec<&str> = stmt.id.split('.').collect();
        if let Some(&first_seg) = segments.first()
            && !term_segments.contains(first_seg)
            && !spec.areas.iter().any(|a| a == first_seg)
        {
            spec.problems.push(Problem::new(
                &stmt.file,
                stmt.line,
                format!(
                    "first segment \"{first_seg}\" of {} is neither a glossary term nor an area",
                    stmt.id
                ),
                "start the id with a term (lowercase, spaces as hyphens) or add the area to components.json",
            ));
        }
        for seg in &segments {
            if repositories.contains(*seg) {
                spec.problems.push(Problem::new(
                    &stmt.file,
                    stmt.line,
                    format!("segment \"{seg}\" of {} names a repository", stmt.id),
                    "name the behaviour, not where it lives",
                ));
            } else if LANGUAGES.contains(seg) {
                spec.problems.push(Problem::new(
                    &stmt.file,
                    stmt.line,
                    format!("segment \"{seg}\" of {} names a language", stmt.id),
                    "name the behaviour, not the language that implements it",
                ));
            }
        }
        for comp in &stmt.applies {
            if !spec.components.contains_key(comp) {
                spec.problems.push(Problem::new(
                    &stmt.file,
                    stmt.applies_line,
                    format!("unknown component \"{comp}\" in {}", stmt.id),
                    format!(
                        "use components from components.json: {}",
                        sorted_components.join(", ")
                    ),
                ));
            }
        }
        check_source(
            &stmt.file,
            &stmt.source.0,
            stmt.source.1,
            &mut spec.problems,
        );
        if let Some((target, line)) = &stmt.replaced_by {
            if stmt.status != "retired" {
                spec.problems.push(Problem::new(
                    &stmt.file,
                    *line,
                    format!(
                        "{} has replaced-by but its status is {}",
                        stmt.id, stmt.status
                    ),
                    "set '- status: retired' or remove replaced-by",
                ));
            }
            if target == &stmt.id {
                spec.problems.push(Problem::new(
                    &stmt.file,
                    *line,
                    format!("{} is replaced by itself", stmt.id),
                    "name the statement that took over",
                ));
            } else if !by_id.contains_key(target) {
                let hint = former
                    .get(target)
                    .map(|&idx| format!(" (it was renamed to {})", spec.statements[idx].id))
                    .unwrap_or_default();
                spec.problems.push(Problem::new(
                    &stmt.file,
                    *line,
                    format!("replaced-by {target} does not exist{hint}"),
                    "name the current id of the statement that took over",
                ));
            }
        }
    }

    struct RuledRetired<'a> {
        retired_name: &'a str,
        owner_name: &'a str,
        owner_since: &'a str,
        patterns: &'a [IgnorePattern],
    }

    let ruled: Vec<RuledRetired<'_>> = spec
        .terms
        .iter()
        .filter(|t| t.status == "ruled")
        .flat_map(|t| {
            t.was.iter().map(move |(w, _)| RuledRetired {
                retired_name: w.as_str(),
                owner_name: t.name.as_str(),
                owner_since: t.since.as_str(),
                patterns: &t.compiled_ignore,
            })
        })
        .collect();

    if ruled.is_empty() {
        return;
    }

    let mut extra_problems = Vec::new();
    let check_entry = |is_term: bool,
                       own: &str,
                       file: &str,
                       entry_line: usize,
                       body: &[(usize, String)],
                       fields: &[(String, String, usize)],
                       problems: &mut Vec<Problem>| {
        for (word, a, b) in words(own) {
            for r in &ruled {
                if matches(&word, r.retired_name) && !inside_match(r.patterns, own, a, b) {
                    let kind = if is_term { "term name" } else { "id" };
                    let extra_fix = if is_term {
                        ""
                    } else {
                        ", and keep the old id under '- was:' if it was built before"
                    };
                    problems.push(
                        Problem::new(
                            file,
                            entry_line,
                            format!("{kind} {own} holds the retired name \"{}\"", r.retired_name),
                            format!("use \"{}\" in the {kind}{extra_fix}", r.owner_name),
                        )
                        .with_detail(format!(
                            "glossary: {} (was \"{}\" until {})",
                            r.owner_name, r.retired_name, r.owner_since
                        )),
                    );
                }
            }
        }
        let label = if is_term {
            format!("term[{own}]")
        } else {
            format!("spec[{own}]")
        };
        let all_lines = body.iter().map(|(n, l)| (*n, l.as_str())).chain(
            fields
                .iter()
                .filter(|(k, _, _)| !EXEMPT_FIELDS.contains(&k.as_str()))
                .map(|(_, v, n)| (*n, v.as_str())),
        );
        for (number, text) in all_lines {
            let blanked = blank_quotes(text);
            for (word, a, b) in words(&blanked) {
                for r in &ruled {
                    if matches(&word, r.retired_name) && !inside_match(r.patterns, text, a, b) {
                        problems.push(
                            Problem::new(
                                file,
                                number,
                                format!(
                                    "retired name \"{}\" in {label}: \"{}\"",
                                    r.retired_name,
                                    context_snippet(text, a, 2)
                                ),
                                format!(
                                    "write \"{}\", or put the word in quotation marks when the text quotes the old name",
                                    r.owner_name
                                ),
                            )
                            .with_detail(format!(
                                "glossary: {} (was \"{}\" until {})",
                                r.owner_name, r.retired_name, r.owner_since
                            )),
                        );
                    }
                }
            }
        }
    };

    for term in &spec.terms {
        check_entry(
            true,
            &term.name,
            &term.file,
            term.line,
            &term.body,
            &term.fields,
            &mut extra_problems,
        );
    }
    for stmt in &spec.statements {
        check_entry(
            false,
            &stmt.id,
            &stmt.file,
            stmt.line,
            &stmt.body,
            &stmt.fields,
            &mut extra_problems,
        );
    }
    spec.problems.extend(extra_problems);
}

fn context_snippet(text: &str, start: usize, around: usize) -> String {
    let mut chunks: Vec<(usize, usize)> = Vec::new();
    let mut cur_start: Option<usize> = None;
    for (idx, ch) in text.char_indices() {
        if !ch.is_whitespace() {
            if cur_start.is_none() {
                cur_start = Some(idx);
            }
        } else if let Some(cs) = cur_start.take() {
            chunks.push((cs, idx));
        }
    }
    if let Some(cs) = cur_start {
        chunks.push((cs, text.len()));
    }
    if chunks.is_empty() {
        return String::new();
    }
    let k = chunks
        .iter()
        .position(|&(a, b)| a <= start && start < b)
        .unwrap_or(0);
    let s = chunks[k.saturating_sub(around)].0;
    let e = chunks[(k + around).min(chunks.len() - 1)].1;
    text[s..e].split_whitespace().collect::<Vec<_>>().join(" ")
}

// A rename carries one history. The diff must not describe a rejected
// consolidation as an editorial change to whichever ID came first.
fn previous_ids<'a>(
    base: &IndexData,
    id: &'a str,
    former: impl Iterator<Item = &'a str>,
) -> Vec<&'a str> {
    let mut ids: Vec<_> = std::iter::once(id)
        .chain(former)
        .filter(|key| base.statements.contains_key(*key))
        .collect();
    ids.sort_unstable();
    ids.dedup();
    ids
}

pub fn build_index(
    spec: &Spec,
    baseline: Option<&IndexData>,
    editorial: bool,
    recorded: Option<&IndexData>,
) -> (IndexData, Vec<Problem>) {
    let mut problems = Vec::new();
    let mut statements = BTreeMap::new();
    let current_ids: BTreeSet<&str> = spec.statements.iter().map(|s| s.id.as_str()).collect();
    let mut renamed: BTreeMap<&str, &str> = BTreeMap::new();
    for s in &spec.statements {
        for (old, _) in &s.was {
            renamed.insert(old.as_str(), s.id.as_str());
        }
    }

    for stmt in &spec.statements {
        let text = stmt.text();
        let h = text_hash(&text);
        let mut history = Vec::new();
        let mut label = stmt.id.clone();
        let predecessors = baseline.map_or_else(Vec::new, |base| {
            previous_ids(base, &stmt.id, stmt.was.iter().map(|(s, _)| s.as_str()))
        });
        let mut old = None;
        if predecessors.len() > 1 {
            problems.push(Problem::new(
                &stmt.file,
                stmt.line,
                format!(
                    "statement {} combines previous ids {}",
                    stmt.id,
                    predecessors.join(", ")
                ),
                format!(
                    "keep one predecessor and mark the others retired with '- replaced-by: {}'",
                    stmt.id
                ),
            ));
        } else if let [previous] = predecessors.as_slice() {
            old = baseline.and_then(|b| b.statements.get(*previous));
            if *previous != stmt.id {
                label = format!("{} (was {previous})", stmt.id);
            }
        } else if baseline.is_some() && stmt.version > 1 {
            problems.push(Problem::new(
                &stmt.file,
                stmt.line,
                format!("new statement {} starts at version {}", stmt.id, stmt.version),
                format!(
                    "write spec[{}] with no suffix; a version counts changes of meaning after the statement was first built. If index.json was deleted, restore it from git and build again",
                    stmt.id
                ),
            ));
        }
        if let Some(old_entry) = old {
            if stmt.version < old_entry.version {
                problems.push(Problem::new(
                    &stmt.file,
                    stmt.line,
                    format!(
                        "{label} went from version {} back to {}",
                        old_entry.version, stmt.version
                    ),
                    format!(
                        "versions only rise; write spec[{}+{}] or higher",
                        stmt.id, old_entry.version
                    ),
                ));
            } else if stmt.version == old_entry.version {
                history.clone_from(&old_entry.editorial);
                if old_entry.hash != h {
                    let already = recorded
                        .and_then(|rec| rec.statements.get(stmt.id.as_str()))
                        .is_some_and(|r| {
                            r.version == stmt.version
                                && r.hash == h
                                && r.editorial.contains(&old_entry.hash)
                        });
                    if editorial || already {
                        if !history.contains(&old_entry.hash) {
                            history.push(old_entry.hash.clone());
                        }
                    } else {
                        problems.push(Problem::new(
                            &stmt.file,
                            stmt.line,
                            format!("text of {label} changed at version {}", stmt.version),
                            format!(
                                "for a change of meaning write spec[{}+{}]; for a wording-only change run cumulus spec build --editorial",
                                stmt.id,
                                stmt.version + 1
                            ),
                        ));
                    }
                }
            }
        }
        statements.insert(
            stmt.id.clone(),
            StatementEntry {
                applies: stmt.applies.clone(),
                critical: stmt.critical,
                editorial: history,
                evidence: stmt.evidence.clone(),
                file: stmt.file.clone(),
                hash: h,
                line: stmt.line,
                note: stmt.note.clone(),
                replaced_by: stmt.replaced_by.as_ref().map(|(r, _)| r.clone()),
                source: stmt.source.0.clone(),
                status: stmt.status.clone(),
                text,
                version: stmt.version,
                was: stmt.was.iter().map(|(w, _)| w.clone()).collect(),
            },
        );
    }

    if let Some(base) = baseline {
        for old_id in base.statements.keys() {
            if !current_ids.contains(old_id.as_str()) && !renamed.contains_key(old_id.as_str()) {
                problems.push(Problem::new(
                    "index.json",
                    1,
                    format!("statement {old_id} was removed"),
                    format!(
                        "ids are never reused or removed; restore it with '- status: retired', or record the rename with '- was: {old_id}' on its new entry"
                    ),
                ));
            }
        }
        let by_id: BTreeMap<&str, &Statement> =
            spec.statements.iter().map(|s| (s.id.as_str(), s)).collect();
        for (old_id, entry) in &base.statements {
            let holder = by_id.get(old_id.as_str()).copied().or_else(|| {
                renamed
                    .get(old_id.as_str())
                    .and_then(|new_id| by_id.get(new_id).copied())
            });
            for former in &entry.was {
                if holder
                    .is_some_and(|h| renamed.get(former.as_str()).copied() == Some(h.id.as_str()))
                {
                    continue;
                }
                let (file, line, holder_id) = match holder {
                    Some(h) => (h.file.as_str(), h.line, h.id.as_str()),
                    None => ("index.json", 1, old_id.as_str()),
                };
                problems.push(Problem::new(
                    file,
                    line,
                    format!(
                        "former id {former} must follow the statement recorded under {old_id}"
                    ),
                    format!(
                        "keep '- was: {former}' on spec[{holder_id}] so older markers point to the same statement"
                    ),
                ));
            }
        }
    }

    let mut areas = spec.areas.clone();
    areas.sort();
    let components: BTreeMap<String, ComponentDef> = spec
        .components
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    let terms: BTreeMap<String, TermEntry> = spec
        .terms
        .iter()
        .map(|t| {
            (
                t.name.clone(),
                TermEntry {
                    file: t.file.clone(),
                    ignore: t.ignore.iter().map(|(p, _)| p.clone()).collect(),
                    kept: t.kept.clone(),
                    line: t.line,
                    never: t.never.clone(),
                    note: t.note.clone(),
                    since: t.since.clone(),
                    source: t.source.0.clone(),
                    status: t.status.clone(),
                    text: t.text(),
                    was: t.was.iter().map(|(w, _)| w.clone()).collect(),
                },
            )
        })
        .collect();

    (
        IndexData {
            areas,
            components,
            format: INDEX_FORMAT,
            statements,
            terms,
        },
        problems,
    )
}

pub fn render_index(index: &IndexData) -> String {
    let val = serde_json::to_value(index).expect("serialize IndexData");
    render_sorted_json(&val)
}

pub fn validate_index(data: &Value, path: &str) -> SpecResult<IndexData> {
    let bad = |message: String| {
        Fatal::one(Problem::new(
            path,
            1,
            message,
            "rebuild it with cumulus spec build, or sync a built index.json",
        ))
    };
    let Some(obj) = data.as_object() else {
        return Err(bad("index is not a JSON object".to_owned()));
    };
    let fmt_val = obj.get("format");
    if fmt_val.and_then(Value::as_u64) != Some(INDEX_FORMAT)
        || fmt_val.is_some_and(Value::is_boolean)
    {
        let shown = fmt_val.map_or_else(|| "None".to_owned(), ToString::to_string);
        return Err(Fatal::one(Problem::new(
            path,
            1,
            format!("index format {shown} is not format {INDEX_FORMAT}, which this tool reads"),
            "use the cumulus spec tool matching the spec format",
        )));
    }
    let expected_top: BTreeSet<&str> = ["areas", "components", "format", "statements", "terms"]
        .into_iter()
        .collect();
    let actual_top: BTreeSet<&str> = obj.keys().map(String::as_str).collect();
    if actual_top != expected_top {
        let got: Vec<&str> = actual_top.into_iter().collect();
        let want: Vec<&str> = expected_top.into_iter().collect();
        return Err(bad(format!(
            "index keys are {}, expected {}",
            got.join(", "),
            want.join(", ")
        )));
    }

    const TERM_KEYS: &[&str] = &[
        "file", "ignore", "kept", "line", "never", "note", "since", "source", "status", "text",
        "was",
    ];
    const STMT_KEYS: &[&str] = &[
        "applies",
        "critical",
        "editorial",
        "evidence",
        "file",
        "hash",
        "line",
        "note",
        "replaced-by",
        "source",
        "status",
        "text",
        "version",
        "was",
    ];

    let is_str_list = |v: &Value| {
        v.as_array()
            .is_some_and(|arr| arr.iter().all(Value::is_string))
    };
    let is_int = |v: &Value| !v.is_boolean() && (v.as_u64().is_some() || v.as_i64().is_some());

    let Some(terms_obj) = obj["terms"].as_object() else {
        return Err(bad("\"terms\" is not an object".to_owned()));
    };
    for (name, entry) in terms_obj {
        let Some(eobj) = entry.as_object() else {
            return Err(bad(format!(
                "terms entry \"{name}\" does not have the fields {}",
                TERM_KEYS.join(", ")
            )));
        };
        let keys: BTreeSet<&str> = eobj.keys().map(String::as_str).collect();
        let want: BTreeSet<&str> = TERM_KEYS.iter().copied().collect();
        if keys != want {
            return Err(bad(format!(
                "terms entry \"{name}\" does not have the fields {}",
                TERM_KEYS.join(", ")
            )));
        }
        for &k in TERM_KEYS {
            let v = &eobj[k];
            let ok = match k {
                "kept" => v.is_null() || v.is_string(),
                "line" => is_int(v) && v.as_u64().is_some(),
                "ignore" | "never" | "note" | "was" => is_str_list(v),
                _ => v.is_string(),
            };
            if !ok {
                return Err(bad(format!(
                    "terms entry \"{name}\" has a wrong type for \"{k}\""
                )));
            }
        }
    }

    let Some(stmts_obj) = obj["statements"].as_object() else {
        return Err(bad("\"statements\" is not an object".to_owned()));
    };
    for (name, entry) in stmts_obj {
        let Some(eobj) = entry.as_object() else {
            return Err(bad(format!(
                "statements entry \"{name}\" does not have the fields {}",
                STMT_KEYS.join(", ")
            )));
        };
        let keys: BTreeSet<&str> = eobj.keys().map(String::as_str).collect();
        let want: BTreeSet<&str> = STMT_KEYS.iter().copied().collect();
        if keys != want {
            return Err(bad(format!(
                "statements entry \"{name}\" does not have the fields {}",
                STMT_KEYS.join(", ")
            )));
        }
        for &k in STMT_KEYS {
            let v = &eobj[k];
            let ok = match k {
                "critical" => v.is_boolean(),
                "replaced-by" => v.is_null() || v.is_string(),
                "line" | "version" => is_int(v) && v.as_u64().is_some(),
                "applies" | "editorial" | "evidence" | "note" | "was" => is_str_list(v),
                _ => v.is_string(),
            };
            if !ok {
                return Err(bad(format!(
                    "statements entry \"{name}\" has a wrong type for \"{k}\""
                )));
            }
        }
    }

    let Some(comps_obj) = obj["components"].as_object() else {
        return Err(bad("'components' or 'areas' has the wrong type".to_owned()));
    };
    if !is_str_list(&obj["areas"]) {
        return Err(bad("'components' or 'areas' has the wrong type".to_owned()));
    }
    for (name, val) in comps_obj {
        let valid = val.as_object().is_some_and(|co| {
            co.len() == 2
                && co.get("is").is_some_and(Value::is_string)
                && co.get("repositories").is_some_and(is_str_list)
        });
        if !valid {
            return Err(bad(format!("component \"{name}\" has a wrong type")));
        }
    }

    serde_json::from_value(data.clone()).map_err(|err| bad(format!("invalid index value: {err}")))
}

pub fn load_index_file(path: &Path, label: &str) -> SpecResult<(Vec<u8>, IndexData)> {
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return Err(Fatal::usage(
            "missing index file name",
            "use a UTF-8 path to index.json",
        ));
    };
    let root = path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    load_relative_index(root, name, label)
}

pub fn load_relative_index(
    root: &Path,
    rel: &str,
    label: &str,
) -> SpecResult<(Vec<u8>, IndexData)> {
    let raw = super::scan::read_bytes(root, rel, crate::storage::MAX_FILE).map_err(|why| {
        let message = if why == "missing" {
            format!("{label} is missing")
        } else {
            format!("cannot read {label}: {why}")
        };
        Fatal::one(Problem::new(
            label,
            1,
            message,
            "use a regular index file up to 8 MiB",
        ))
    })?;
    let text = std::str::from_utf8(&raw).map_err(|err| {
        let pos = err.valid_up_to();
        let line = raw[..pos].iter().filter(|&&b| b == b'\n').count() + 1;
        Fatal::one(Problem::new(
            label,
            line,
            format!("not valid JSON: {err}"),
            "rebuild it with cumulus spec build",
        ))
    })?;
    let value = super::parse_json(text, label, "rebuild it with cumulus spec build")?;
    let index = validate_index(&value, label)?;
    Ok((raw, index))
}

fn read_on_disk_baseline(root: &Path) -> SpecResult<Option<IndexData>> {
    let path = root.join("index.json");
    if !path.is_file() {
        return Ok(None);
    }
    let (_, data) = load_index_file(&path, "index.json")?;
    Ok(Some(data))
}

pub(crate) fn sanitized_git(root: &Path) -> Command {
    let mut cmd = Command::new("git");
    cmd.current_dir(root)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env_remove("GIT_OBJECT_DIRECTORY")
        .env_remove("GIT_ALTERNATE_OBJECT_DIRECTORIES")
        .env_remove("GIT_COMMON_DIR")
        .env_remove("GIT_PREFIX")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_ALLOW_PROTOCOL", "")
        .args([
            "--no-pager",
            "-c",
            "protocol.allow=never",
            "-c",
            "core.fsmonitor=false",
        ])
        .stdin(Stdio::null());
    cmd
}

fn git_baseline(root: &Path, reference: &str) -> SpecResult<Option<IndexData>> {
    if reference.starts_with('-') || reference.is_empty() {
        return Err(Fatal::usage(
            format!("cannot read index.json at \"{reference}\": invalid revision"),
            "pass a commit or branch that exists",
        ));
    }
    let out = sanitized_git(root)
        .args(["show", &format!("{reference}:index.json")])
        .output()
        .map_err(|err| {
            Fatal::usage(
                format!("cannot read index.json at \"{reference}\": {err}"),
                "pass a commit or branch that exists",
            )
        })?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let trimmed = err.trim();
        if trimmed.contains("exists on disk, but not in") || trimmed.contains("does not exist in") {
            return Ok(None);
        }
        let first = trimmed.lines().next().unwrap_or("git show failed");
        return Err(Fatal::usage(
            format!("cannot read index.json at \"{reference}\": {first}"),
            "pass a commit or branch that exists",
        ));
    }
    let text = std::str::from_utf8(&out.stdout).map_err(|err| {
        Fatal::usage(
            format!("index.json at \"{reference}\" is not valid JSON: {err}"),
            "pass a commit whose index.json was built",
        )
    })?;
    let val = crate::json::registry(text).map_err(|err| {
        Fatal::usage(
            format!("index.json at \"{reference}\" is not valid JSON: {err}"),
            "pass a commit whose index.json was built",
        )
    })?;
    let validated = validate_index(&val, &format!("index.json@{reference}"))?;
    Ok(Some(validated))
}

pub fn spec_problems(
    root: &Path,
    editorial: bool,
    baseline_ref: Option<&str>,
) -> SpecResult<(IndexData, Vec<Problem>, Vec<Value>)> {
    let spec = load_spec(root)?;
    let mut problems = spec.problems.clone();
    let on_disk = read_on_disk_baseline(root)?;
    let (index, more) = build_index(&spec, on_disk.as_ref(), editorial, on_disk.as_ref());
    problems.extend(more);
    let mut report = Vec::new();
    if let Some(reference) = baseline_ref {
        let old = git_baseline(root, reference)?;
        let (_, more_git) = build_index(&spec, old.as_ref(), editorial, on_disk.as_ref());
        let seen: BTreeSet<(String, usize, String)> = problems
            .iter()
            .map(|p| (p.file.clone(), p.line, p.message.clone()))
            .collect();
        for p in more_git {
            if !seen.contains(&(p.file.clone(), p.line, p.message.clone())) {
                problems.push(p);
            }
        }
        report = statement_changes(old.as_ref(), &index, reference);
    }
    Ok((index, problems, report))
}

pub fn statement_changes(
    old: Option<&IndexData>,
    new_index: &IndexData,
    reference: &str,
) -> Vec<Value> {
    let Some(old) = old else {
        return Vec::new();
    };
    let mut report = Vec::new();
    for (sid, stmt) in &new_index.statements {
        let predecessors = previous_ids(old, sid, stmt.was.iter().map(String::as_str));
        let [previous] = predecessors.as_slice() else {
            continue;
        };
        let before = &old.statements[*previous];
        let label = if *previous == sid {
            sid.clone()
        } else {
            format!("{sid} (was {previous})")
        };
        if before.version == stmt.version && before.hash != stmt.hash {
            report.push(json!({
                "id": sid,
                "kind": "wording",
                "message": format!(
                    "wording-only edit of {label} since {reference}: \"{}\" now reads \"{}\"",
                    before.text, stmt.text
                ),
                "new": stmt.text,
                "old": before.text,
            }));
        }
        if before.status != stmt.status {
            report.push(json!({
                "field": "status",
                "id": sid,
                "kind": "fields",
                "message": format!(
                    "status of {label} changed from {} to {} since {reference}",
                    before.status, stmt.status
                ),
            }));
        }
        if before.applies != stmt.applies {
            report.push(json!({
                "field": "applies",
                "id": sid,
                "kind": "fields",
                "message": format!(
                    "applies of {label} changed from {} to {} since {reference}",
                    before.applies.join(", "),
                    stmt.applies.join(", ")
                ),
            }));
        }
        if before.evidence != stmt.evidence {
            report.push(json!({
                "field": "evidence",
                "id": sid,
                "kind": "fields",
                "message": format!(
                    "evidence of {label} changed from {} to {} since {reference}",
                    before.evidence.join(", "),
                    stmt.evidence.join(", ")
                ),
            }));
        }
        if before.critical != stmt.critical {
            report.push(json!({
                "field": "critical",
                "id": sid,
                "kind": "fields",
                "message": format!(
                    "critical of {label} changed from {} to {} since {reference}",
                    before.critical, stmt.critical
                ),
            }));
        }
    }
    report
}
