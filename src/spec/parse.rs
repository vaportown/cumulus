//! Parsers for `glossary.md`, `behaviour/*.md`, `decisions/NNNN-*.md`, and `components.json`.

use crate::spec::{Problem, json_line, pattern::IgnorePattern};
use indexmap::IndexMap;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeSet;
use std::sync::LazyLock;
use time::{Date, Month};

pub const EVIDENCE_KINDS: [&str; 5] = ["test", "model", "proof", "journey", "budget"];
pub const TERM_STATUSES: [&str; 2] = ["ruled", "proposed"];
pub const STATEMENT_STATUSES: [&str; 3] = ["accepted", "proposed", "retired"];
pub const DECISION_SECTIONS: [&str; 5] = [
    "Status",
    "Context",
    "Decision",
    "Alternatives",
    "Consequences",
];

static SEGMENT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-z0-9]+(?:-[a-z0-9]+)*$").unwrap());
static ID_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[a-z0-9]+(?:-[a-z0-9]+)*(?:\.[a-z0-9]+(?:-[a-z0-9]+)*){1,3}$").unwrap()
});
static TERM_NAME_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9]+(?:[ .-][A-Za-z0-9]+)*$").unwrap());
static RETIRED_NAME_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z]+$").unwrap());
static HEADING_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^#{1,6}(?:[ \t]|$)").unwrap());
static MARKER_LINE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(term|spec)\[([^\[\]]*)\]$").unwrap());
static MARKER_LIKE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^\s*(term|spec)\s*\[").unwrap());
static FENCE_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^ {0,3}(`{3,}|~{3,})").unwrap());
static FIELD_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^- ([a-z][a-z-]*): (\S(?:.*\S)?)$").unwrap());
static DATE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[0-9]{4}-[0-9]{2}-[0-9]{2}$").unwrap());
static OWNER_SOURCE_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^owner (\S+)$").unwrap());
static DECISION_PATH_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^decisions/([0-9]{4})-[a-z0-9]+(?:-[a-z0-9]+)*\.md$").unwrap());
static DECISION_FILE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^([0-9]{4})-[a-z0-9]+(?:-[a-z0-9]+)*\.md$").unwrap());
static COMPONENT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-z][a-z0-9]*(?:-[a-z0-9]+)*$").unwrap());
static REPOSITORY_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9._-]+/[A-Za-z0-9._-]+$").unwrap());
static VERSION_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[1-9][0-9]*$").unwrap());
static DECISION_STATUS_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(proposed|accepted|superseded by ([0-9]{4}))$").unwrap());

const TERM_SCHEMA: &[(&str, usize, Option<usize>)] = &[
    ("status", 1, Some(1)),
    ("since", 1, Some(1)),
    ("source", 1, Some(1)),
    ("was", 0, None),
    ("kept", 0, Some(1)),
    ("never", 0, Some(1)),
    ("ignore", 0, None),
    ("note", 0, None),
];

const STATEMENT_SCHEMA: &[(&str, usize, Option<usize>)] = &[
    ("status", 1, Some(1)),
    ("source", 1, Some(1)),
    ("applies", 1, Some(1)),
    ("evidence", 1, Some(1)),
    ("critical", 0, Some(1)),
    ("was", 0, None),
    ("replaced-by", 0, Some(1)),
    ("note", 0, None),
];

pub fn is_valid_id(id: &str) -> bool {
    ID_RE.is_match(id)
}

pub fn is_decision_path(value: &str) -> bool {
    DECISION_PATH_RE.is_match(value)
}

pub fn normalize(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn valid_date(value: &str) -> bool {
    if !value.is_ascii() || !DATE_RE.is_match(value) {
        return false;
    }
    let Some(Ok(year)) = value.get(0..4).map(str::parse::<i32>) else {
        return false;
    };
    let Some(Ok(month_num)) = value.get(5..7).map(str::parse::<u8>) else {
        return false;
    };
    let Some(Ok(day)) = value.get(8..10).map(str::parse::<u8>) else {
        return false;
    };
    let Ok(month) = Month::try_from(month_num) else {
        return false;
    };
    Date::from_calendar_date(year, month, day).is_ok()
}

/// Split `id` or `id+N` into `(id, version)`.
pub fn parse_marker_id(inner: &str) -> Result<(&str, u64), String> {
    let (ident, ver) = match inner.split_once('+') {
        Some((i, v)) => (i, Some(v)),
        None => (inner, None),
    };
    if !ID_RE.is_match(ident) {
        return Err(format!(
            "id \"{ident}\" must be two to four dot-separated segments of lowercase letters, digits, and single hyphens"
        ));
    }
    let Some(version_str) = ver else {
        return Ok((ident, 1));
    };
    if !VERSION_RE.is_match(version_str) {
        return Err(format!(
            "version \"{version_str}\" must be a whole number of 2 or more; no suffix means version 1"
        ));
    }
    let Ok(version) = version_str.parse::<u64>() else {
        return Err(format!(
            "version \"{version_str}\" must be a whole number of 2 or more; no suffix means version 1"
        ));
    };
    if version < 2 {
        return Err(format!(
            "version \"{version_str}\" must be a whole number of 2 or more; no suffix means version 1"
        ));
    }
    Ok((ident, version))
}

#[derive(Clone, Debug)]
pub struct RawEntry {
    pub kind: String,
    pub inner: String,
    pub file: String,
    pub line: usize,
    pub body: Vec<(usize, String)>,
    pub fields: Vec<(String, String, usize)>,
}

#[derive(Clone, Debug)]
pub struct Term {
    pub name: String,
    pub file: String,
    pub line: usize,
    pub status: String,
    pub since: String,
    pub source: (String, usize),
    pub was: Vec<(String, usize)>,
    pub kept: Option<String>,
    pub never: Vec<String>,
    pub ignore: Vec<(String, usize)>,
    pub compiled_ignore: Vec<IgnorePattern>,
    pub note: Vec<String>,
    pub body: Vec<(usize, String)>,
    pub fields: Vec<(String, String, usize)>,
}

impl Term {
    pub fn text(&self) -> String {
        let joined = self
            .body
            .iter()
            .map(|(_, line)| line.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        normalize(&joined)
    }
}

#[derive(Clone, Debug)]
pub struct Statement {
    pub id: String,
    pub version: u64,
    pub file: String,
    pub line: usize,
    pub status: String,
    pub source: (String, usize),
    pub applies: Vec<String>,
    pub applies_line: usize,
    pub evidence: Vec<String>,
    pub critical: bool,
    pub was: Vec<(String, usize)>,
    pub replaced_by: Option<(String, usize)>,
    pub note: Vec<String>,
    pub body: Vec<(usize, String)>,
    pub fields: Vec<(String, String, usize)>,
}

impl Statement {
    pub fn text(&self) -> String {
        let joined = self
            .body
            .iter()
            .map(|(_, line)| line.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        normalize(&joined)
    }
}

#[derive(Clone, Debug)]
pub struct Decision {
    pub number: String,
    pub file: String,
    pub title: String,
    pub status: String,
    pub status_line: usize,
    pub superseded_by: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComponentDef {
    pub is: String,
    pub repositories: Vec<String>,
}

pub fn split_entries(path: &str, text: &str, kind: &str) -> (Vec<RawEntry>, Vec<Problem>) {
    let mut problems = Vec::new();
    let mut entries: Vec<RawEntry> = Vec::new();
    let mut current: Option<usize> = None;
    let mut in_fields = false;
    let mut fence = String::new();
    let schema = if kind == "term" {
        TERM_SCHEMA
    } else {
        STATEMENT_SCHEMA
    };
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);

    for (idx, raw_line) in text.split('\n').enumerate() {
        let number = idx + 1;
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if !fence.is_empty() {
            let stripped = line.trim();
            let fence_char = fence.chars().next().unwrap();
            if stripped.starts_with(&fence) && stripped.chars().all(|c| c == fence_char) {
                fence.clear();
            }
            continue;
        }
        if current.is_none()
            && let Some(caps) = FENCE_RE.captures(line)
        {
            fence = caps[1].to_owned();
            continue;
        }
        if HEADING_RE.is_match(line) {
            current = None;
            continue;
        }
        if MARKER_LIKE_RE.is_match(line)
            && !(line.starts_with("term[") || line.starts_with("spec["))
        {
            problems.push(
                Problem::new(
                    path,
                    number,
                    format!(
                        "marker \"{}\" does not start at column 0 as term[ or spec[",
                        line.trim()
                    ),
                    "write the marker in lowercase at the start of the line, with no space before the bracket",
                )
                .malformed(),
            );
            current = None;
            continue;
        }
        if line.starts_with("term[") || line.starts_with("spec[") {
            let Some(caps) = MARKER_LINE_RE.captures(line) else {
                problems.push(
                    Problem::new(
                        path,
                        number,
                        "marker must stand alone on its line",
                        "put the marker on a line of its own, with the entry text on the next line",
                    )
                    .malformed(),
                );
                current = None;
                continue;
            };
            if &caps[1] != kind {
                problems.push(
                    Problem::new(
                        path,
                        number,
                        format!(
                            "{}[...] entry in a file that holds {kind}[...] entries",
                            &caps[1]
                        ),
                        "move terms to glossary.md and statements to behaviour/*.md",
                    )
                    .malformed(),
                );
                current = None;
                continue;
            }
            entries.push(RawEntry {
                kind: kind.to_owned(),
                inner: caps[2].to_owned(),
                file: path.to_owned(),
                line: number,
                body: Vec::new(),
                fields: Vec::new(),
            });
            current = Some(entries.len() - 1);
            in_fields = false;
            continue;
        }
        let Some(entry_idx) = current else {
            if let Some(caps) = FIELD_RE.captures(line)
                && schema.iter().any(|(k, _, _)| *k == &caps[1])
            {
                problems.push(
                    Problem::new(
                        path,
                        number,
                        format!("field \"{}\" outside an entry", &caps[1]),
                        "put the field under its entry's marker, with no heading between them",
                    )
                    .malformed(),
                );
            }
            continue;
        };
        if line.starts_with("- ") || line == "-" {
            in_fields = true;
            let Some(caps) = FIELD_RE.captures(line) else {
                problems.push(
                    Problem::new(
                        path,
                        number,
                        format!("malformed field \"{line}\""),
                        "write each field as '- key: value' on one line",
                    )
                    .malformed(),
                );
                continue;
            };
            entries[entry_idx]
                .fields
                .push((caps[1].to_owned(), caps[2].to_owned(), number));
            continue;
        }
        if in_fields {
            if !line.trim().is_empty() {
                let entry = &entries[entry_idx];
                problems.push(
                    Problem::new(
                        path,
                        number,
                        format!("text after the fields of {}[{}]", entry.kind, entry.inner),
                        "end the entry with its fields; put commentary under a heading or before the next marker's heading",
                    )
                    .malformed(),
                );
            }
            continue;
        }
        entries[entry_idx].body.push((number, line.to_owned()));
    }

    for entry in &mut entries {
        while entry.body.first().is_some_and(|(_, l)| l.trim().is_empty()) {
            entry.body.remove(0);
        }
        while entry.body.last().is_some_and(|(_, l)| l.trim().is_empty()) {
            entry.body.pop();
        }
    }
    (entries, problems)
}

type FieldValues = IndexMap<String, Vec<(String, usize)>>;

fn collect_fields(
    raw: &RawEntry,
    schema: &[(&str, usize, Option<usize>)],
    label: &str,
) -> (FieldValues, Vec<Problem>) {
    let mut problems = Vec::new();
    let mut values: FieldValues = IndexMap::new();
    let schema_names: Vec<&str> = schema.iter().map(|(k, _, _)| *k).collect();
    for (key, value, number) in &raw.fields {
        if !schema.iter().any(|(k, _, _)| *k == key.as_str()) {
            problems.push(
                Problem::new(
                    &raw.file,
                    *number,
                    format!("unknown key \"{key}\" in {label}"),
                    format!("use one of: {}", schema_names.join(", ")),
                )
                .malformed(),
            );
            continue;
        }
        values
            .entry(key.clone())
            .or_default()
            .push((value.clone(), *number));
    }
    for &(key, low, high) in schema {
        let got = values.get(key).map_or(0, Vec::len);
        if got < low {
            problems.push(
                Problem::new(
                    &raw.file,
                    raw.line,
                    format!("{label} has no \"{key}\" field"),
                    format!("add '- {key}: ...' after the entry text"),
                )
                .malformed(),
            );
        }
        if let Some(max) = high
            && got > max
        {
            let err_line = values[key][max].1;
            let suffix = if max == 1 { "" } else { "s" };
            problems.push(
                Problem::new(
                    &raw.file,
                    err_line,
                    format!("{label} has more than {max} \"{key}\" field{suffix}"),
                    format!("keep one '- {key}:' field"),
                )
                .malformed(),
            );
        }
    }
    if raw.body.is_empty() {
        problems.push(
            Problem::new(
                &raw.file,
                raw.line,
                format!("{label} has no text"),
                "write the definition or statement on the lines after the marker",
            )
            .malformed(),
        );
    }
    (values, problems)
}

fn parse_comma_list(
    value: &str,
    number: usize,
    path: &str,
    label: &str,
    key: &str,
    problems: &mut Vec<Problem>,
) -> Vec<String> {
    let raw_items: Vec<&str> = value.split(',').map(str::trim).collect();
    if raw_items.iter().any(|it| it.is_empty()) {
        problems.push(
            Problem::new(
                path,
                number,
                format!("empty item in \"{key}\" of {label}"),
                "separate items with a comma and a space, with no empty items",
            )
            .malformed(),
        );
    }
    let items: Vec<String> = raw_items
        .into_iter()
        .filter(|it| !it.is_empty())
        .map(str::to_owned)
        .collect();
    let mut seen = BTreeSet::new();
    for item in &items {
        if !seen.insert(item.clone()) {
            problems.push(
                Problem::new(
                    path,
                    number,
                    format!("\"{item}\" is listed twice in \"{key}\" of {label}"),
                    "list each item once",
                )
                .malformed(),
            );
        }
    }
    items
}

fn validate_source(
    value: &str,
    number: usize,
    path: &str,
    label: &str,
    problems: &mut Vec<Problem>,
) {
    if let Some(caps) = OWNER_SOURCE_RE.captures(value) {
        if !valid_date(&caps[1]) {
            problems.push(
                Problem::new(
                    path,
                    number,
                    format!(
                        "source date \"{}\" of {label} is not a valid YYYY-MM-DD date",
                        &caps[1]
                    ),
                    "write the source as 'owner YYYY-MM-DD'",
                )
                .malformed(),
            );
        }
        return;
    }
    if !DECISION_PATH_RE.is_match(value) {
        problems.push(
            Problem::new(
                path,
                number,
                format!("source \"{value}\" of {label} is neither 'owner YYYY-MM-DD' nor a decision path"),
                "write 'owner YYYY-MM-DD' or 'decisions/NNNN-slug.md'",
            )
            .malformed(),
        );
    }
}

pub fn term_from_raw(raw: RawEntry) -> (Term, Vec<Problem>) {
    let label = format!("term[{}]", raw.inner);
    let mut problems = Vec::new();
    if !TERM_NAME_RE.is_match(&raw.inner) {
        problems.push(
            Problem::new(
                &raw.file,
                raw.line,
                format!(
                    "term name \"{}\" must be letters and digits, joined by single spaces, hyphens, or dots",
                    raw.inner
                ),
                "rename the term inside the brackets",
            )
            .malformed(),
        );
    }
    let (values, more) = collect_fields(&raw, TERM_SCHEMA, &label);
    problems.extend(more);

    let mut term = Term {
        name: raw.inner,
        file: raw.file,
        line: raw.line,
        status: String::new(),
        since: String::new(),
        source: (String::new(), 0),
        was: Vec::new(),
        kept: None,
        never: Vec::new(),
        ignore: Vec::new(),
        compiled_ignore: Vec::new(),
        note: Vec::new(),
        body: raw.body,
        fields: raw.fields,
    };

    if let Some((value, number)) = values.get("status").and_then(|v| v.first()) {
        if !TERM_STATUSES.contains(&value.as_str()) {
            problems.push(
                Problem::new(
                    &term.file,
                    *number,
                    format!("status \"{value}\" of {label} is not ruled or proposed"),
                    "write 'ruled' when the owner chose the name, 'proposed' otherwise",
                )
                .malformed(),
            );
        }
        term.status.clone_from(value);
    }
    if let Some((value, number)) = values.get("since").and_then(|v| v.first()) {
        if !valid_date(value) {
            problems.push(
                Problem::new(
                    &term.file,
                    *number,
                    format!("since \"{value}\" of {label} is not a valid YYYY-MM-DD date"),
                    "write the date the name took effect as YYYY-MM-DD",
                )
                .malformed(),
            );
        }
        term.since.clone_from(value);
    }
    if let Some((value, number)) = values.get("source").and_then(|v| v.first()) {
        validate_source(value, *number, &term.file, &label, &mut problems);
        term.source = (value.clone(), *number);
    }
    let mut seen_was = BTreeSet::new();
    for (value, number) in values.get("was").into_iter().flatten() {
        if !RETIRED_NAME_RE.is_match(value) {
            problems.push(
                Problem::new(
                    &term.file,
                    *number,
                    format!("retired name \"{value}\" of {label} must be one lowercase word"),
                    "write one 'was:' field per retired word, in lowercase letters only",
                )
                .malformed(),
            );
        } else if seen_was.contains(value) {
            problems.push(
                Problem::new(
                    &term.file,
                    *number,
                    format!("retired name \"{value}\" is listed twice in {label}"),
                    format!("keep one 'was: {value}' field"),
                )
                .malformed(),
            );
        }
        seen_was.insert(value.clone());
        term.was.push((value.clone(), *number));
    }
    if let Some((value, _)) = values.get("kept").and_then(|v| v.first()) {
        term.kept = Some(value.clone());
    }
    if let Some((value, number)) = values.get("never").and_then(|v| v.first()) {
        term.never = parse_comma_list(value, *number, &term.file, &label, "never", &mut problems);
    }
    for (value, number) in values.get("ignore").into_iter().flatten() {
        match IgnorePattern::compile(value) {
            Ok(compiled) => term.compiled_ignore.push(compiled),
            Err(err) => problems.push(
                Problem::new(
                    &term.file,
                    *number,
                    format!("ignore pattern of {label} does not compile: {err}"),
                    "fix the regular expression; inline flags such as (?i) go at the start",
                )
                .malformed(),
            ),
        }
        term.ignore.push((value.clone(), *number));
    }
    if let Some(notes) = values.get("note") {
        term.note = notes.iter().map(|(v, _)| v.clone()).collect();
    }
    (term, problems)
}

pub fn statement_from_raw(raw: RawEntry) -> (Statement, Vec<Problem>) {
    let label = format!("spec[{}]", raw.inner);
    let mut problems = Vec::new();
    let (id, version) = match parse_marker_id(&raw.inner) {
        Ok((i, v)) => (i.to_owned(), v),
        Err(reason) => {
            problems.push(
                Problem::new(
                    &raw.file,
                    raw.line,
                    reason,
                    "rename the statement inside the brackets",
                )
                .malformed(),
            );
            (raw.inner.clone(), 1)
        }
    };
    let (values, more) = collect_fields(&raw, STATEMENT_SCHEMA, &label);
    problems.extend(more);

    let mut stmt = Statement {
        id,
        version,
        file: raw.file,
        line: raw.line,
        status: String::new(),
        source: (String::new(), 0),
        applies: Vec::new(),
        applies_line: 0,
        evidence: Vec::new(),
        critical: false,
        was: Vec::new(),
        replaced_by: None,
        note: Vec::new(),
        body: raw.body,
        fields: raw.fields,
    };

    if let Some((value, number)) = values.get("status").and_then(|v| v.first()) {
        if !STATEMENT_STATUSES.contains(&value.as_str()) {
            problems.push(
                Problem::new(
                    &stmt.file,
                    *number,
                    format!("status \"{value}\" of {label} is not accepted, proposed, or retired"),
                    "write 'accepted', 'proposed', or 'retired'",
                )
                .malformed(),
            );
        }
        stmt.status.clone_from(value);
    }
    if let Some((value, number)) = values.get("source").and_then(|v| v.first()) {
        validate_source(value, *number, &stmt.file, &label, &mut problems);
        stmt.source = (value.clone(), *number);
    }
    if let Some((value, number)) = values.get("applies").and_then(|v| v.first()) {
        stmt.applies =
            parse_comma_list(value, *number, &stmt.file, &label, "applies", &mut problems);
        stmt.applies_line = *number;
        for item in &stmt.applies {
            if !COMPONENT_RE.is_match(item) {
                problems.push(
                    Problem::new(
                        &stmt.file,
                        *number,
                        format!("component \"{item}\" in {label} is not a component name"),
                        "use component names from components.json",
                    )
                    .malformed(),
                );
            }
        }
    }
    if let Some((value, number)) = values.get("evidence").and_then(|v| v.first()) {
        let items = parse_comma_list(
            value,
            *number,
            &stmt.file,
            &label,
            "evidence",
            &mut problems,
        );
        if items.iter().any(|x| x == "none") && items.len() > 1 {
            problems.push(
                Problem::new(
                    &stmt.file,
                    *number,
                    format!("'none' is combined with other evidence kinds in {label}"),
                    "write either 'none' alone or a list of kinds",
                )
                .malformed(),
            );
        }
        for item in &items {
            if item != "none" && !EVIDENCE_KINDS.contains(&item.as_str()) {
                problems.push(
                    Problem::new(
                        &stmt.file,
                        *number,
                        format!("unknown evidence kind \"{item}\" in {label}"),
                        format!("use {}, or the single word none", EVIDENCE_KINDS.join(", ")),
                    )
                    .malformed(),
                );
            }
        }
        stmt.evidence = items;
    }
    if let Some((value, number)) = values.get("critical").and_then(|v| v.first()) {
        if value != "yes" {
            problems.push(
                Problem::new(
                    &stmt.file,
                    *number,
                    format!("critical \"{value}\" of {label} must be 'yes'"),
                    "write '- critical: yes' or remove the field",
                )
                .malformed(),
            );
        }
        stmt.critical = true;
    }
    let mut seen_was = BTreeSet::new();
    for (value, number) in values.get("was").into_iter().flatten() {
        if !ID_RE.is_match(value) {
            problems.push(
                Problem::new(
                    &stmt.file,
                    *number,
                    format!("former id \"{value}\" of {label} is not a valid id"),
                    "write the former id without a version suffix",
                )
                .malformed(),
            );
        } else if seen_was.contains(value) {
            problems.push(
                Problem::new(
                    &stmt.file,
                    *number,
                    format!("former id \"{value}\" is listed twice in {label}"),
                    format!("keep one 'was: {value}' field"),
                )
                .malformed(),
            );
        }
        seen_was.insert(value.clone());
        stmt.was.push((value.clone(), *number));
    }
    if let Some((value, number)) = values.get("replaced-by").and_then(|v| v.first()) {
        if !ID_RE.is_match(value) {
            problems.push(
                Problem::new(
                    &stmt.file,
                    *number,
                    format!("replaced-by \"{value}\" of {label} is not a valid id"),
                    "write the id that took over, without a version suffix",
                )
                .malformed(),
            );
        }
        stmt.replaced_by = Some((value.clone(), *number));
    }
    if let Some(notes) = values.get("note") {
        stmt.note = notes.iter().map(|(v, _)| v.clone()).collect();
    }
    (stmt, problems)
}

pub fn parse_terms(path: &str, text: &str) -> (Vec<Term>, Vec<Problem>) {
    let (entries, mut problems) = split_entries(path, text, "term");
    let mut terms = Vec::with_capacity(entries.len());
    for raw in entries {
        let (term, more) = term_from_raw(raw);
        terms.push(term);
        problems.extend(more);
    }
    (terms, problems)
}

pub fn parse_statements(path: &str, text: &str) -> (Vec<Statement>, Vec<Problem>) {
    let (entries, mut problems) = split_entries(path, text, "spec");
    let mut statements = Vec::with_capacity(entries.len());
    for raw in entries {
        let (stmt, more) = statement_from_raw(raw);
        statements.push(stmt);
        problems.extend(more);
    }
    (statements, problems)
}

fn parse_heading(line: &str) -> Option<(usize, &str)> {
    let hashes = line.bytes().take_while(|&b| b == b'#').count();
    if !(1..=6).contains(&hashes) {
        return None;
    }
    let rest = &line[hashes..];
    if !rest.starts_with([' ', '\t']) {
        return None;
    }
    let title = rest
        .trim_start_matches([' ', '\t'])
        .trim_end_matches([' ', '\t', '#']);
    Some((hashes, title))
}

pub fn parse_decision(path: &str, name: &str, text: &str) -> (Option<Decision>, Vec<Problem>) {
    let Some(caps) = DECISION_FILE_RE.captures(name) else {
        return (
            None,
            vec![
                Problem::new(
                    path,
                    1,
                    format!("decision file name \"{name}\" is not NNNN-slug.md"),
                    "rename it to a four-digit number and a lowercase hyphenated slug, such as 0004-fuel-limits.md",
                )
                .malformed(),
            ],
        );
    };
    let mut problems = Vec::new();
    let mut decision = Decision {
        number: caps[1].to_owned(),
        file: path.to_owned(),
        title: String::new(),
        status: String::new(),
        status_line: 0,
        superseded_by: String::new(),
    };
    let mut headings: Vec<(usize, String, usize)> = Vec::new();
    let mut fence = false;
    let lines: Vec<&str> = text
        .strip_prefix('\u{feff}')
        .unwrap_or(text)
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l))
        .collect();
    for (idx, line) in lines.iter().enumerate() {
        let number = idx + 1;
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            fence = !fence;
            continue;
        }
        if fence {
            continue;
        }
        if let Some((level, title)) = parse_heading(line)
            && level <= 2
        {
            headings.push((level, title.to_owned(), number));
        }
    }
    if headings.first().is_none_or(|h| h.0 != 1) {
        problems.push(Problem::new(
            path,
            1,
            "decision record does not start with a '# NNNN. Title' heading",
            format!("make the first heading '# {}. Title'", decision.number),
        ));
    } else {
        let (_, title, line_no) = &headings[0];
        let expected_prefix = format!("{}. ", decision.number);
        match title
            .strip_prefix(&expected_prefix)
            .filter(|rest| rest.starts_with(|c: char| !c.is_whitespace()))
        {
            Some(rest) => decision.title = rest.to_owned(),
            None => problems.push(Problem::new(
                path,
                *line_no,
                format!(
                    "title \"{title}\" does not read '{}. Title'",
                    decision.number
                ),
                "start the title with the file's number, a period, and a space",
            )),
        }
    }
    for (_, title, line_no) in headings.iter().skip(1).filter(|h| h.0 == 1) {
        problems.push(Problem::new(
            path,
            *line_no,
            format!("second level-1 heading \"{title}\" in a decision record"),
            "keep one '#' title; use '##' for the sections",
        ));
    }
    let sections: Vec<(&str, usize)> = headings
        .iter()
        .filter(|h| h.0 == 2)
        .map(|(_, t, n)| (t.as_str(), *n))
        .collect();
    let names: Vec<&str> = sections.iter().map(|(s, _)| *s).collect();
    if names != DECISION_SECTIONS {
        let mut where_line = sections.first().map_or(1, |&(_, l)| l);
        for (&(got, line_no), &want) in sections.iter().zip(DECISION_SECTIONS.iter()) {
            if got != want {
                where_line = line_no;
                break;
            }
        }
        let got_desc = if names.is_empty() {
            "missing".to_owned()
        } else {
            names.join(", ")
        };
        let want_desc = DECISION_SECTIONS.join(", ");
        problems.push(Problem::new(
            path,
            where_line,
            format!("sections are {got_desc}; a decision record needs {want_desc} in that order"),
            format!("use exactly these '##' headings, in this order: {want_desc}"),
        ));
    }
    if let Some(&(_, start)) = sections.iter().find(|&&(s, _)| s == "Status") {
        let mut value = "";
        let mut value_line = start;
        for (idx, raw_line) in lines.iter().enumerate().skip(start) {
            let trimmed = raw_line.trim();
            if trimmed.starts_with('#') {
                break;
            }
            if !trimmed.is_empty() {
                value = trimmed;
                value_line = idx + 1;
                break;
            }
        }
        if let Some(scaps) = DECISION_STATUS_RE.captures(value) {
            decision.status = value.to_owned();
            decision.status_line = value_line;
            decision.superseded_by = scaps
                .get(2)
                .map_or_else(String::new, |m| m.as_str().to_owned());
        } else {
            problems.push(Problem::new(
                path,
                value_line,
                format!("status \"{value}\" is not proposed, accepted, or superseded by NNNN"),
                "write one of: proposed, accepted, superseded by NNNN",
            ));
        }
    }
    (Some(decision), problems)
}

pub fn parse_components(
    path: &str,
    text: &str,
) -> (IndexMap<String, ComponentDef>, Vec<String>, Vec<Problem>) {
    let data: Value = match serde_json::from_str(text) {
        Ok(v) => v,
        Err(err) => {
            let msg = err.to_string();
            if msg.contains("recursion limit exceeded") {
                return (
                    IndexMap::new(),
                    Vec::new(),
                    vec![
                        Problem::new(
                            path,
                            1,
                            "nests too deeply to read",
                            "fix the JSON structure",
                        )
                        .malformed(),
                    ],
                );
            }
            return (
                IndexMap::new(),
                Vec::new(),
                vec![
                    Problem::new(
                        path,
                        err.line().max(1),
                        format!("not valid JSON: {err}"),
                        "fix the JSON syntax",
                    )
                    .malformed(),
                ],
            );
        }
    };
    let Some(obj) = data.as_object() else {
        return (
            IndexMap::new(),
            Vec::new(),
            vec![
                Problem::new(
                    path,
                    1,
                    "top level is not an object",
                    "write {\"components\": {...}, \"areas\": [...]}",
                )
                .malformed(),
            ],
        );
    };
    let mut problems = Vec::new();
    for key in obj.keys() {
        if key != "components" && key != "areas" {
            problems.push(
                Problem::new(
                    path,
                    json_line(text, key),
                    format!("unknown key \"{key}\""),
                    "use only 'components' and 'areas'",
                )
                .malformed(),
            );
        }
    }
    let mut components = IndexMap::new();
    match obj.get("components").and_then(Value::as_object) {
        Some(raw) if !raw.is_empty() => {
            for (name, val) in raw {
                let line = json_line(text, name);
                if !COMPONENT_RE.is_match(name) {
                    problems.push(
                        Problem::new(
                            path,
                            line,
                            format!(
                                "component name \"{name}\" is not lowercase letters, digits, and hyphens"
                            ),
                            "rename the component",
                        )
                        .malformed(),
                    );
                }
                let Some(comp_obj) = val.as_object() else {
                    problems.push(
                        Problem::new(
                            path,
                            line,
                            format!("component \"{name}\" is not an object"),
                            "write {\"repositories\": [...], \"is\": \"...\"}",
                        )
                        .malformed(),
                    );
                    continue;
                };
                for key in comp_obj.keys() {
                    if key != "repositories" && key != "is" {
                        problems.push(
                            Problem::new(
                                path,
                                line,
                                format!("unknown key \"{key}\" in component \"{name}\""),
                                "use only 'repositories' and 'is'",
                            )
                            .malformed(),
                        );
                    }
                }
                let repos: Vec<String> = match comp_obj
                    .get("repositories")
                    .and_then(Value::as_array)
                {
                    Some(arr)
                        if !arr.is_empty()
                            && arr
                                .iter()
                                .all(|r| r.as_str().is_some_and(|s| REPOSITORY_RE.is_match(s))) =>
                    {
                        arr.iter().map(|r| r.as_str().unwrap().to_owned()).collect()
                    }
                    _ => {
                        problems.push(
                            Problem::new(
                                path,
                                line,
                                format!(
                                    "component \"{name}\" needs 'repositories': a non-empty list of org/name"
                                ),
                                "write \"repositories\": [\"org/name\"]",
                            )
                            .malformed(),
                        );
                        Vec::new()
                    }
                };
                let what = match comp_obj.get("is").and_then(Value::as_str) {
                    Some(s) if !s.trim().is_empty() => s.to_owned(),
                    _ => {
                        problems.push(
                            Problem::new(
                                path,
                                line,
                                format!("component \"{name}\" needs 'is': a short description"),
                                "write \"is\": \"what the component is\"",
                            )
                            .malformed(),
                        );
                        String::new()
                    }
                };
                components.insert(
                    name.clone(),
                    ComponentDef {
                        is: what,
                        repositories: repos,
                    },
                );
            }
        }
        _ => {
            problems.push(
                Problem::new(
                    path,
                    json_line(text, "components"),
                    "'components' is missing or not a non-empty object",
                    "write \"components\": {\"name\": {\"repositories\": [...], \"is\": \"...\"}}",
                )
                .malformed(),
            );
        }
    }

    let mut areas = Vec::new();
    if let Some(raw_areas) = obj.get("areas") {
        if let Some(arr) = raw_areas.as_array()
            && arr.iter().all(Value::is_string)
        {
            let mut seen = BTreeSet::new();
            for item in arr {
                let area = item.as_str().unwrap();
                if !SEGMENT_RE.is_match(area) {
                    problems.push(
                        Problem::new(
                            path,
                            json_line(text, area),
                            format!("area \"{area}\" is not an id segment"),
                            "use lowercase letters, digits, and single hyphens",
                        )
                        .malformed(),
                    );
                }
                if !seen.insert(area.to_owned()) {
                    problems.push(
                        Problem::new(
                            path,
                            json_line(text, area),
                            format!("area \"{area}\" is listed twice"),
                            "list each area once",
                        )
                        .malformed(),
                    );
                }
                areas.push(area.to_owned());
            }
        } else {
            problems.push(
                Problem::new(
                    path,
                    json_line(text, "areas"),
                    "'areas' is not a list of strings",
                    "write \"areas\": [\"naming\", ...]",
                )
                .malformed(),
            );
        }
    }
    (components, areas, problems)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(192))]

        #[test]
        fn marker_ids_round_trip_and_reject_bad_versions(
            segs in prop::collection::vec("[a-z0-9]{1,8}(-[a-z0-9]{1,8})?", 2..=4),
            version in 1u64..500,
        ) {
            let id = segs.join(".");
            let rendered = if version == 1 {
                id.clone()
            } else {
                format!("{id}+{version}")
            };
            let (got_id, got_ver) = parse_marker_id(&rendered).unwrap();
            prop_assert_eq!(got_id, id.as_str());
            prop_assert_eq!(got_ver, version);
            let bad_one = format!("{id}+1");
            let bad_zero = format!("{id}+0");
            let bad_padded = format!("{id}+02");
            prop_assert!(parse_marker_id(&bad_one).is_err());
            prop_assert!(parse_marker_id(&bad_zero).is_err());
            prop_assert!(parse_marker_id(&bad_padded).is_err());
        }

        #[test]
        fn split_entries_never_panics_on_arbitrary_markdown(text in ".*") {
            let _ = parse_terms("glossary.md", &text);
            let _ = parse_statements("behaviour/test.md", &text);
        }
    }
}
