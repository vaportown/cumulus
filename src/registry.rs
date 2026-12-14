use crate::{
    Assessment, json,
    policy::{valid_id, valid_pointer},
    storage::validate_path,
};
use anyhow::{Context, Result, ensure};
use indexmap::IndexMap;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use time::{Date, macros::format_description};

// In v1 optional means omitted. An explicit null must never turn a selector
// into a whole-file watch or remove a review deadline.
pub(crate) fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    de: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(de).map(Some)
}

#[derive(Deserialize, Debug)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct Claim {
    pub statement: String,
    pub review: String,
    #[serde(default)]
    pub sources: Vec<Source>,
    #[serde(default)]
    pub depends_on: Vec<String>,
    #[serde(default)]
    pub targets: Vec<Target>,
    #[serde(default)]
    pub terms: Vec<String>,
    #[serde(default)]
    pub mentions: Vec<String>,
    #[serde(default, deserialize_with = "present")]
    pub max_age_days: Option<u64>,
    #[serde(default, deserialize_with = "present")]
    scope: Option<String>,
    #[serde(skip)]
    pub raw: Value,
}

#[derive(Deserialize, Debug)]
#[serde(deny_unknown_fields)]
struct SourceFields {
    path: String,
    #[serde(default, deserialize_with = "present")]
    repository: Option<String>,
    #[serde(default, deserialize_with = "present")]
    url: Option<String>,
    #[serde(default, deserialize_with = "present")]
    contains: Option<String>,
    #[serde(default, deserialize_with = "present")]
    line: Option<String>,
    #[serde(default, deserialize_with = "present")]
    range: Option<LineRange>,
    #[serde(default, deserialize_with = "present")]
    pointer: Option<String>,
    #[serde(default, deserialize_with = "present")]
    each: Option<String>,
    #[serde(default, deserialize_with = "present")]
    equals: Option<Value>,
}

#[derive(Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub(crate) struct LineRange {
    pub start: String,
    pub end: String,
}

fn trimmed_line(s: &str) -> bool {
    !s.is_empty() && crate::trim(s) == s && !s.contains(['\n', '\r'])
}

#[derive(Debug)]
pub(crate) enum Selector {
    File,
    Contains(String),
    Line(String),
    Range(LineRange),
    Pointer {
        path: String,
        each: Option<String>,
        expected: Option<String>,
    },
}

#[derive(Deserialize, Debug)]
#[serde(try_from = "Value")]
pub(crate) struct Source {
    pub path: String,
    pub repository: Option<String>,
    pub url: Option<String>,
    pub selector: Selector,
    pub key: String,
}

impl Source {
    pub fn kind(&self) -> &'static str {
        match self.selector {
            Selector::File => "file",
            Selector::Line(_) => "line",
            Selector::Contains(_) => "contains",
            Selector::Range(_) => "range",
            Selector::Pointer { .. } => "pointer",
        }
    }

    pub fn location(&self) -> String {
        match &self.selector {
            Selector::Pointer {
                path,
                each: Some(each),
                ..
            } => format!("{}#{} (each {:?})", self.path, path.escape_debug(), each),
            Selector::Pointer {
                path,
                each: None,
                expected: Some(_),
            } => format!("{}#{}", self.path, path.escape_debug()),
            _ => self.path.clone(),
        }
    }
}

impl TryFrom<Value> for Source {
    type Error = anyhow::Error;
    fn try_from(raw: Value) -> Result<Self> {
        ensure!(raw.is_object(), "expected a source object");
        ensure!(
            raw.get("range").is_none_or(Value::is_object),
            "expected a range object"
        );
        let key = json::digest(&raw);
        let fields: SourceFields = serde_json::from_value(raw)?;
        validate_path(&fields.path)?;
        ensure!(
            fields
                .repository
                .as_ref()
                .is_none_or(|r| valid_id(r.as_bytes())),
            "invalid repository"
        );
        ensure!(
            fields
                .url
                .as_ref()
                .is_none_or(|s| !crate::trim(s).is_empty()),
            "empty source URL"
        );
        ensure!(
            fields.equals.is_none() || fields.pointer.is_some(),
            "equals requires a JSON pointer"
        );
        if let Some(each) = &fields.each {
            ensure!(fields.pointer.is_some(), "each requires a JSON pointer");
            ensure!(valid_pointer(each.as_bytes()), "invalid item pointer");
            ensure!(
                fields.equals.as_ref().is_none_or(Value::is_array),
                "each expects an array for equals"
            );
        }
        let selector = match (fields.contains, fields.pointer, fields.line, fields.range) {
            (None, None, None, None) => Selector::File,
            (None, None, None, Some(range)) => {
                ensure!(
                    trimmed_line(&range.start)
                        && trimmed_line(&range.end)
                        && range.start != range.end,
                    "range expects two different trimmed lines"
                );
                Selector::Range(range)
            }
            (None, None, Some(line), None) => {
                ensure!(trimmed_line(&line), "line expects one trimmed line");
                Selector::Line(line)
            }
            (Some(s), None, None, None) => {
                ensure!(
                    !crate::trim(&s).is_empty(),
                    "contains expects nonempty text"
                );
                Selector::Contains(s)
            }
            (None, Some(p), None, None) => {
                ensure!(valid_pointer(p.as_bytes()), "invalid JSON pointer");
                Selector::Pointer {
                    path: p,
                    each: fields.each,
                    expected: fields.equals.as_ref().map(json::digest),
                }
            }
            _ => anyhow::bail!("choose one source selector"),
        };
        Ok(Self {
            path: fields.path,
            repository: fields.repository,
            url: fields.url,
            selector,
            key,
        })
    }
}

/// Explicit bounds for quoted text. Omission keeps the document default.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase", try_from = "String")]
pub enum QuoteContext {
    /// The full physical line of a self-contained list item or table row.
    Line,
}

impl TryFrom<String> for QuoteContext {
    type Error = &'static str;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        match value.as_str() {
            "line" => Ok(Self::Line),
            _ => Err("target context must be 'line' or omitted"),
        }
    }
}

#[derive(Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub(crate) struct Target {
    pub path: String,
    pub quote: String,
    #[serde(default, deserialize_with = "present")]
    pub context: Option<QuoteContext>,
    #[serde(default, deserialize_with = "present")]
    pub scene: Option<String>,
    #[serde(default, deserialize_with = "present")]
    pub pointer: Option<String>,
}

#[derive(Deserialize, Serialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct Review {
    pub assessment: Assessment,
    pub date: String,
    pub evidence: String,
    pub fingerprint: String,
}

pub(crate) type Reviews = BTreeMap<String, Review>;

pub(crate) fn validate_evidence(text: &str) -> Result<()> {
    // A field made solely of whitespace or invisible formatting is empty.
    static VISIBLE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"[[\pL\pN\pP\pS]--[\p{Default_Ignorable_Code_Point}\x{2800}]]")
            .expect("visible evidence pattern")
    });
    ensure!(
        VISIBLE.is_match(text)
            && !text
                .chars()
                .any(|c| c.is_control() && !matches!(c, '\t' | '\n' | '\r')),
        "supply evidence with visible text and no control characters"
    );
    Ok(())
}

impl Review {
    pub(crate) fn age(&self, today: Date) -> Result<u64> {
        let date = Date::parse(&self.date, format_description!("[year]-[month]-[day]"))
            .context("expected YYYY-MM-DD")?;
        ensure!(
            (1..=9999).contains(&date.year()) && date.to_string() == self.date,
            "expected YYYY-MM-DD"
        );
        ensure!(
            self.fingerprint.len() == 64
                && self
                    .fingerprint
                    .bytes()
                    .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c)),
            "expected a SHA-256 fingerprint"
        );
        validate_evidence(&self.evidence)?;
        (today - date)
            .whole_days()
            .try_into()
            .context("review date is in the future")
    }
}

pub(crate) fn reviews(text: &str) -> Result<Reviews> {
    let raw = json::registry(text)?;
    ensure!(
        raw.as_object().is_some_and(|map| map
            .values()
            .all(|item| item.is_object() && item["assessment"].is_string())),
        "expected reviews keyed by claim ID"
    );
    Ok(serde_json::from_value(raw)?)
}

#[derive(Debug)]
pub(crate) struct Registry {
    pub documents: Vec<String>,
    pub claims: IndexMap<String, Claim>,
    pub order: Vec<String>,
    pub parents: HashSet<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Root {
    version: u32,
    documents: Vec<String>,
    claims: IndexMap<String, Value>,
}

impl Registry {
    pub fn parse(text: &str) -> Result<Self> {
        let raw = json::registry(text)?;
        ensure!(
            raw.is_object() && raw["claims"].is_object(),
            "expected named claims"
        );
        let Root {
            version,
            documents,
            claims: raw_claims,
        } = serde_json::from_value(raw)?;
        ensure!(version == 1, "expected version 1");
        ensure!(!raw_claims.is_empty(), "expected named claims");
        let mut seen = HashSet::new();
        for path in &documents {
            validate_path(path)?;
            ensure!(seen.insert(path), "duplicate document {path}");
        }
        let mut claims = IndexMap::new();
        let mut graph = IndexMap::new();
        for (id, raw) in raw_claims {
            ensure!(valid_id(id.as_bytes()), "invalid claim ID {id:?}");
            ensure!(raw.is_object(), "{id}: expected a claim object");
            if let Some(targets) = raw.get("targets") {
                ensure!(
                    targets
                        .as_array()
                        .is_some_and(|ts| ts.iter().all(Value::is_object)),
                    "{id}: expected target objects"
                );
            }
            let mut c: Claim = serde_json::from_value(raw.clone()).with_context(|| id.clone())?;
            c.raw = raw;
            ensure!(c.max_age_days != Some(0), "{id}: invalid review interval");
            ensure!(
                !c.sources.is_empty() || !c.depends_on.is_empty() || c.max_age_days.is_some(),
                "{id}: add a source or review interval"
            );
            ensure!(
                [&c.statement, &c.review]
                    .into_iter()
                    .chain(&c.scope)
                    .chain(&c.terms)
                    .chain(&c.mentions)
                    .all(|s| !crate::trim(s).is_empty()),
                "{id}: missing text"
            );
            for target in &c.targets {
                validate_path(&target.path)?;
                if let Some(QuoteContext::Line) = target.context {
                    ensure!(
                        target.pointer.is_none(),
                        "{id}: a JSON pointer selects the entire string, omit context"
                    );
                    ensure!(
                        !target.quote.contains(crate::LINE_ENDS),
                        "{id}: line context requires a quote on a single line"
                    );
                }
                ensure!(
                    target
                        .pointer
                        .as_ref()
                        .is_none_or(|s| valid_pointer(s.as_bytes())),
                    "{id}: invalid target JSON pointer"
                );
                ensure!(
                    !crate::trim(&target.quote).is_empty()
                        && target
                            .scene
                            .as_ref()
                            .is_none_or(|s| !crate::trim(s).is_empty()),
                    "{id}: target needs a unique quote and nonempty scene label"
                );
            }
            if !c.depends_on.is_empty() {
                let keys: HashSet<_> = c.sources.iter().map(|s| s.key.as_str()).collect();
                ensure!(
                    c.depends_on
                        .iter()
                        .all(|parent| !keys.contains(parent.as_str())),
                    "{id}: dependency collides with a source digest"
                );
            }
            graph.insert(id.clone(), c.depends_on.clone());
            claims.insert(id, c);
        }
        let (order, parents) = sort(&graph)?;
        Ok(Self {
            documents,
            claims,
            order,
            parents,
        })
    }
}

// Kahn's algorithm. Register nodes in first-encounter order, including forward
// references, to keep v1 output stable. Never recurse on a dependency chain.
pub(crate) fn sort(
    graph: &IndexMap<String, Vec<String>>,
) -> Result<(Vec<String>, HashSet<String>)> {
    let mut incoming = IndexMap::new();
    let mut children: IndexMap<&str, Vec<&str>> = IndexMap::new();
    for (id, deps) in graph {
        incoming.insert(id.as_str(), deps.len());
        for parent in deps {
            ensure!(
                graph.contains_key(parent),
                "{id}: unknown dependency {parent}"
            );
            incoming.entry(parent.as_str()).or_insert(0);
            children.entry(parent).or_default().push(id);
        }
    }
    let mut order: Vec<String> = incoming
        .iter()
        .filter(|&(_, n)| *n == 0)
        .map(|(k, _)| k.to_string())
        .collect();
    let mut i = 0;
    while i < order.len() {
        if let Some(dependents) = children.get(order[i].as_str()) {
            for child in dependents {
                let n = &mut incoming[*child];
                *n -= 1;
                if *n == 0 {
                    order.push(child.to_string());
                }
            }
        }
        i += 1;
    }
    if order.len() != graph.len() {
        let node = incoming.iter().find(|&(_, n)| *n > 0).unwrap().0;
        anyhow::bail!("dependency cycle blocks {node}");
    }
    Ok((order, children.keys().map(|k| k.to_string()).collect()))
}
