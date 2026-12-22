use crate::{
    json::{self, Canonical},
    literal::Literals,
    policy::{passage_span, valid_id},
    registry::{QuoteContext, Registry, Target},
    storage::{Budget, Root},
};
use anyhow::{Context, Result, ensure};
use regex::Regex;
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    ops::Range,
    sync::LazyLock,
};

#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Anchor {
    Claim,
    Watch,
    Quote {
        scene: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        pointer: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        context: Option<QuoteContext>,
    },
}

// This diagnostic contains only information from the registry. A probe may
// show it even when the proposed document contains private replacement text.
#[derive(Debug)]
pub(crate) struct QuoteProblem(String);

impl std::fmt::Display for QuoteProblem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for QuoteProblem {}

impl Anchor {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Claim => "claim",
            Self::Watch => "watch",
            Self::Quote { .. } => "quote",
        }
    }
}

#[derive(Serialize, Debug, Clone)]
pub struct Occurrence {
    pub path: String,
    pub line: usize,
    #[serde(flatten)]
    pub anchor: Anchor,
    pub text: String,
}

pub(crate) struct Document {
    text: String,
    starts: Vec<usize>,
    breaks: Vec<usize>,
    paragraphs: bool,
    markers: bool,
    strings: HashMap<String, (usize, String)>,
}

/// How often a document, or one region of it, contains a quote.
enum Found {
    Missing,
    Line(usize),
    Repeated,
}

fn quote_problem(id: &str, target: &Target) -> anyhow::Error {
    QuoteProblem(format!("{}: {id} quote missing or ambiguous", target.path)).into()
}

pub(crate) type Documents = BTreeMap<String, Document>;
pub(crate) type Targets = HashMap<String, Vec<Occurrence>>;

static START: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[\s\x1c-\x1f]*(<!--|//|#|\{/\*|/\*)[\s\x1c-\x1f]*(claim|watch)\[").unwrap()
});
static FENCE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^ {0,3}(`{3,}|~{3,})").unwrap());

fn add(
    out: &mut Vec<Occurrence>,
    budget: &mut Budget,
    path: &str,
    line: usize,
    anchor: Anchor,
    text: &str,
) -> Result<()> {
    budget.charge(path.len() + text.len() + 160, "occurrences")?;
    out.push(Occurrence {
        path: path.to_owned(),
        line,
        anchor,
        text: text.to_owned(),
    });
    Ok(())
}

impl Document {
    fn parse(path: &str, input: &str, targets: &mut Targets, budget: &mut Budget) -> Result<Self> {
        let name = path.to_ascii_lowercase();
        let markdown = [".md", ".mdx", ".markdown"]
            .iter()
            .any(|ext| name.ends_with(ext));
        let mut doc = Self {
            text: String::with_capacity(input.len()),
            starts: vec![],
            strings: HashMap::new(),
            breaks: vec![],
            markers: false,
            paragraphs: markdown || name.ends_with(".txt"),
        };
        let mut pending: Option<(Anchor, Vec<&str>)> = None;
        let mut fence: Option<&str> = None;
        // CRLF and CR were normalized by the reader. Match v1 splitlines for
        // text exported from other platforms and Unicode paragraph separators.
        for (i, line) in input.split_terminator(crate::LINE_ENDS).enumerate() {
            budget.charge(24, "document lines")?;
            if i > 0 {
                doc.text.push('\n');
            }
            doc.starts.push(doc.text.len());
            doc.text.push_str(line);
            let n = i + 1;
            let trimmed = crate::trim(line);
            let marker = START.captures(line);
            // A fence edit can make a previously inert marker active.
            doc.markers |= marker.is_some();
            if trimmed.is_empty() || marker.is_some() {
                doc.breaks.push(i);
            }
            if markdown {
                if let Some(open) = fence {
                    if trimmed.len() >= open.len()
                        && trimmed.bytes().all(|c| c == open.as_bytes()[0])
                    {
                        fence = None;
                    }
                    continue;
                }
                fence = FENCE.captures(line).map(|c| c.get(1).unwrap().as_str());
            }
            if let Some(c) = marker {
                let close = match &c[1] {
                    "<!--" => "-->",
                    "/*" => "*/",
                    "{/*" => "*/}",
                    _ => "",
                };
                let (ids, tail) = line[c.get(0).unwrap().end()..]
                    .split_once(']')
                    .with_context(|| format!("{path}:{n}: invalid marker"))?;
                let keys: Vec<_> = ids.split(',').map(crate::trim).collect();
                ensure!(
                    pending.is_none()
                        && crate::trim(tail) == close
                        && keys.iter().all(|s| valid_id(s.as_bytes())),
                    "{path}:{n}: invalid marker"
                );
                pending = Some((
                    if &c[2] == "claim" {
                        Anchor::Claim
                    } else {
                        Anchor::Watch
                    },
                    keys,
                ));
            } else if !trimmed.is_empty()
                && let Some((kind, ids)) = pending.take()
            {
                for id in ids {
                    let out = targets
                        .get_mut(id)
                        .with_context(|| format!("{path}:{n}: unknown claim {id}"))?;
                    add(out, budget, path, n, kind.clone(), trimmed)?;
                }
            }
        }
        ensure!(pending.is_none(), "{path}: marker has no target");
        Ok(doc)
    }

    pub(crate) fn uses_paragraphs(&self) -> bool {
        self.paragraphs
    }

    pub fn lines(&self) -> impl Iterator<Item = &str> {
        self.text.split('\n').take(self.starts.len())
    }

    fn slice(&self, lines: Range<usize>) -> &str {
        let end = self
            .starts
            .get(lines.end)
            .map_or(self.text.len(), |end| end - 1);
        &self.text[self.starts[lines.start]..end]
    }

    fn quote(&self, t: &Target) -> Found {
        let (text, line) = match &t.pointer {
            Some(pointer) => {
                let (line, string) = &self.strings[pointer];
                (string, Some(*line))
            }
            None => (&self.text, None),
        };
        let Some(position) = text.find(&t.quote) else {
            return Found::Missing;
        };
        // Step by one scalar, not by the full match, to catch overlaps.
        let first = t.quote.chars().next().unwrap().len_utf8();
        if text[position + first..].contains(&t.quote) {
            return Found::Repeated;
        }
        Found::Line(
            line.unwrap_or_else(|| self.starts.partition_point(|offset| *offset <= position)),
        )
    }

    pub fn context(&self, target: &Occurrence) -> (Range<usize>, &str) {
        let start = target.line - 1;
        if let Anchor::Quote {
            pointer: Some(pointer),
            ..
        } = &target.anchor
        {
            return (start..start + 1, &self.strings[pointer].1);
        }
        let end = start + 1 + target.text.bytes().filter(|&c| c == b'\n').count();
        let narrow = matches!(
            target.anchor,
            Anchor::Quote {
                context: Some(QuoteContext::Line),
                ..
            }
        );
        let breaks = (self.paragraphs && !narrow).then_some(self.breaks.as_slice());
        let span = passage_span(start..end, self.starts.len(), breaks);
        (span.clone(), self.slice(span))
    }

    pub fn hash_context(&self, target: &Occurrence, hash: &mut Canonical) {
        let (_, context) = self.context(target);
        hash.raw("[");
        hash.string(&target.path);
        hash.raw(", ");
        hash.string(target.anchor.kind());
        hash.raw(", [");
        for (i, line) in context.split('\n').enumerate() {
            if i != 0 {
                hash.raw(", ");
            }
            hash.string(line);
        }
        hash.raw("]]");
    }
}

fn targets_for(registry: &Registry) -> Targets {
    registry
        .claims
        .keys()
        .map(|id| (id.clone(), Vec::new()))
        .collect()
}

impl Document {
    fn insert_quote(
        &self,
        id: &str,
        t: &Target,
        occurrences: &mut Targets,
        budget: &mut Budget,
        work: &mut Budget,
    ) -> Result<()> {
        match self.find_quote(id, t, occurrences, budget, work)? {
            Found::Line(_) => Ok(()),
            _ => Err(quote_problem(id, t)),
        }
    }

    /// Add the passage only for a unique match. The caller decides whether
    /// any other count is an error.
    fn find_quote(
        &self,
        id: &str,
        t: &Target,
        occurrences: &mut Targets,
        budget: &mut Budget,
        work: &mut Budget,
    ) -> Result<Found> {
        work.charge(self.text.len() + t.quote.len() + id.len(), "quote search")?;
        let found = self.quote(t);
        let Found::Line(line) = found else {
            return Ok(found);
        };
        add(
            occurrences.get_mut(id).unwrap(),
            budget,
            &t.path,
            line,
            Anchor::Quote {
                scene: t.scene.clone(),
                pointer: t.pointer.clone(),
                context: t.context,
            },
            &t.quote,
        )?;
        Ok(found)
    }
}

/// A digest for each claim in registry order. Fixed-size costs cancel when
/// comparing the memory limits of one original and one replacement region.
pub(crate) struct PassageProjection {
    pub digests: Vec<Option<String>>,
    pub markers: Vec<usize>,
    /// The boundary between passages that cannot affect each other. None
    /// means that an edit needs a scan of the whole document.
    pub boundary: Option<&'static str>,
    /// Matches for each quote in this document, capped at two.
    quotes: Vec<u8>,
    storage_left: usize,
    contexts_left: usize,
}

/// A region can omit a quote that the rest of the document contains.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Extent {
    Document,
    Region,
}

impl PassageProjection {
    fn check_replacement(&self, old: &Self, new: &Self) -> Result<()> {
        ensure!(
            self.storage_left + new.storage_left >= old.storage_left,
            "edited document exceeds the scan budget"
        );
        ensure!(
            self.contexts_left + new.contexts_left >= old.contexts_left,
            "repeated passage context exceeds the scan budget"
        );
        Ok(())
    }
}

pub(crate) fn has_marker(line: &str) -> bool {
    START.is_match(line)
}

/// List the marker lines, or None if one lacks a target within the text.
pub(crate) fn settled_markers(text: &str) -> Option<Vec<&str>> {
    let mut markers = vec![];
    let mut pending = false;
    for line in text.split_terminator(crate::LINE_ENDS) {
        if has_marker(line) {
            if pending {
                return None;
            }
            pending = true;
            markers.push(line);
        } else if !crate::trim(line).is_empty() {
            pending = false;
        }
    }
    (!pending).then_some(markers)
}

/// Find the marker whose target comes after the text.
pub(crate) fn open_marker(text: &str) -> Option<&str> {
    text.rsplit(crate::LINE_ENDS)
        .find(|line| !crate::trim(line).is_empty())
        .filter(|line| has_marker(line))
}

/// Share the exact marker, quote, and mention rules between a full scan and
/// a one-document projection. Compile the literal matcher only once per suite.
pub(crate) struct Passages<'a> {
    registry: &'a Registry,
    groups: Vec<&'a str>,
    watches: Literals<'a>,
    pointers: HashMap<&'a str, BTreeSet<&'a str>>,
    quotes: HashMap<&'a str, Vec<(&'a str, &'a Target)>>,
    cost: usize,
}

/// Find a boundary that no match can cross. Prose passages end at a blank
/// line. Other passages are whole lines, unless a quote spans several.
/// Parsing a region drops its final newline, so a quote cannot end in one.
/// A fence can hide markers at any distance, so marked prose has no boundary.
fn boundary(doc: &Document, quotes: &[(&str, &Target)]) -> Option<&'static str> {
    if quotes.iter().any(|(_, t)| {
        t.pointer.is_some()
            || t.quote.starts_with('\n')
            || t.quote.ends_with('\n')
            || t.quote.contains("\n\n")
    }) {
        return None;
    }
    if !doc.paragraphs && quotes.iter().all(|(_, t)| !t.quote.contains('\n')) {
        return Some("\n");
    }
    (!doc.markers).then_some("\n\n")
}

impl<'a> Passages<'a> {
    pub fn new(registry: &'a Registry) -> Self {
        let mut groups = vec![];
        let mut phrases = vec![];
        let mut pointers = HashMap::<&str, BTreeSet<&str>>::new();
        let mut quotes = HashMap::<&str, Vec<_>>::new();
        let mut cost = 0;
        for (id, claim) in &registry.claims {
            cost += id.len() + 128;
            if !claim.mentions.is_empty() {
                groups.push(id.as_str());
                phrases.push(claim.mentions.as_slice());
            }
            for target in &claim.targets {
                quotes
                    .entry(&target.path)
                    .or_default()
                    .push((id.as_str(), target));
                if let Some(p) = &target.pointer {
                    pointers.entry(&target.path).or_default().insert(p);
                }
            }
        }
        Self {
            registry,
            groups,
            watches: Literals::new(phrases.into_iter()),
            pointers,
            quotes,
            cost,
        }
    }

    fn parse(
        &self,
        path: &str,
        (text, parsed): (&str, Option<&serde_json::Value>),
        targets: &mut Targets,
        budget: &mut Budget,
        work: &mut Budget,
        values: &mut usize,
    ) -> Result<Document> {
        budget.charge(text.len() + path.len() + 128, "documents")?;
        let mut doc = Document::parse(path, text, targets, budget)?;
        if let Some(requested) = self.pointers.get(path) {
            let owned;
            let value = if let Some(v) = parsed {
                v
            } else {
                owned =
                    json::bounded(text, values).with_context(|| format!("parse target {path}"))?;
                &owned
            };
            for &pointer in requested {
                let selected = value
                    .pointer(pointer)
                    .and_then(serde_json::Value::as_str)
                    .with_context(|| format!("{path}: expected a string at {pointer:?}"))?;
                work.charge(text.len() + pointer.len(), "target pointer lookup")?;
                let offset = json::token_span(text, pointer, work)?.start;
                let line = 1 + text[..offset]
                    .chars()
                    .filter(|c| crate::LINE_ENDS.contains(c))
                    .count();
                budget.charge(
                    selected.len() + pointer.len() + 64,
                    "decoded document targets",
                )?;
                doc.strings
                    .insert(pointer.to_owned(), (line, selected.to_owned()));
            }
        }
        Ok(doc)
    }

    fn mentions(
        &mut self,
        path: &str,
        doc: &Document,
        targets: &mut Targets,
        budget: &mut Budget,
        work: &mut Budget,
    ) -> Result<()> {
        if self.groups.is_empty() {
            return Ok(());
        }
        for (i, line) in doc.lines().enumerate() {
            if line.is_empty() {
                continue;
            }
            let text = crate::trim(line);
            for group in self.watches.matching(line, work)? {
                let id = self.groups[group];
                work.charge(id.len(), "literal owner lookup")?;
                add(
                    targets.get_mut(id).unwrap(),
                    budget,
                    path,
                    i + 1,
                    Anchor::Watch,
                    text,
                )?;
            }
        }
        Ok(())
    }

    /// Hash the selected contexts in one document, in the order that file
    /// contributes them to a review. Positions and unrelated text stay out.
    pub fn projection(
        &mut self,
        path: &str,
        (input, extent): (&str, Extent),
        parsed: Option<&serde_json::Value>,
        work: &mut Budget,
        values: &mut usize,
    ) -> Result<PassageProjection> {
        const LIMIT: usize = 128 << 20;
        work.charge(self.cost, "case document claims")?;
        let mut budget = Budget::new(LIMIT);
        let mut targets = targets_for(self.registry);
        let doc = self.parse(
            path,
            (input, parsed),
            &mut targets,
            &mut budget,
            work,
            values,
        )?;
        let markers = self
            .registry
            .order
            .iter()
            .map(|id| targets[id].len())
            .collect();
        let selectors = self.quotes.get(path).map_or(&[][..], Vec::as_slice);
        let boundary = boundary(&doc, selectors);
        let mut quotes = Vec::with_capacity(selectors.len());
        for &(id, target) in selectors {
            let count = match doc.find_quote(id, target, &mut targets, &mut budget, work)? {
                Found::Missing => 0,
                Found::Line(_) => 1,
                Found::Repeated => 2,
            };
            if extent == Extent::Document && count != 1 {
                return Err(quote_problem(id, target));
            }
            quotes.push(count);
        }
        self.mentions(path, &doc, &mut targets, &mut budget, work)?;
        work.charge(LIMIT - budget.remaining(), "case document storage")?;
        let mut contexts = Budget::new(LIMIT);
        for target in targets.values().flatten() {
            charge_context(&doc, target, &mut contexts)?;
        }
        work.charge(LIMIT - contexts.remaining(), "case document context")?;
        let mut selected = Vec::with_capacity(self.registry.order.len());
        for id in &self.registry.order {
            let found = &targets[id];
            selected.push((!found.is_empty()).then(|| {
                let mut hash = Canonical::default();
                for target in found {
                    doc.hash_context(target, &mut hash);
                }
                hash.finish()
            }));
        }
        Ok(PassageProjection {
            digests: selected,
            markers,
            boundary,
            quotes,
            storage_left: budget.remaining(),
            contexts_left: contexts.remaining(),
        })
    }

    /// Check that replacing `old` with `new` leaves the whole document valid.
    /// The baseline has one match for each quote, and none crosses the region.
    pub fn check_region(
        &self,
        path: &str,
        whole: &PassageProjection,
        old: &PassageProjection,
        new: &PassageProjection,
    ) -> Result<()> {
        for (i, &(id, target)) in self.quotes.get(path).into_iter().flatten().enumerate() {
            if old.quotes[i] != new.quotes[i] {
                return Err(quote_problem(id, target));
            }
        }
        whole.check_replacement(old, new)
    }
}

impl Passages<'_> {
    pub fn watch_order(&self) -> Vec<crate::policy::WatchOrder> {
        vec![crate::policy::WatchOrder::default(); self.registry.order.len()]
    }

    pub fn observe_watches(
        &mut self,
        path: &str,
        input: &str,
        file: usize,
        order: &mut [crate::policy::WatchOrder],
        work: &mut Budget,
    ) -> Result<()> {
        let mut budget = Budget::new(128 << 20);
        work.charge(input.len() + self.cost, "document ordering")?;
        let mut targets = targets_for(self.registry);
        let doc = Document::parse(path, input, &mut targets, &mut budget)?;
        let counts = self
            .registry
            .order
            .iter()
            .map(|id| targets[id].len())
            .collect::<Vec<_>>();
        self.mentions(path, &doc, &mut targets, &mut budget, work)?;
        for (i, id) in self.registry.order.iter().enumerate() {
            order[i].observe(file, counts[i] != 0, targets[id].len() > counts[i]);
        }
        work.charge((128 << 20) - budget.remaining(), "document ordering")
    }
}

fn charge_context(doc: &Document, target: &Occurrence, contexts: &mut Budget) -> Result<()> {
    let (_, text) = doc.context(target);
    contexts.charge(
        text.len() + target.path.len() + 32,
        "repeated passage context",
    )
}

pub(crate) fn collect(
    root: &Root,
    registry: &Registry,
    budget: &mut Budget,
) -> Result<(Documents, Targets)> {
    collect_named(root, registry, root.documents(&registry.documents)?, budget)
}

/// Use one expansion for all targets, including a historical Git tree.
pub(crate) fn collect_named(
    root: &Root,
    registry: &Registry,
    names: BTreeSet<String>,
    budget: &mut Budget,
) -> Result<(Documents, Targets)> {
    let mut docs = BTreeMap::new();
    let mut targets = targets_for(registry);
    let mut work = Budget::new(2 << 30);
    let mut selectors = Passages::new(registry);
    for name in names {
        let text = root
            .read(&name)?
            .with_context(|| format!("{name}: document missing"))?;
        let doc = selectors.parse(
            &name,
            (&text, None),
            &mut targets,
            budget,
            &mut work,
            &mut 500_000,
        )?;
        docs.insert(name, doc);
    }
    // Preserve registry order across documents for the v1 fingerprint.
    for (id, claim) in &registry.claims {
        for t in &claim.targets {
            let doc = docs
                .get(&t.path)
                .with_context(|| format!("{}: target outside documents", t.path))?;
            doc.insert_quote(id, t, &mut targets, budget, &mut work)?;
        }
    }
    for (path, doc) in &docs {
        selectors.mentions(path, doc, &mut targets, budget, &mut work)?;
    }
    let mut contexts = Budget::new(128 << 20);
    for target in targets.values().flatten() {
        charge_context(&docs[&target.path], target, &mut contexts)?;
    }
    Ok((docs, targets))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_literal_and_quote_lookup_charges_the_owner_name() {
        let id = "a".repeat(4096);
        let registry = Registry::parse(
            &serde_json::json!({
                "version":1,"documents":["file"],"claims":{
                    (id.clone()):{"statement":"Scope","review":"Read","maxAgeDays":1,
                    "mentions":["x"],"targets":[{"path":"file","quote":"x"}]}
                }
            })
            .to_string(),
        )
        .unwrap();
        let mut targets = targets_for(&registry);
        let mut mem = Budget::new(1 << 16);
        let doc = Document::parse("file", "x", &mut targets, &mut mem).unwrap();
        let mut plan = Passages::new(&registry);
        let target = &registry.claims[&id].targets[0];
        let low = &mut Budget::new(id.len() - 1);
        assert!(
            doc.insert_quote(&id, target, &mut targets, &mut mem, low)
                .is_err()
        );
        let twice = &mut Budget::new(id.len() * 2);
        plan.mentions("file", &doc, &mut targets, &mut mem, twice)
            .unwrap();
        assert!(
            plan.mentions("file", &doc, &mut targets, &mut mem, twice)
                .is_err()
        );
        assert_eq!(targets[&id].len(), 1);
    }
}
