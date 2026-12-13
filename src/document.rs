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
    strings: HashMap<String, (usize, String)>,
}

pub(crate) type Documents = BTreeMap<String, Document>;
type Targets = HashMap<String, Vec<Occurrence>>;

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

    fn quote(&self, id: &str, t: &Target) -> Result<usize> {
        let (text, line) = match &t.pointer {
            Some(pointer) => {
                let (line, string) = &self.strings[pointer];
                (string, Some(*line))
            }
            None => (&self.text, None),
        };
        let position = text
            .find(&t.quote)
            .filter(|&i| {
                // Step by one scalar, not by the full match, to catch overlaps.
                let first = t.quote.chars().next().unwrap().len_utf8();
                !text[i + first..].contains(&t.quote)
            })
            .with_context(|| format!("{}: {id} quote missing or ambiguous", t.path))?;
        Ok(line.unwrap_or_else(|| self.starts.partition_point(|offset| *offset <= position)))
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

pub(crate) fn collect(
    root: &Root,
    registry: &Registry,
    budget: &mut Budget,
) -> Result<(Documents, Targets)> {
    let mut docs = BTreeMap::new();
    let mut targets: Targets = registry
        .claims
        .keys()
        .map(|id| (id.clone(), Vec::new()))
        .collect();
    let mut work = Budget::new(2 << 30);
    let mut pointers: HashMap<&str, BTreeSet<&str>> = HashMap::new();
    for target in registry.claims.values().flat_map(|c| &c.targets) {
        if let Some(p) = &target.pointer {
            pointers.entry(&target.path).or_default().insert(p);
        }
    }
    for name in root.documents(&registry.documents)? {
        let text = root
            .read(&name)?
            .with_context(|| format!("{name}: document missing"))?;
        budget.charge(text.len() + name.len() + 128, "documents")?;
        let mut doc = Document::parse(&name, &text, &mut targets, budget)?;
        if let Some(requested) = pointers.get(name.as_str()) {
            let value = json::parse(&text).with_context(|| format!("parse target {name}"))?;
            for &pointer in requested {
                let selected = value
                    .pointer(pointer)
                    .and_then(serde_json::Value::as_str)
                    .with_context(|| format!("{name}: expected a string at {pointer:?}"))?;
                work.charge(text.len(), "target pointer lookup")?;
                let offset = json::string_offset(&text, pointer, &mut work)?;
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
        docs.insert(name, doc);
    }
    for (id, claim) in &registry.claims {
        let out = targets.get_mut(id).unwrap();
        for t in &claim.targets {
            let doc = docs
                .get(&t.path)
                .with_context(|| format!("{}: target outside documents", t.path))?;
            work.charge(doc.text.len() + t.quote.len(), "quote search")?;
            let line = doc.quote(id, t)?;
            add(
                out,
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
        }
    }
    // Append literal watches after quotes. Match once per line for every claim.
    let groups: Vec<_> = registry
        .claims
        .iter()
        .filter(|(_, c)| !c.mentions.is_empty())
        .collect();
    if !groups.is_empty() {
        let mut watches = Literals::new(groups.iter().map(|(_, c)| c.mentions.as_slice()));
        for (path, doc) in &docs {
            for (i, line) in doc.lines().enumerate() {
                // Registered mentions are nonempty. Blank separators can
                // never match, even on a page with millions of lines.
                if line.is_empty() {
                    continue;
                }
                let text = crate::trim(line);
                for group in watches.matching(line, &mut work)? {
                    let id = groups[group].0;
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
        }
    }
    // Reject repeated large paragraphs before doing any of the hash work.
    let mut contexts = Budget::new(128 << 20);
    for target in targets.values().flatten() {
        let (_, text) = docs[&target.path].context(target);
        contexts.charge(
            text.len() + target.path.len() + 32,
            "repeated passage context",
        )?;
    }
    Ok((docs, targets))
}
