//! Product repository checks (gates 1-7), evidence resolution, ledger ratchets, and sync.

use crate::spec::{
    Fatal, Problem, SpecResult,
    index::{IndexData, TermEntry, load_index_file, render_index, sanitized_git, validate_index},
    json_line,
    parse::{EVIDENCE_KINDS, parse_marker_id},
    pattern::IgnorePattern,
    prefix12, render_sorted_json,
    scan::{
        AddedSet, Glob, NameRule, RetiredOccurrence, ScanResult, Scanner, added_lines, bad_pattern,
        select, try_list_files,
    },
    sha256_hex,
    words::suggest,
};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use time::OffsetDateTime;

pub const SPEC_DIR: &str = ".spec";
pub const INDEX_REL: &str = ".spec/index.json";
pub const LOCK_REL: &str = ".spec/lock.json";
pub const REPO_REL: &str = ".spec/repo.json";
pub const LEDGER_REL: &str = ".spec/ledger.json";

const REPO_KEYS: &[&str] = &["components", "scan", "exceptions", "evidence"];
const SCAN_KEYS: &[&str] = &["include", "exclude"];
const EXCEPTION_KEYS: &[&str] = &["name", "path", "reason"];
const POINTER_KEYS: &[&str] = &["kind", "file", "key"];
const LEDGER_KEYS: &[&str] = &["names", "verified"];
const LOCK_KEYS: &[&str] = &["commit", "date", "sha256"];

pub fn is_product_repository(root: &Path) -> bool {
    root.join(SPEC_DIR).is_dir()
}

fn read_bytes_checked(root: &Path, rel: &str, fix: &str) -> SpecResult<Vec<u8>> {
    std::fs::read(root.join(rel)).map_err(|err| {
        if err.kind() == std::io::ErrorKind::NotFound {
            Fatal::one(Problem::new(rel, 1, format!("{rel} is missing"), fix))
        } else {
            Fatal::one(Problem::new(
                rel,
                1,
                format!("cannot read {rel}: {err}"),
                format!("make {rel} a readable file"),
            ))
        }
    })
}

fn parse_json_bytes(rel: &str, raw: &[u8]) -> SpecResult<(String, Value)> {
    let text = match std::str::from_utf8(raw) {
        Ok(s) => s.to_owned(),
        Err(err) => {
            let pos = err.valid_up_to();
            let line = raw[..pos].iter().filter(|&&b| b == b'\n').count() + 1;
            let byte = raw[pos];
            return Err(Fatal::one(Problem::new(
                rel,
                line,
                format!("byte 0x{byte:02x} is not UTF-8"),
                format!("save {rel} as UTF-8"),
            )));
        }
    };
    let val: Value = serde_json::from_str(&text).map_err(|err| {
        let msg = err.to_string();
        if msg.contains("recursion limit exceeded") {
            Fatal::one(Problem::new(
                rel,
                1,
                "nests too deeply to read",
                "fix the JSON structure",
            ))
        } else {
            Fatal::one(Problem::new(
                rel,
                err.line().max(1),
                format!("not valid JSON: {err}"),
                "fix the JSON syntax",
            ))
        }
    })?;
    Ok((text, val))
}

fn read_json_checked(root: &Path, rel: &str, fix: &str) -> SpecResult<(String, Value)> {
    let raw = read_bytes_checked(root, rel, fix)?;
    parse_json_bytes(rel, &raw)
}

fn count_noun(count: usize, word: &str) -> String {
    let suffix = if count == 1 { "" } else { "s" };
    format!("{count} {word}{suffix}")
}

fn is_string_list(val: &Value) -> bool {
    val.as_array()
        .is_some_and(|arr| arr.iter().all(Value::is_string))
}

#[derive(Clone, Debug)]
pub struct Pointer {
    pub statement: String,
    pub kind: String,
    pub file: String,
    pub key: Option<String>,
    pub line: usize,
}

#[derive(Clone, Debug, Default)]
pub struct RepoConfig {
    pub text: String,
    pub components: Vec<String>,
    pub include: Option<Vec<String>>,
    pub exclude: Vec<String>,
    pub exceptions: Vec<(String, Glob)>,
    pub exception_lines: Vec<usize>,
    pub evidence: IndexMap<String, Vec<Pointer>>,
}

#[derive(Clone, Debug)]
pub struct RuledRetiredTerm {
    pub canonical: String,
    pub entry: TermEntry,
}

pub fn retired_names(index: &IndexData) -> BTreeMap<String, RuledRetiredTerm> {
    let mut out = BTreeMap::new();
    for (name, term) in &index.terms {
        if term.status != "ruled" {
            continue;
        }
        for old in &term.was {
            out.insert(
                old.clone(),
                RuledRetiredTerm {
                    canonical: name.clone(),
                    entry: term.clone(),
                },
            );
        }
    }
    out
}

pub fn renamed_to<'a>(index: &'a IndexData, old: &str) -> Option<&'a str> {
    for (sid, stmt) in &index.statements {
        if stmt.was.iter().any(|w| w == old) {
            return Some(sid.as_str());
        }
    }
    None
}

pub fn name_rules(index: &IndexData) -> SpecResult<Vec<NameRule>> {
    let mut rules = Vec::new();
    for (old, info) in retired_names(index) {
        let mut patterns = Vec::with_capacity(info.entry.ignore.len());
        for p in &info.entry.ignore {
            let compiled = IgnorePattern::compile(p).map_err(|err| {
                Fatal::one(Problem::new(
                    INDEX_REL,
                    1,
                    format!(
                        "ignore pattern \"{p}\" of term[{}] does not compile here: {err}",
                        info.canonical
                    ),
                    "fix the pattern in the spec repository and sync again",
                ))
            })?;
            patterns.push(compiled);
        }
        rules.push(NameRule {
            name: old,
            term: info.canonical,
            since: info.entry.since,
            kept: info.entry.kept,
            ignore: patterns,
        });
    }
    Ok(rules)
}

pub fn synonyms(index: &IndexData) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for (name, term) in &index.terms {
        for phrase in &term.never {
            out.push((name.clone(), phrase.clone()));
        }
    }
    out
}

pub fn load_repo(root: &Path, index: &IndexData) -> SpecResult<(RepoConfig, Vec<Problem>)> {
    let (text, data) = read_json_checked(
        root,
        REPO_REL,
        "create .spec/repo.json with the components this repository implements",
    )?;
    let mut problems = Vec::new();
    let mut cfg = RepoConfig {
        text: text.clone(),
        ..RepoConfig::default()
    };

    let malformed = |needle: &str, message: String, fix: &str| {
        Fatal::one(Problem::new(
            REPO_REL,
            json_line(&text, needle),
            message,
            fix,
        ))
    };

    let Some(obj) = data.as_object() else {
        return Err(malformed(
            "",
            "top level is not an object".to_owned(),
            "write {\"components\": [...]}",
        ));
    };

    for key in obj.keys() {
        if !REPO_KEYS.contains(&key.as_str()) {
            problems.push(
                Problem::new(
                    REPO_REL,
                    json_line(&text, key),
                    format!("unknown key \"{key}\" in .spec/repo.json"),
                    format!("use only: {}", REPO_KEYS.join(", ")),
                )
                .with_gate("7"),
            );
        }
    }

    let comps: Vec<String> = match obj.get("components") {
        None => {
            problems.push(
                Problem::new(
                    REPO_REL,
                    json_line(&text, ""),
                    "'components' is missing",
                    "add \"components\": [...] with the components this repository implements",
                )
                .with_gate("7"),
            );
            Vec::new()
        }
        Some(v) if is_string_list(v) => v
            .as_array()
            .unwrap()
            .iter()
            .map(|x| x.as_str().unwrap().to_owned())
            .collect(),
        Some(_) => {
            return Err(malformed(
                "components",
                "'components' is not a list of strings".to_owned(),
                "write \"components\": [\"core\"]",
            ));
        }
    };

    let known_comps: Vec<&str> = index.components.keys().map(String::as_str).collect();
    for c in &comps {
        if !index.components.contains_key(c) {
            problems.push(
                Problem::new(
                    REPO_REL,
                    json_line(&text, c),
                    format!("unknown component \"{c}\""),
                    format!(
                        "use components from the pinned spec: {}",
                        known_comps.join(", ")
                    ),
                )
                .with_gate("7"),
            );
        }
    }
    cfg.components = comps;

    if let Some(scan_val) = obj.get("scan") {
        let Some(scan_obj) = scan_val.as_object() else {
            return Err(malformed(
                "scan",
                "'scan' is not an object".to_owned(),
                "write \"scan\": {\"include\": [...], \"exclude\": [...]}",
            ));
        };
        for key in scan_obj.keys() {
            if !SCAN_KEYS.contains(&key.as_str()) {
                problems.push(
                    Problem::new(
                        REPO_REL,
                        json_line(&text, key),
                        format!("unknown key \"{key}\" in scan"),
                        "use only: include, exclude",
                    )
                    .with_gate("7"),
                );
            }
        }
        for &key in SCAN_KEYS {
            if let Some(list_val) = scan_obj.get(key) {
                if !is_string_list(list_val) {
                    return Err(malformed(
                        key,
                        format!("scan.{key} is not a list of strings"),
                        &format!("write \"{key}\": [\"path\", \"glob/**\"]"),
                    ));
                }
                let mut valid_patterns = Vec::new();
                for item in list_val.as_array().unwrap() {
                    let pat = item.as_str().unwrap();
                    if let Some(why) = bad_pattern(pat) {
                        problems.push(
                            Problem::new(
                                REPO_REL,
                                json_line(&text, pat),
                                format!("scan.{key} pattern \"{pat}\" {why}"),
                                "use a path relative to the repository root",
                            )
                            .with_gate("7"),
                        );
                    } else {
                        valid_patterns.push(pat.to_owned());
                    }
                }
                if key == "include" {
                    cfg.include = Some(valid_patterns);
                } else {
                    cfg.exclude = valid_patterns;
                }
            }
        }
    }

    let retired = retired_names(index);
    let retired_list: Vec<&str> = retired.keys().map(String::as_str).collect();
    if let Some(exc_val) = obj.get("exceptions") {
        let Some(exc_arr) = exc_val.as_array() else {
            return Err(malformed(
                "exceptions",
                "'exceptions' is not a list of objects".to_owned(),
                "write \"exceptions\": [{\"name\": ..., \"path\": ..., \"reason\": ...}]",
            ));
        };
        if !exc_arr.iter().all(Value::is_object) {
            return Err(malformed(
                "exceptions",
                "'exceptions' is not a list of objects".to_owned(),
                "write \"exceptions\": [{\"name\": ..., \"path\": ..., \"reason\": ...}]",
            ));
        }
        for item in exc_arr {
            let entry = item.as_object().unwrap();
            let anchor = entry
                .get("path")
                .and_then(Value::as_str)
                .unwrap_or("exceptions");
            for key in entry.keys() {
                if !EXCEPTION_KEYS.contains(&key.as_str()) {
                    problems.push(
                        Problem::new(
                            REPO_REL,
                            json_line(&text, anchor),
                            format!("unknown key \"{key}\" in an exception"),
                            "use only: name, path, reason",
                        )
                        .with_gate("7"),
                    );
                }
            }
            let name_opt = entry.get("name").and_then(Value::as_str);
            let path_opt = entry.get("path").and_then(Value::as_str);
            let reason_opt = entry.get("reason").and_then(Value::as_str);

            if name_opt.is_none_or(|n| !retired.contains_key(n)) {
                let shown = name_opt.map_or_else(|| "no name".to_owned(), |n| format!("\"{n}\""));
                let choices = if retired_list.is_empty() {
                    "no retired names exist".to_owned()
                } else {
                    retired_list.join(", ")
                };
                problems.push(
                    Problem::new(
                        REPO_REL,
                        json_line(&text, anchor),
                        format!(
                            "exception names {shown}, which is not a retired name of a ruled term"
                        ),
                        format!("use one of: {choices}"),
                    )
                    .with_gate("7"),
                );
            }
            match path_opt {
                None => {
                    let raw_shown = entry
                        .get("path")
                        .map_or_else(|| "None".to_owned(), ToString::to_string);
                    problems.push(
                        Problem::new(
                            REPO_REL,
                            json_line(&text, anchor),
                            format!("exception path \"{raw_shown}\" is not a string"),
                            "use a path or glob relative to the repository root",
                        )
                        .with_gate("7"),
                    );
                }
                Some(p) => {
                    if let Some(why) = bad_pattern(p) {
                        problems.push(
                            Problem::new(
                                REPO_REL,
                                json_line(&text, anchor),
                                format!("exception path \"{p}\" {why}"),
                                "use a path or glob relative to the repository root",
                            )
                            .with_gate("7"),
                        );
                    }
                }
            }
            if reason_opt.is_none_or(|r| r.trim().is_empty()) {
                let n_shown = name_opt.map_or_else(|| "no name".to_owned(), |n| format!("\"{n}\""));
                let p_shown = path_opt.map_or_else(|| "no path".to_owned(), |p| format!("\"{p}\""));
                problems.push(
                    Problem::new(
                        REPO_REL,
                        json_line(&text, anchor),
                        format!("exception for {n_shown} at {p_shown} has no reason"),
                        "add \"reason\": \"why this use of the old name stays\"",
                    )
                    .with_gate("7"),
                );
            }
            if let (Some(n), Some(p)) = (name_opt, path_opt)
                && bad_pattern(p).is_none()
            {
                cfg.exceptions.push((n.to_owned(), Glob::new(p)));
                cfg.exception_lines.push(json_line(&text, p));
            }
        }
    }

    if let Some(ev_val) = obj.get("evidence") {
        let Some(ev_obj) = ev_val.as_object() else {
            return Err(malformed(
                "evidence",
                "'evidence' is not an object".to_owned(),
                "write \"evidence\": {\"statement.id\": [{\"kind\": ..., \"file\": ...}]}",
            ));
        };
        for (sid, pointers_val) in ev_obj {
            let line = json_line(&text, sid);
            let Some(pointers_arr) = pointers_val.as_array() else {
                return Err(malformed(
                    sid,
                    format!("evidence for {sid} is not a list of objects"),
                    "write [{\"kind\": \"budget\", \"file\": \"budgets.json\", \"key\": \"...\"}]",
                ));
            };
            if !pointers_arr.iter().all(Value::is_object) {
                return Err(malformed(
                    sid,
                    format!("evidence for {sid} is not a list of objects"),
                    "write [{\"kind\": \"budget\", \"file\": \"budgets.json\", \"key\": \"...\"}]",
                ));
            }
            let Some(stmt) = index.statements.get(sid) else {
                if let Some(new_id) = renamed_to(index, sid) {
                    problems.push(
                        Problem::new(
                            REPO_REL,
                            line,
                            format!("evidence key {sid} was renamed to {new_id}"),
                            format!("rename the key to {new_id}"),
                        )
                        .with_gate("7"),
                    );
                } else {
                    problems.push(
                        Problem::new(
                            REPO_REL,
                            line,
                            format!("evidence key {sid} is not a statement in the pinned spec"),
                            "use an id from cumulus spec find, or remove the entry",
                        )
                        .with_gate("7"),
                    );
                }
                continue;
            };
            for item in pointers_arr {
                let p = item.as_object().unwrap();
                for key in p.keys() {
                    if !POINTER_KEYS.contains(&key.as_str()) {
                        problems.push(
                            Problem::new(
                                REPO_REL,
                                line,
                                format!("unknown key \"{key}\" in an evidence pointer for {sid}"),
                                "use only: kind, file, key",
                            )
                            .with_gate("7"),
                        );
                    }
                }
                let kind_opt = p.get("kind").and_then(Value::as_str);
                let file_opt = p.get("file").and_then(Value::as_str);
                match kind_opt {
                    Some(k) if EVIDENCE_KINDS.contains(&k) => {
                        if !stmt.evidence.iter().any(|ek| ek == k) {
                            problems.push(
                                Problem::new(
                                    REPO_REL,
                                    line,
                                    format!(
                                        "evidence pointer for {sid} has kind \"{k}\", which the statement does not require"
                                    ),
                                    format!(
                                        "use one of the statement's kinds: {}",
                                        stmt.evidence.join(", ")
                                    ),
                                )
                                .with_gate("7"),
                            );
                        }
                    }
                    _ => {
                        let shown = p.get("kind").and_then(Value::as_str).unwrap_or("None");
                        problems.push(
                            Problem::new(
                                REPO_REL,
                                line,
                                format!("evidence pointer for {sid} has unknown kind \"{shown}\""),
                                format!("use one of: {}", EVIDENCE_KINDS.join(", ")),
                            )
                            .with_gate("7"),
                        );
                    }
                }
                let Some(file) = file_opt.filter(|f| bad_pattern(f).is_none()) else {
                    let shown = p.get("file").and_then(Value::as_str).unwrap_or("None");
                    problems.push(
                        Problem::new(
                            REPO_REL,
                            line,
                            format!(
                                "evidence pointer for {sid} has file \"{shown}\", which is not a relative path"
                            ),
                            "name a file relative to the repository root",
                        )
                        .with_gate("7"),
                    );
                    continue;
                };
                let key_str = match p.get("key") {
                    None | Some(Value::Null) => None,
                    Some(Value::String(s)) => Some(s.clone()),
                    Some(_) => {
                        return Err(malformed(
                            sid,
                            format!("evidence key for {sid} is not a string"),
                            "write \"key\": \"name\"",
                        ));
                    }
                };
                let has_nonempty_key = key_str.as_ref().is_some_and(|s| !s.is_empty());
                if file.ends_with(".json") && !has_nonempty_key {
                    problems.push(
                        Problem::new(
                            REPO_REL,
                            line,
                            format!(
                                "evidence pointer for {sid} names the JSON file {file} with no key"
                            ),
                            format!("add \"key\": the key in {file} that holds the evidence"),
                        )
                        .with_gate("7"),
                    );
                }
                if has_nonempty_key && !file.ends_with(".json") {
                    problems.push(
                        Problem::new(
                            REPO_REL,
                            line,
                            format!(
                                "evidence pointer for {sid} gives a key for {file}, which is not a JSON file"
                            ),
                            "remove the key, or point at a JSON file",
                        )
                        .with_gate("7"),
                    );
                }
                cfg.evidence.entry(sid.clone()).or_default().push(Pointer {
                    statement: sid.clone(),
                    kind: kind_opt.unwrap_or_default().to_owned(),
                    file: file.to_owned(),
                    key: key_str,
                    line,
                });
            }
        }
    }

    Ok((cfg, problems))
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct LedgerData {
    pub names: BTreeMap<String, usize>,
    pub verified: Vec<String>,
}

pub fn load_ledger(
    root: &Path,
    index: &IndexData,
) -> SpecResult<(String, LedgerData, Vec<Problem>)> {
    let (text, data) = read_json_checked(root, LEDGER_REL, "run cumulus spec ledger --init")?;
    let Some(obj) = data.as_object() else {
        return Err(Fatal::one(Problem::new(
            LEDGER_REL,
            1,
            "top level is not an object",
            "write {\"names\": {}, \"verified\": []}",
        )));
    };
    let mut problems = Vec::new();
    for key in obj.keys() {
        if !LEDGER_KEYS.contains(&key.as_str()) {
            problems.push(
                Problem::new(
                    LEDGER_REL,
                    json_line(&text, key),
                    format!("unknown key \"{key}\" in .spec/ledger.json"),
                    "use only: names, verified",
                )
                .with_gate("7"),
            );
        }
    }
    let mut names = BTreeMap::new();
    if let Some(names_val) = obj.get("names") {
        let Some(names_obj) = names_val.as_object() else {
            return Err(Fatal::one(Problem::new(
                LEDGER_REL,
                json_line(&text, "names"),
                "'names' is not an object of counts of zero or more",
                "write \"names\": {\"word\": 12}",
            )));
        };
        for (k, v) in names_obj {
            if v.is_boolean() {
                return Err(Fatal::one(Problem::new(
                    LEDGER_REL,
                    json_line(&text, "names"),
                    "'names' is not an object of counts of zero or more",
                    "write \"names\": {\"word\": 12}",
                )));
            }
            let Some(n) = v.as_u64().and_then(|u| usize::try_from(u).ok()) else {
                return Err(Fatal::one(Problem::new(
                    LEDGER_REL,
                    json_line(&text, "names"),
                    "'names' is not an object of counts of zero or more",
                    "write \"names\": {\"word\": 12}",
                )));
            };
            names.insert(k.clone(), n);
        }
    }
    let mut verified = Vec::new();
    if let Some(ver_val) = obj.get("verified") {
        if !is_string_list(ver_val) {
            return Err(Fatal::one(Problem::new(
                LEDGER_REL,
                json_line(&text, "verified"),
                "'verified' is not a list of statement ids",
                "write \"verified\": [\"statement.id\"]",
            )));
        }
        verified = ver_val
            .as_array()
            .unwrap()
            .iter()
            .map(|x| x.as_str().unwrap().to_owned())
            .collect();
    }

    let retired = retired_names(index);
    for name in names.keys() {
        if !retired.contains_key(name) {
            problems.push(
                Problem::new(
                    LEDGER_REL,
                    json_line(&text, name),
                    format!(
                        "ledger counts \"{name}\", which is not a retired name of a ruled term in the pinned spec"
                    ),
                    format!(
                        "check that .spec/index.json is the index built at the commit in .spec/lock.json (cumulus spec sync INDEX_JSON --commit SHA); remove the entry only when that spec no longer retires \"{name}\""
                    ),
                )
                .with_gate("7"),
            );
        }
    }
    for sid in &verified {
        if !index.statements.contains_key(sid) {
            if let Some(new_id) = renamed_to(index, sid) {
                problems.push(
                    Problem::new(
                        LEDGER_REL,
                        json_line(&text, sid),
                        format!("verified statement {sid} was renamed to {new_id}"),
                        format!("replace {sid} with {new_id} in the verified list"),
                    )
                    .with_gate("7"),
                );
            } else {
                problems.push(
                    Problem::new(
                        LEDGER_REL,
                        json_line(&text, sid),
                        format!("verified list holds {sid}, which is not in the pinned spec"),
                        "remove it from the verified list",
                    )
                    .with_gate("7"),
                );
            }
        }
    }
    Ok((text, LedgerData { names, verified }, problems))
}

pub fn write_ledger(root: &Path, ledger: &LedgerData) -> SpecResult<()> {
    let unique_verified: Vec<String> = ledger
        .verified
        .iter()
        .cloned()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let val = json!({
        "names": ledger.names,
        "verified": unique_verified,
    });
    let rendered = render_sorted_json(&val);
    std::fs::write(root.join(LEDGER_REL), rendered).map_err(|err| {
        Fatal::one(Problem::new(
            LEDGER_REL,
            1,
            format!("cannot write {LEDGER_REL}: {err}"),
            "check permissions on .spec/ledger.json",
        ))
    })
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LockData {
    pub commit: String,
    pub date: String,
    pub sha256: String,
}

pub fn read_lock(root: &Path) -> SpecResult<LockData> {
    let (_, data) = read_json_checked(
        root,
        LOCK_REL,
        "run cumulus spec sync INDEX_JSON --commit SHA",
    )?;
    let Some(obj) = data.as_object() else {
        return Err(Fatal::one(Problem::new(
            LOCK_REL,
            1,
            "top level is not an object",
            "run cumulus spec sync again",
        )));
    };
    let keys_ok = obj.len() == LOCK_KEYS.len()
        && LOCK_KEYS
            .iter()
            .all(|&k| obj.get(k).is_some_and(Value::is_string));
    if !keys_ok {
        return Err(Fatal::one(Problem::new(
            LOCK_REL,
            1,
            "lock must hold exactly the strings commit, date, and sha256",
            "run cumulus spec sync again",
        )));
    }
    Ok(LockData {
        commit: obj["commit"].as_str().unwrap().to_owned(),
        date: obj["date"].as_str().unwrap().to_owned(),
        sha256: obj["sha256"].as_str().unwrap().to_owned(),
    })
}

pub fn check_lock(root: &Path) -> SpecResult<(Vec<Problem>, LockData)> {
    let lock = read_lock(root)?;
    let raw = read_bytes_checked(
        root,
        INDEX_REL,
        "run cumulus spec sync INDEX_JSON --commit SHA",
    )?;
    Ok(lock_problems(lock, &raw))
}

fn lock_problems(lock: LockData, raw: &[u8]) -> (Vec<Problem>, LockData) {
    let actual = sha256_hex(raw);
    if actual != lock.sha256 {
        let lock_short = prefix12(&lock.sha256);
        let actual_short = prefix12(&actual);
        return (
            vec![
                Problem::new(
                    INDEX_REL,
                    1,
                    ".spec/index.json does not match the hash in .spec/lock.json",
                    format!(
                        "restore .spec/index.json from spec commit {}, or run cumulus spec sync with the index you mean to pin",
                        lock.commit
                    ),
                )
                .with_detail(format!("lock: {lock_short}, file: {actual_short}"))
                .with_gate("1"),
            ],
            lock,
        );
    }
    let canonical = match std::str::from_utf8(raw)
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(s).ok())
    {
        Some(v) => render_sorted_json(&v).as_bytes() == raw,
        None => true,
    };
    if !canonical {
        return (
            vec![
                Problem::new(
                    INDEX_REL,
                    1,
                    ".spec/index.json is not in the form cumulus spec build writes",
                    format!(
                        "restore .spec/index.json from spec commit {}, or run cumulus spec sync with the built index.json",
                        lock.commit
                    ),
                )
                .with_gate("1"),
            ],
            lock,
        );
    }
    (Vec::new(), lock)
}

pub fn require_lock(root: &Path) -> SpecResult<LockData> {
    let (problems, lock) = check_lock(root)?;
    if !problems.is_empty() {
        return Err(Fatal::many(problems));
    }
    Ok(lock)
}

pub(super) fn valid_commit(commit: &str) -> bool {
    matches!(commit.len(), 40 | 64)
        && commit
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}

/// Inspect a local commit without checking out files or running code from it.
/// Resolve the tree entry first so a symlink, tag, or Git replace ref cannot
/// stand in for the regular file recorded in the named commit.
pub(super) fn committed_index(root: &Path, commit: &str) -> Option<Vec<u8>> {
    if !valid_commit(commit) {
        return None;
    }
    let git = |args: &[&str]| {
        let run = sanitized_git(root).args(args).output().ok()?;
        run.status.success().then_some(run.stdout)
    };
    if git(&["rev-parse", "--show-prefix"])? != b"\n"
        || git(&["rev-parse", "--verify", &format!("{commit}^{{commit}}")])?.trim_ascii()
            != commit.as_bytes()
    {
        return None;
    }
    let tree = git(&["ls-tree", "-z", "--full-tree", commit, "--", "index.json"])?;
    let entry = std::str::from_utf8(&tree)
        .ok()?
        .strip_suffix("\tindex.json\0")?;
    let (mode, oid) = entry.split_once(" blob ")?;
    if !matches!(mode, "100644" | "100755") || !valid_commit(oid) {
        return None;
    }
    let size = git(&["cat-file", "-s", oid])?;
    let bytes: u64 = std::str::from_utf8(&size).ok()?.trim().parse().ok()?;
    if bytes > crate::storage::MAX_FILE {
        return None;
    }
    let raw = git(&["cat-file", "blob", oid])?;
    (raw.len() as u64 == bytes).then_some(raw)
}

pub fn sync(
    root: &Path,
    index_path: &Path,
    commit: &str,
    today: Option<&str>,
    label: &str,
) -> SpecResult<LockData> {
    if !valid_commit(commit) {
        return Err(Fatal::usage(
            format!("commit \"{commit}\" is not a full lowercase commit SHA"),
            "pass the 40- or 64-character SHA, for example from git rev-parse HEAD",
        ));
    }
    let (raw, _) = load_index_file(index_path, label)?;
    let spec_dir = root.join(SPEC_DIR);
    std::fs::create_dir_all(&spec_dir).map_err(|err| {
        Fatal::one(Problem::new(
            SPEC_DIR,
            1,
            format!("cannot create {SPEC_DIR}: {err}"),
            "check directory permissions",
        ))
    })?;
    std::fs::write(root.join(INDEX_REL), &raw).map_err(|err| {
        Fatal::one(Problem::new(
            INDEX_REL,
            1,
            format!("cannot write {INDEX_REL}: {err}"),
            "check permissions on .spec/index.json",
        ))
    })?;
    let date = match today {
        Some(d) => d.to_owned(),
        None => OffsetDateTime::now_utc().date().to_string(),
    };
    let lock = LockData {
        commit: commit.to_owned(),
        date,
        sha256: sha256_hex(&raw),
    };
    let rendered = render_sorted_json(&serde_json::to_value(&lock).unwrap());
    std::fs::write(root.join(LOCK_REL), rendered).map_err(|err| {
        Fatal::one(Problem::new(
            LOCK_REL,
            1,
            format!("cannot write {LOCK_REL}: {err}"),
            "check permissions on .spec/lock.json",
        ))
    })?;
    Ok(lock)
}

#[derive(Clone, Debug)]
pub enum CachedJson {
    Parsed(Value),
    Unreadable,
    TooDeep,
}

fn has_key(data: &Value, key: &str) -> bool {
    let mut stack = vec![data];
    while let Some(item) = stack.pop() {
        match item {
            Value::Object(map) => {
                if map.contains_key(key) {
                    return true;
                }
                stack.extend(map.values());
            }
            Value::Array(arr) => stack.extend(arr.iter()),
            _ => {}
        }
    }
    false
}

pub fn resolve_pointer(
    root: &Path,
    pointer: &Pointer,
    cache: &mut BTreeMap<String, CachedJson>,
) -> Option<String> {
    let full = root.join(&pointer.file);
    if std::fs::symlink_metadata(&full).is_err() {
        return Some(format!("file {} does not exist", pointer.file));
    }
    let Ok(real_root) = std::fs::canonicalize(root) else {
        return Some(format!("file {} does not exist", pointer.file));
    };
    let Ok(real) = std::fs::canonicalize(&full) else {
        return Some(format!("{} is not a file", pointer.file));
    };
    if real != real_root && !real.starts_with(&real_root) {
        return Some(format!("{} leads outside the repository", pointer.file));
    }
    if !std::fs::metadata(&full).is_ok_and(|m| m.is_file()) {
        return Some(format!("{} is not a file", pointer.file));
    }
    let key = pointer.key.as_ref()?;
    if key.is_empty() {
        return None;
    }
    let entry = cache.entry(pointer.file.clone()).or_insert_with(|| {
        let Ok(raw) = std::fs::read_to_string(&full) else {
            return CachedJson::Unreadable;
        };
        match serde_json::from_str::<Value>(&raw) {
            Ok(v) => CachedJson::Parsed(v),
            Err(err) if err.to_string().contains("recursion limit exceeded") => CachedJson::TooDeep,
            Err(_) => CachedJson::Unreadable,
        }
    });
    match entry {
        CachedJson::TooDeep => Some(format!("{} nests too deeply to read", pointer.file)),
        CachedJson::Unreadable => Some(format!("{} is not valid JSON", pointer.file)),
        CachedJson::Parsed(val) => {
            if has_key(val, key) {
                None
            } else {
                Some(format!("key \"{key}\" is not in {}", pointer.file))
            }
        }
    }
}

pub struct ProductState {
    pub index: IndexData,
    pub cfg: RepoConfig,
    pub scan: ScanResult,
    pub impl_locs: BTreeMap<String, Vec<(String, usize)>>,
    pub verify_locs: BTreeMap<String, Vec<(String, usize)>>,
    pub pointer_failures: BTreeMap<String, Vec<String>>,
}

impl ProductState {
    pub fn in_scope(&self, sid: &str) -> bool {
        let Some(stmt) = self.index.statements.get(sid) else {
            return false;
        };
        stmt.applies.iter().any(|c| self.cfg.components.contains(c))
    }

    pub fn verified(&self, sid: &str) -> bool {
        self.verify_locs.get(sid).is_some_and(|v| !v.is_empty())
            && self.pointer_failures.get(sid).is_none_or(Vec::is_empty)
    }

    pub fn state(&self, sid: &str) -> &'static str {
        if self.verified(sid) {
            "verified"
        } else if self.impl_locs.get(sid).is_some_and(|v| !v.is_empty()) {
            "implemented"
        } else {
            "missing"
        }
    }
}

pub fn counts(scan: &ScanResult) -> BTreeMap<String, usize> {
    let mut out = BTreeMap::new();
    for occ in &scan.occurrences {
        *out.entry(occ.name.clone()).or_default() += 1;
    }
    out
}

/// Scan the exact index bytes whose canonical form and digest matched the
/// lock. A later read of index.json could describe a different revision.
pub(super) fn load_locked_product(root: &Path) -> SpecResult<(LockData, ProductState)> {
    let lock = read_lock(root)?;
    if !valid_commit(&lock.commit) || !super::parse::valid_date(&lock.date) {
        return Err(Fatal::one(Problem::new(
            LOCK_REL,
            1,
            "the pin needs a full commit SHA and a calendar date",
            "run cumulus spec sync with the intended index and commit",
        )));
    }
    let (raw, index) = load_index_file(&root.join(INDEX_REL), INDEX_REL)?;
    let (problems, lock) = lock_problems(lock, &raw);
    if !problems.is_empty() {
        return Err(Fatal::many(problems));
    }
    let (state, mut problems) = scan_product(root, Scan::Rollup, index)?;
    let (_, _, ledger_problems) = load_ledger(root, &state.index)?;
    problems.extend(ledger_problems);
    if !problems.is_empty() {
        return Err(Fatal::many(problems));
    }
    Ok((lock, state))
}

pub fn load_product(root: &Path, untracked: bool) -> SpecResult<(ProductState, Vec<Problem>)> {
    let (_, index) = load_index_file(&root.join(INDEX_REL), INDEX_REL)?;
    scan_product(root, Scan::Local { untracked }, index)
}

enum Scan {
    Rollup,
    Local { untracked: bool },
}

fn scan_product(
    root: &Path,
    mode: Scan,
    index: IndexData,
) -> SpecResult<(ProductState, Vec<Problem>)> {
    let (cfg, problems) = load_repo(root, &index)?;
    // Validate the pinned ignore patterns in both modes. A rollup needs
    // the raw markers, not a second audit of every retired name.
    let rules = name_rules(&index)?;
    let (scanner, untracked) = match mode {
        Scan::Rollup => (Scanner::new(vec![], vec![], vec![]), false),
        Scan::Local { untracked } => (
            Scanner::new(rules, synonyms(&index), cfg.exceptions.clone()),
            untracked,
        ),
    };
    let paths = select(
        &try_list_files(root, untracked)?,
        cfg.include.as_deref(),
        &cfg.exclude,
    );
    let scan = scanner.try_scan(root, &paths)?;
    let mut impl_locs: BTreeMap<String, Vec<(String, usize)>> = BTreeMap::new();
    let mut verify_locs: BTreeMap<String, Vec<(String, usize)>> = BTreeMap::new();
    if matches!(mode, Scan::Local { .. }) {
        for marker in &scan.markers {
            if let Ok((ident, version)) = parse_marker_id(&marker.inner)
                && let Some(stmt) = index.statements.get(ident)
                && version == stmt.version
            {
                match marker.verb.as_str() {
                    "impl" => impl_locs
                        .entry(ident.to_owned())
                        .or_default()
                        .push((marker.path.clone(), marker.line)),
                    "verify" => verify_locs
                        .entry(ident.to_owned())
                        .or_default()
                        .push((marker.path.clone(), marker.line)),
                    _ => {}
                }
            }
        }
    }
    let mut pointer_failures: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut cache = BTreeMap::new();
    for (sid, pointers) in &cfg.evidence {
        for p in pointers {
            if let Some(why) = resolve_pointer(root, p, &mut cache) {
                pointer_failures.entry(sid.clone()).or_default().push(why);
            }
        }
    }
    Ok((
        ProductState {
            index,
            cfg,
            scan,
            impl_locs,
            verify_locs,
            pointer_failures,
        },
        problems,
    ))
}

fn marker_text(verb: &str, sid: &str, version: u64) -> String {
    if version == 1 {
        format!("spec[{verb} {sid}]")
    } else {
        format!("spec[{verb} {sid}+{version}]")
    }
}

fn where_list(places: &[(String, usize)]) -> Vec<String> {
    places.iter().map(|(f, l)| format!("{f}:{l}")).collect()
}

fn is_added(occ: &RetiredOccurrence, added: &BTreeMap<String, AddedSet>) -> bool {
    if occ.path.ends_with('/') {
        return added
            .iter()
            .any(|(p, lines)| p.starts_with(&occ.path) && lines.contains(0));
    }
    added.get(&occ.path).is_some_and(|s| s.contains(occ.line))
}

pub fn name_problem(occ: &RetiredOccurrence, term: &RuledRetiredTerm) -> Problem {
    let new = suggest(&occ.identifier, &occ.name, &term.canonical);
    let rename = if new.is_empty() {
        format!("use \"{}\"", term.canonical)
    } else {
        format!("rename to {new}")
    };
    let kept = if term.entry.kept.is_some() {
        format!(
            ", or if this is a sense the glossary keeps for \"{}\", add an exception with a reason to .spec/repo.json",
            occ.name
        )
    } else {
        String::new()
    };
    Problem::new(
        &occ.path,
        occ.line,
        format!("retired name \"{}\" in {}", occ.name, occ.identifier),
        format!("{rename}{kept}"),
    )
    .with_detail(format!(
        "glossary: {} (was \"{}\" until {})",
        term.canonical, occ.name, term.entry.since
    ))
    .with_gate("4")
}

#[derive(Clone, Debug, Serialize)]
pub struct PinnedSummary {
    pub commit: String,
    pub sha256: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct NameSummary {
    pub count: usize,
    pub excepted: usize,
    pub ledger: Option<usize>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ProductSummary {
    pub files: usize,
    pub names: BTreeMap<String, NameSummary>,
    pub pinned: PinnedSummary,
}

pub fn check_product(
    root: &Path,
    diff_base: Option<&str>,
) -> SpecResult<(Vec<Problem>, Vec<Value>, ProductSummary)> {
    check_product_with_pin(root, diff_base, None)
}

/// Optionally compare the product's index with a trusted Git clone as well
/// as its local digest. Use the same input bytes for the gate and the scan.
pub fn check_product_with_pin(
    root: &Path,
    diff_base: Option<&str>,
    verify_pin: Option<&Path>,
) -> SpecResult<(Vec<Problem>, Vec<Value>, ProductSummary)> {
    let lock = read_lock(root)?;
    let (raw, index) = load_index_file(&root.join(INDEX_REL), INDEX_REL)?;
    let (mut problems, lock) = lock_problems(lock, &raw);
    if let Some(source) = verify_pin {
        let expected = committed_index(source, &lock.commit).ok_or_else(|| {
            Fatal::one(Problem::new(
                LOCK_REL,
                1,
                "cannot read the pinned index from the local specification clone",
                "pass the Git root containing that full commit and a regular index.json up to 8 MiB",
            ))
        })?;
        if expected != raw {
            problems.push(
                Problem::new(
                    INDEX_REL,
                    1,
                    format!(".spec/index.json differs from the index at {}", lock.commit),
                    "compare the pinned index and commit before running cumulus spec sync",
                )
                .with_gate("1"),
            );
        }
    }
    let (state, more) = scan_product(root, Scan::Local { untracked: true }, index)?;
    problems.extend(more);
    let (ledger_text, ledger, more_ledger) = load_ledger(root, &state.index)?;
    problems.extend(more_ledger);
    let mut report: Vec<Value> = Vec::new();

    // Gates 2 and 3: markers.
    for m in &state.scan.markers {
        let Ok((ident, version)) = parse_marker_id(&m.inner) else {
            problems.push(
                Problem::new(
                    &m.path,
                    m.line,
                    format!("malformed marker spec[{} {}]", m.verb, m.inner),
                    format!(
                        "write spec[{} id] or spec[{} id+N] with an id from the spec",
                        m.verb, m.verb
                    ),
                )
                .with_gate("2"),
            );
            continue;
        };
        let Some(stmt) = state.index.statements.get(ident) else {
            if let Some(new_id) = renamed_to(&state.index, ident) {
                let new_ver = state.index.statements[new_id].version;
                problems.push(
                    Problem::new(
                        &m.path,
                        m.line,
                        format!("marker cites {ident}, which was renamed to {new_id}"),
                        format!("write {}", marker_text(&m.verb, new_id, new_ver)),
                    )
                    .with_gate("2"),
                );
            } else {
                problems.push(
                    Problem::new(
                        &m.path,
                        m.line,
                        format!("marker cites {ident}, which is not in the pinned spec"),
                        "find the right id with cumulus spec find, or sync a spec that holds it",
                    )
                    .with_gate("2"),
                );
            }
            continue;
        };
        if stmt.status == "retired" {
            let fix = match stmt
                .replaced_by
                .as_deref()
                .and_then(|t| state.index.statements.get(t).map(|ts| (t, ts.version)))
            {
                Some((target, tver)) => format!(
                    "cite {} instead, or remove the marker",
                    marker_text(&m.verb, target, tver)
                ),
                None => "remove the marker".to_owned(),
            };
            let detail = stmt
                .replaced_by
                .as_deref()
                .map_or_else(String::new, |t| format!("replaced by {t}"));
            problems.push(
                Problem::new(
                    &m.path,
                    m.line,
                    format!("marker cites retired statement {ident}"),
                    fix,
                )
                .with_detail(detail)
                .with_gate("2"),
            );
            continue;
        }
        if version > stmt.version {
            problems.push(
                Problem::new(
                    &m.path,
                    m.line,
                    format!(
                        "marker cites version {version} of {ident}; the pinned spec holds version {}",
                        stmt.version
                    ),
                    format!(
                        "write {}, or sync the spec that holds the newer version",
                        marker_text(&m.verb, ident, stmt.version)
                    ),
                )
                .with_gate("2"),
            );
        } else if version < stmt.version {
            problems.push(
                Problem::new(
                    &m.path,
                    m.line,
                    format!(
                        "marker cites version {version} of {ident}; the pinned spec holds version {}",
                        stmt.version
                    ),
                    format!(
                        "review this code against the new text (cumulus spec show {ident}), then write {}",
                        marker_text(&m.verb, ident, stmt.version)
                    ),
                )
                .with_detail(format!("now: {}", stmt.text))
                .with_gate("3"),
            );
        }
        if m.verb == "impl" && stmt.status == "proposed" {
            report.push(json!({
                "file": m.path,
                "id": ident,
                "kind": "impl-on-proposed",
                "line": m.line,
                "message": format!("impl marker on proposed statement {ident}"),
            }));
        }
    }

    // Gate 4: retired-name counts.
    let current = counts(&state.scan);
    let retired = retired_names(&state.index);
    let added = match diff_base {
        Some(reference) => Some(added_lines(root, reference).map_err(|err| {
            Fatal::usage(
                format!("git diff against \"{reference}\" failed: {err}"),
                "pass a commit or branch that exists, such as origin/main",
            )
        })?),
        None => None,
    };

    for (name, term) in &retired {
        let have = current.get(name).copied().unwrap_or(0);
        let Some(&stored) = ledger.names.get(name) else {
            if have > 0 {
                problems.push(
                    Problem::new(
                        LEDGER_REL,
                        1,
                        format!(
                            "retired name \"{name}\" has {} and no ledger entry",
                            count_noun(have, "occurrence")
                        ),
                        "run cumulus spec ledger --init to record the starting count",
                    )
                    .with_detail(format!(
                        "glossary: {} (was \"{name}\" until {})",
                        term.canonical, term.entry.since
                    ))
                    .with_gate("4"),
                );
            }
            continue;
        };
        if have > stored {
            let line = json_line(&ledger_text, name);
            if let Some(ref added_map) = added {
                let listed: Vec<&RetiredOccurrence> = state
                    .scan
                    .occurrences
                    .iter()
                    .filter(|o| &o.name == name && is_added(o, added_map))
                    .collect();
                if listed.is_empty() {
                    problems.push(
                        Problem::new(
                            LEDGER_REL,
                            line,
                            format!(
                                "retired name \"{name}\": {}, the ledger allows {stored}, and no added line holds it",
                                count_noun(have, "occurrence")
                            ),
                            format!(
                                "rename {} of \"{name}\" to \"{}\"",
                                count_noun(have - stored, "use"),
                                term.canonical
                            ),
                        )
                        .with_detail(format!(
                            "glossary: {} (was \"{name}\" until {})",
                            term.canonical, term.entry.since
                        ))
                        .with_gate("4"),
                    );
                } else {
                    for o in listed {
                        problems.push(name_problem(o, term));
                    }
                }
            } else {
                problems.push(
                    Problem::new(
                        LEDGER_REL,
                        line,
                        format!(
                            "retired name \"{name}\": {}, the ledger allows {stored}",
                            count_noun(have, "occurrence")
                        ),
                        format!(
                            "rename the new uses to \"{}\"; run check with --diff-base REF to list the lines your change added",
                            term.canonical
                        ),
                    )
                    .with_detail(format!(
                        "glossary: {} (was \"{name}\" until {})",
                        term.canonical, term.entry.since
                    ))
                    .with_gate("4"),
                );
            }
        } else if have < stored {
            report.push(json!({
                "count": have,
                "kind": "below-ledger",
                "ledger": stored,
                "message": format!(
                    "\"{name}\": {}, below the ledger's {stored}; run cumulus spec ledger --tighten",
                    count_noun(have, "occurrence")
                ),
                "name": name,
            }));
        }
    }

    // Gate 5: evidence pointers.
    let mut sorted_evidence: Vec<(&String, &Vec<Pointer>)> = state.cfg.evidence.iter().collect();
    sorted_evidence.sort_by_key(|(a, _)| *a);
    let mut cache = BTreeMap::new();
    for (sid, pointers) in sorted_evidence {
        for p in pointers {
            if let Some(why) = resolve_pointer(root, p, &mut cache) {
                problems.push(
                    Problem::new(
                        REPO_REL,
                        p.line,
                        format!("evidence pointer for {sid} does not resolve: {why}"),
                        "restore the evidence, or correct the pointer in .spec/repo.json",
                    )
                    .with_gate("5"),
                );
            }
        }
    }

    // Gate 6: verified statements stay verified.
    for sid in &ledger.verified {
        if !state.index.statements.contains_key(sid) {
            continue;
        }
        if !state.verified(sid) {
            let mut reasons = Vec::new();
            if state.verify_locs.get(sid).is_none_or(Vec::is_empty) {
                reasons.push("no verify marker".to_owned());
            }
            if let Some(fails) = state.pointer_failures.get(sid) {
                reasons.extend(fails.iter().cloned());
            }
            problems.push(
                Problem::new(
                    LEDGER_REL,
                    json_line(&ledger_text, sid),
                    format!(
                        "{sid} reached verified here and is no longer verified: {}",
                        reasons.join("; ")
                    ),
                    format!(
                        "restore the verify marker and evidence, or remove {sid} from the verified list in the same change"
                    ),
                )
                .with_gate("6"),
            );
        }
    }

    // Report items.
    for (sid, stmt) in &state.index.statements {
        if !state.in_scope(sid) {
            continue;
        }
        let has_impl = state.impl_locs.get(sid).is_some_and(|v| !v.is_empty());
        let has_verify = state.verify_locs.get(sid).is_some_and(|v| !v.is_empty());
        if stmt.status == "accepted" && !has_impl {
            report.push(json!({
                "id": sid,
                "kind": "no-impl",
                "message": format!("{sid} is accepted and in scope with no impl marker"),
            }));
        }
        if has_impl && !has_verify {
            report.push(json!({
                "id": sid,
                "kind": "no-verify",
                "message": format!("{sid} has impl and no verify marker"),
            }));
        }
        if state.verified(sid) && !ledger.verified.contains(sid) {
            let locs = where_list(&state.verify_locs[sid]);
            report.push(json!({
                "id": sid,
                "kind": "newly-verified",
                "message": format!(
                    "{sid} is verified (verify at {}) and not in the ledger; run cumulus spec ledger --tighten to record it",
                    locs.join(", ")
                ),
                "verify": locs,
            }));
        }
        if state.verified(sid) {
            let have_kinds: BTreeSet<&str> = state
                .cfg
                .evidence
                .get(sid)
                .into_iter()
                .flatten()
                .map(|p| p.kind.as_str())
                .collect();
            let missing: Vec<&str> = stmt
                .evidence
                .iter()
                .map(String::as_str)
                .filter(|&k| k != "test" && k != "none" && !have_kinds.contains(k))
                .collect();
            if !missing.is_empty() {
                let locs = where_list(&state.verify_locs[sid]);
                report.push(json!({
                    "evidence": missing,
                    "id": sid,
                    "kind": "no-pointer",
                    "message": format!(
                        "{sid} counts as verified with no evidence pointer for {}; its proof is the verify marker at {}",
                        missing.join(", "),
                        locs.join(", ")
                    ),
                }));
            }
        }
    }

    for ((term, phrase), hits) in &state.scan.synonyms {
        let first: Vec<String> = hits
            .iter()
            .take(3)
            .map(|(f, n)| format!("{f}:{n}"))
            .collect();
        let ellipsis = if hits.len() > 3 { ", ..." } else { "" };
        let locations: Vec<Value> = hits
            .iter()
            .map(|(f, n)| json!({"file": f, "line": n}))
            .collect();
        report.push(json!({
            "count": hits.len(),
            "kind": "synonym",
            "locations": locations,
            "message": format!(
                "refused synonym \"{phrase}\" of {term}: {} ({}{ellipsis})",
                hits.len(),
                first.join(", ")
            ),
            "synonym": phrase,
            "term": term,
        }));
    }

    for (reason, paths) in &state.scan.skipped {
        let (one, many) = match reason.as_str() {
            "large" => ("file over 2 MiB", "files over 2 MiB"),
            "binary" => ("binary file", "binary files"),
            "link" => ("symbolic link", "symbolic links"),
            _ => ("file", "files"),
        };
        let label = if paths.len() == 1 { one } else { many };
        let head: Vec<&str> = paths.iter().take(5).map(String::as_str).collect();
        let more = if paths.len() > 5 {
            format!(", and {} more", paths.len() - 5)
        } else {
            String::new()
        };
        report.push(json!({
            "files": paths,
            "kind": "skipped",
            "message": format!("skipped {} {label}: {}{more}", paths.len(), head.join(", ")),
            "reason": reason,
        }));
    }

    for (i, (name, glob)) in state.cfg.exceptions.iter().enumerate() {
        if !state.scan.exceptions_used.contains(&i) {
            report.push(json!({
                "file": REPO_REL,
                "kind": "unused-exception",
                "line": state.cfg.exception_lines[i],
                "message": format!(
                    "exception for \"{name}\" at {} matches no use; remove it",
                    glob.pattern
                ),
                "name": name,
                "path": glob.pattern,
            }));
        }
    }

    if let Some(reference) = diff_base {
        let (more_probs, review_items) = compare_with_base(
            root,
            reference,
            &lock,
            &state.index,
            &ledger,
            &ledger_text,
            &state.cfg,
        );
        problems.extend(more_probs);
        report.extend(review_items);
    }

    let names_summary: BTreeMap<String, NameSummary> = retired
        .keys()
        .map(|name| {
            (
                name.clone(),
                NameSummary {
                    count: current.get(name).copied().unwrap_or(0),
                    excepted: state.scan.excepted.get(name).copied().unwrap_or(0),
                    ledger: ledger.names.get(name).copied(),
                },
            )
        })
        .collect();

    let summary = ProductSummary {
        files: state.scan.files,
        names: names_summary,
        pinned: PinnedSummary {
            commit: lock.commit,
            sha256: lock.sha256,
        },
    };
    Ok((problems, report, summary))
}

fn git_show(root: &Path, reference: &str, rel: &str) -> Option<Vec<u8>> {
    if reference.is_empty() || reference.starts_with('-') {
        return None;
    }
    let out = sanitized_git(root)
        .args(["show", &format!("{reference}:./{rel}")])
        .output()
        .ok()?;
    out.status.success().then_some(out.stdout)
}

fn json_at(root: &Path, reference: &str, rel: &str) -> Option<Value> {
    let raw = git_show(root, reference, rel)?;
    let text = std::str::from_utf8(&raw).ok()?;
    serde_json::from_str(text).ok()
}

fn ref_exists(root: &Path, reference: &str) -> bool {
    if reference.is_empty() || reference.starts_with('-') {
        return false;
    }
    sanitized_git(root)
        .args([
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{reference}^{{commit}}"),
        ])
        .output()
        .is_ok_and(|o| o.status.success())
}

pub fn compare_with_base(
    root: &Path,
    reference: &str,
    lock: &LockData,
    index: &IndexData,
    ledger: &LedgerData,
    ledger_text: &str,
    cfg: &RepoConfig,
) -> (Vec<Problem>, Vec<Value>) {
    let mut problems = Vec::new();
    let mut report = Vec::new();

    let old_lock = json_at(root, reference, LOCK_REL);
    let old_index_val = json_at(root, reference, INDEX_REL);
    let old_index = old_index_val
        .as_ref()
        .and_then(|v| validate_index(v, INDEX_REL).ok());

    if let Some(old_lock_obj) = old_lock.as_ref().and_then(Value::as_object)
        && let Some(old_sha) = old_lock_obj.get("sha256").and_then(Value::as_str)
        && old_sha != lock.sha256
    {
        let old_commit = old_lock_obj
            .get("commit")
            .and_then(Value::as_str)
            .unwrap_or("");
        if old_commit == lock.commit {
            let c_short = prefix12(&lock.commit);
            let old_s_short = prefix12(old_sha);
            let new_s_short = prefix12(&lock.sha256);
            problems.push(
                Problem::new(
                    LOCK_REL,
                    1,
                    format!(
                        ".spec/index.json changed since {reference} under the same spec commit {c_short}"
                    ),
                    format!(
                        "restore .spec/index.json and .spec/lock.json from {reference}, or sync the index built at a new spec commit"
                    ),
                )
                .with_detail(format!(
                    "sha256 {old_s_short} at {reference}, {new_s_short} now"
                ))
                .with_gate("1"),
            );
        }
        for msg in spec_changes(old_commit, &lock.commit, old_index.as_ref(), index) {
            report.push(json!({
                "kind": "pinned-spec",
                "message": msg,
            }));
        }
    }

    if let Some(old_ledger_obj) =
        json_at(root, reference, LEDGER_REL).and_then(|v| v.as_object().cloned())
        && let Some(old_names) = old_ledger_obj.get("names").and_then(Value::as_object)
    {
        let old_retired = match &old_index {
            Some(oi) => retired_names(oi),
            None => retired_names(index),
        };
        for (name, &count) in &ledger.names {
            let count_u64 = count as u64;
            let before_val = old_names.get(name);
            let before = match before_val {
                Some(v) if !v.is_boolean() && v.as_u64().is_some() => v.as_u64().unwrap(),
                _ => {
                    if !old_retired.contains_key(name) {
                        continue;
                    }
                    0
                }
            };
            if count_u64 > before {
                problems.push(
                    Problem::new(
                        LEDGER_REL,
                        json_line(ledger_text, name),
                        format!(
                            "ledger count for \"{name}\" rose from {before} to {count} since {reference}"
                        ),
                        format!(
                            "set it back to {before} and rename the new uses; ledger counts only fall"
                        ),
                    )
                    .with_gate("4"),
                );
            }
        }
        if let Some(old_ver_arr) = old_ledger_obj.get("verified").and_then(Value::as_array) {
            let old_set: BTreeSet<&str> = old_ver_arr.iter().filter_map(Value::as_str).collect();
            let new_set: BTreeSet<&str> = ledger.verified.iter().map(String::as_str).collect();
            for sid in old_set.difference(&new_set) {
                report.push(json!({
                    "id": sid,
                    "kind": "review",
                    "message": format!("{sid} left the verified list since {reference}"),
                    "what": "verified",
                }));
            }
        }
    }

    let mut old_repo = json_at(root, reference, REPO_REL);
    if old_repo.is_none() && old_lock.is_none() && ref_exists(root, reference) {
        let c_short = prefix12(&lock.commit);
        report.push(json!({
            "kind": "review",
            "message": format!(
                "{reference} has no spec pin; this change adds the first one, at spec {c_short}"
            ),
            "what": "pin",
        }));
        old_repo = Some(json!({}));
    }

    if let Some(old_repo_obj) = old_repo.as_ref().and_then(Value::as_object) {
        let old_scan = old_repo_obj.get("scan").and_then(Value::as_object);
        let old_exclude: BTreeSet<&str> = old_scan
            .and_then(|s| s.get("exclude"))
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        let new_exclude: BTreeSet<&str> = cfg.exclude.iter().map(String::as_str).collect();
        for pat in new_exclude.difference(&old_exclude) {
            report.push(json!({
                "kind": "review",
                "message": format!("scan.exclude added {pat} since {reference}"),
                "path": pat,
                "what": "scope",
            }));
        }

        if let Some(ref cur_inc) = cfg.include {
            match old_scan
                .and_then(|s| s.get("include"))
                .and_then(Value::as_array)
            {
                None => {
                    report.push(json!({
                        "kind": "review",
                        "message": format!(
                            "scan.include now limits the scan to {} since {reference}",
                            cur_inc.join(", ")
                        ),
                        "what": "scope",
                    }));
                }
                Some(old_inc_arr) => {
                    let old_inc: BTreeSet<&str> =
                        old_inc_arr.iter().filter_map(Value::as_str).collect();
                    let new_inc: BTreeSet<&str> = cur_inc.iter().map(String::as_str).collect();
                    for pat in old_inc.difference(&new_inc) {
                        report.push(json!({
                            "kind": "review",
                            "message": format!("scan.include dropped {pat} since {reference}"),
                            "path": pat,
                            "what": "scope",
                        }));
                    }
                }
            }
        }

        let mut old_exceptions: BTreeSet<(Option<&str>, Option<&str>)> = BTreeSet::new();
        if let Some(exc_arr) = old_repo_obj.get("exceptions").and_then(Value::as_array) {
            for e in exc_arr {
                if let Some(eo) = e.as_object() {
                    old_exceptions.insert((
                        eo.get("name").and_then(Value::as_str),
                        eo.get("path").and_then(Value::as_str),
                    ));
                }
            }
        }
        for (name, glob) in &cfg.exceptions {
            if !old_exceptions.contains(&(Some(name.as_str()), Some(glob.pattern.as_str()))) {
                report.push(json!({
                    "kind": "review",
                    "message": format!(
                        "exception added for {name} at {} since {reference}",
                        glob.pattern
                    ),
                    "name": name,
                    "path": glob.pattern,
                    "what": "exception",
                }));
            }
        }

        if let Some(old_comps) = old_repo_obj.get("components").and_then(Value::as_array) {
            let old_set: BTreeSet<&str> = old_comps.iter().filter_map(Value::as_str).collect();
            let new_set: BTreeSet<&str> = cfg.components.iter().map(String::as_str).collect();
            for c in old_set.difference(&new_set) {
                report.push(json!({
                    "kind": "review",
                    "message": format!("component {c} left .spec/repo.json since {reference}"),
                    "what": "scope",
                }));
            }
        }
    }

    (problems, report)
}

pub fn spec_changes(
    old_commit: &str,
    new_commit: &str,
    old: Option<&IndexData>,
    new_index: &IndexData,
) -> Vec<String> {
    let old_short = prefix12(old_commit);
    let new_short = prefix12(new_commit);
    let mut lines = vec![format!("pinned spec moved from {old_short} to {new_short}")];
    let Some(old) = old else {
        return lines;
    };
    let all_terms: BTreeSet<&str> = old
        .terms
        .keys()
        .chain(new_index.terms.keys())
        .map(String::as_str)
        .collect();
    for name in all_terms {
        match (old.terms.get(name), new_index.terms.get(name)) {
            (None, Some(_)) => lines.push(format!("added term {name}")),
            (Some(_), None) => lines.push(format!("removed term {name}")),
            (Some(a), Some(b)) => {
                if a.status != b.status {
                    lines.push(format!(
                        "term {name} went from {} to {}",
                        a.status, b.status
                    ));
                }
                let a_was: BTreeSet<&str> = a.was.iter().map(String::as_str).collect();
                let b_was: BTreeSet<&str> = b.was.iter().map(String::as_str).collect();
                for gone in a_was.difference(&b_was) {
                    lines.push(format!("term {name} no longer retires \"{gone}\""));
                }
                for added in b_was.difference(&a_was) {
                    lines.push(format!("term {name} now retires \"{added}\""));
                }
                if a.ignore != b.ignore {
                    lines.push(format!("term {name} changed its ignore patterns"));
                }
            }
            (None, None) => {}
        }
    }
    let all_stmts: BTreeSet<&str> = old
        .statements
        .keys()
        .chain(new_index.statements.keys())
        .map(String::as_str)
        .collect();
    for sid in all_stmts {
        match (old.statements.get(sid), new_index.statements.get(sid)) {
            (None, Some(_)) => lines.push(format!("added statement {sid}")),
            (Some(_), None) => lines.push(format!("removed statement {sid}")),
            (Some(a), Some(b)) => {
                if a.version != b.version {
                    lines.push(format!(
                        "statement {sid} went from version {} to {}",
                        a.version, b.version
                    ));
                } else if a.hash != b.hash {
                    lines.push(format!(
                        "statement {sid} changed its wording at version {}",
                        b.version
                    ));
                }
                if a.status != b.status {
                    lines.push(format!("statement {sid} changed status"));
                }
                if a.applies != b.applies {
                    lines.push(format!("statement {sid} changed applies"));
                }
                if a.evidence != b.evidence {
                    lines.push(format!("statement {sid} changed evidence"));
                }
            }
            (None, None) => {}
        }
    }
    lines
}

pub fn ledger_command(root: &Path, init: bool) -> SpecResult<(Vec<String>, LedgerData)> {
    require_lock(root)?;
    let (state, problems) = load_product(root, false)?;
    let blocking: Vec<Problem> = problems.into_iter().filter(|p| p.gate == "7").collect();
    if !blocking.is_empty() {
        return Err(Fatal::many(blocking));
    }
    let current = counts(&state.scan);
    let retired = retired_names(&state.index);
    let exists = root.join(LEDGER_REL).is_file();
    let mut changes = Vec::new();
    let mut ledger = if exists {
        let (_, led, _) = load_ledger(root, &state.index)?;
        led
    } else if init {
        LedgerData::default()
    } else {
        return Err(Fatal::one(Problem::new(
            LEDGER_REL,
            1,
            ".spec/ledger.json is missing",
            "run cumulus spec ledger --init",
        )));
    };

    for name in retired.keys() {
        let have = current.get(name).copied().unwrap_or(0);
        if let Some(&stored) = ledger.names.get(name) {
            if !init && have < stored {
                changes.push(format!("{name}: {stored} -> {have}"));
                ledger.names.insert(name.clone(), have);
            }
        } else if init {
            ledger.names.insert(name.clone(), have);
            changes.push(format!("{name}: recorded {have}"));
        }
    }

    for sid in state.index.statements.keys() {
        if state.in_scope(sid) && state.verified(sid) && !ledger.verified.contains(sid) {
            ledger.verified.push(sid.clone());
            changes.push(format!("verified: added {sid}"));
        }
    }
    ledger.verified.sort();
    ledger.verified.dedup();
    write_ledger(root, &ledger)?;
    Ok((changes, ledger))
}

#[allow(dead_code)]
pub fn check_canonical_index_bytes(index: &IndexData, raw: &[u8]) -> bool {
    render_index(index).as_bytes() == raw
}
