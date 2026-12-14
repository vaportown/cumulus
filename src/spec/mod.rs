//! Deterministic lexicon/rename ratchet and versioned requirement-to-evidence linker.

pub mod check;
pub mod index;
pub mod parse;
pub mod pattern;
pub mod platforms;
pub mod rollup;
pub mod scan;
pub mod words;

use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

/// Format version of `index.json` read and written by `cumulus spec`.
pub const INDEX_FORMAT: u64 = 1;

/// Repository flavor discovered at or above the working directory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RepoKind {
    Spec,
    Product,
}

impl RepoKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Spec => "spec",
            Self::Product => "product",
        }
    }
}

/// One diagnostic with its file, 1-based line (or 0 for a path match), message, and fix.
///
/// `malformed` marks an unreadable or schema-violating input file (exit 2).
/// Non-malformed problems mark failed rules or gates (exit 1).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Problem {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub detail: String,
    pub file: String,
    pub fix: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub gate: String,
    pub line: usize,
    pub malformed: bool,
    pub message: String,
}

impl Problem {
    pub fn new(
        file: impl Into<String>,
        line: usize,
        message: impl Into<String>,
        fix: impl Into<String>,
    ) -> Self {
        Self {
            detail: String::new(),
            file: file.into(),
            fix: fix.into(),
            gate: String::new(),
            line,
            malformed: false,
            message: message.into(),
        }
    }

    #[must_use]
    pub fn malformed(mut self) -> Self {
        self.malformed = true;
        self
    }

    #[must_use]
    pub fn with_gate(mut self, gate: impl Into<String>) -> Self {
        self.gate = gate.into();
        self
    }

    #[must_use]
    pub fn with_detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = detail.into();
        self
    }

    pub fn sort_key(&self) -> (&str, usize, &str, &str) {
        (&self.file, self.line, &self.gate, &self.message)
    }

    pub fn text(&self) -> String {
        let mut out = format!("{}:{}  {}", self.file, self.line, self.message);
        if !self.detail.is_empty() {
            out.push_str("\n  ");
            out.push_str(&self.detail);
        }
        out.push_str("\n  fix: ");
        out.push_str(&self.fix);
        out
    }
}

/// Fatal input or usage error that stops a `cumulus spec` command with exit 2.
#[derive(Clone, Debug)]
pub struct Fatal {
    pub problems: Vec<Problem>,
}

impl Fatal {
    pub fn one(problem: Problem) -> Self {
        Self {
            problems: vec![problem.malformed()],
        }
    }

    pub fn many(problems: Vec<Problem>) -> Self {
        Self {
            problems: problems.into_iter().map(Problem::malformed).collect(),
        }
    }

    pub fn usage(message: impl Into<String>, fix: impl Into<String>) -> Self {
        Self::one(Problem::new("<command line>", 1, message, fix))
    }
}

impl std::fmt::Display for Fatal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for (i, p) in self.problems.iter().enumerate() {
            if i > 0 {
                f.write_str("; ")?;
            }
            f.write_str(&p.message)?;
        }
        Ok(())
    }
}

impl std::error::Error for Fatal {}

pub type SpecResult<T> = std::result::Result<T, Fatal>;

/// Exit status for a problem set: 0 pass, 2 if any problem is malformed, else 1.
pub fn exit_code(problems: &[Problem]) -> u8 {
    if problems.is_empty() {
        0
    } else if problems.iter().any(|p| p.malformed) {
        2
    } else {
        1
    }
}

// Parse each key before building a map. A second occurrence, even with
// escaped characters, must never be able to overwrite an evidence rule.
fn parse_json(text: &str, path: &str, fix: &str) -> SpecResult<Value> {
    crate::json::registry(text).map_err(|error| {
        let line = error
            .downcast_ref::<serde_json::Error>()
            .map_or(1, |e| e.line().max(1));
        let detail = error.to_string();
        let message = if detail.contains("recursion limit exceeded")
            || detail.contains("JSON nesting exceeds")
        {
            "nests too deeply to read".to_owned()
        } else {
            format!("not valid JSON: {detail}")
        };
        Fatal::one(Problem::new(path, line, message, fix))
    })
}

/// 1-based line of the first `"needle"` occurrence in JSON text, or 1.
pub fn json_line(text: &str, needle: &str) -> usize {
    let quoted = format!("\"{needle}\"");
    for (idx, line) in text.split('\n').enumerate() {
        if line.contains(&quoted) {
            return idx + 1;
        }
    }
    1
}

/// Find the nearest spec repository (`glossary.md` + `components.json`) or product
/// repository (`.spec/`) at or above `start`.
pub fn find_root(start: &Path) -> Option<(PathBuf, RepoKind)> {
    let mut current = std::fs::canonicalize(start).unwrap_or_else(|_| start.to_path_buf());
    loop {
        if index::is_spec_repository(&current) {
            return Some((current, RepoKind::Spec));
        }
        if check::is_product_repository(&current) {
            return Some((current, RepoKind::Product));
        }
        if !current.pop() {
            return None;
        }
    }
}

/// Recursively sort JSON object keys in codepoint/UTF-8 order.
pub fn sort_json_value(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut entries: Vec<(&String, &Value)> = map.iter().collect();
            entries.sort_by_key(|(a, _)| *a);
            let mut sorted = serde_json::Map::with_capacity(entries.len());
            for (k, v) in entries {
                sorted.insert(k.clone(), sort_json_value(v));
            }
            Value::Object(sorted)
        }
        Value::Array(items) => Value::Array(items.iter().map(sort_json_value).collect()),
        other => other.clone(),
    }
}

/// Render a JSON value with 2-space indentation, sorted object keys, raw UTF-8, and trailing LF.
pub fn render_sorted_json(value: &Value) -> String {
    let sorted = sort_json_value(value);
    let mut out = serde_json::to_string_pretty(&sorted).expect("serialize JSON");
    out.push('\n');
    out
}

/// Lowercase hexadecimal SHA-256 digest of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

/// First 12 Unicode scalar values of `s` (safe for arbitrary UTF-8 strings).
pub fn prefix12(s: &str) -> String {
    s.chars().take(12).collect()
}
