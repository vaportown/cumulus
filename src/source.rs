use crate::{
    json::{self, Canonical},
    registry::{LineRange, Selector, Source},
    storage::{Budget, Root},
};
use anyhow::{Context, Result};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, hash_map::Entry};

#[derive(Clone)]
pub(crate) struct Projection {
    pub hash: String,
    pub problem: Option<&'static str>,
    pub changed: bool,
}

impl LineRange {
    // Match complete lines. A second occurrence of either boundary invalidates
    // the selection even if it appears outside the first pair.
    pub(crate) fn select<'a>(&self, text: &'a str) -> Option<&'a str> {
        let (mut start, mut end, mut offset) = (None, None, 0);
        for line in text.split_terminator('\n') {
            let trimmed = crate::trim(line);
            if trimmed == self.start && start.replace(offset).is_some() {
                return None;
            }
            if trimmed == self.end && end.replace(offset + line.len()).is_some() {
                return None;
            }
            offset += line.len() + 1;
        }
        text.get(start?..end?)
    }
}

pub(crate) struct File {
    body: Option<String>,
    parsed: Option<Value>,
}

impl File {
    pub(crate) fn new(body: Option<String>) -> Self {
        Self { body, parsed: None }
    }

    pub(crate) fn select(
        &mut self,
        s: &Source,
        work: &mut Budget,
        values: &mut usize,
    ) -> Result<Projection> {
        let mut hash = Canonical::default();
        let mut problem = None;
        if let Some(text) = &self.body {
            work.charge(text.len() + 1, "source selection")?;
            match &s.selector {
                Selector::File => hash.string(text),
                Selector::Contains(needle) => {
                    let found = text.contains(needle);
                    hash.raw(if found { "true" } else { "false" });
                    if !found {
                        problem = Some("expected text absent");
                    }
                }
                Selector::Line(expected) => {
                    let found = text.lines().any(|s| crate::trim(s) == expected);
                    hash.raw(if found { "true" } else { "false" });
                    if !found {
                        problem = Some("expected line absent");
                    }
                }
                Selector::Range(range) => match range.select(text) {
                    Some(selected) => hash.string(selected),
                    None => {
                        hash.raw("\0cumulus/v1/invalid-range");
                        problem = Some("range missing, reversed, or ambiguous");
                    }
                },
                Selector::Pointer { path: pointer, .. } => {
                    if self.parsed.is_none() {
                        self.parsed = Some(
                            json::bounded(text, values)
                                .with_context(|| format!("parse {}", s.path))?,
                        );
                    }
                    match self.parsed.as_ref().unwrap().pointer(pointer) {
                        Some(v) => hash.value(v),
                        None => {
                            // No serialized JSON value starts with a NUL byte.
                            // Keep a missing selector distinct from a present null.
                            hash.raw("\0cumulus/v1/missing-pointer");
                            problem = Some("pointer missing");
                        }
                    }
                }
            }
        } else {
            hash.raw("\0cumulus/v1/missing-file");
            problem = Some("missing");
        }
        let hash = hash.finish();
        if problem.is_none()
            && let Selector::Pointer {
                expected: Some(expected),
                ..
            } = &s.selector
            && *expected != hash
        {
            problem = Some("unexpected JSON value");
        }
        Ok(Projection {
            hash,
            problem,
            changed: false,
        })
    }
}

pub(crate) struct Base<'a> {
    pub name: Option<&'a str>,
    pub files: BTreeMap<String, String>,
    pub gate: bool,
}

pub(crate) struct Sources<'a> {
    root: &'a Root,
    repos: &'a BTreeMap<String, Root>,
    files: HashMap<(Option<&'a str>, &'a str), File>,
    old: HashMap<String, File>,
    comparing: Option<Option<&'a str>>,
    cache: HashMap<&'a str, Projection>,
    work: Budget,
    values: usize,
}

impl<'a> Sources<'a> {
    pub fn new(root: &'a Root, repos: &'a BTreeMap<String, Root>, base: Option<Base<'a>>) -> Self {
        let comparing = base.as_ref().map(|b| b.name);
        let old = base
            .map(|b| {
                b.files
                    .into_iter()
                    .map(|(k, v)| (k, File::new(Some(v))))
                    .collect()
            })
            .unwrap_or_default();
        Self {
            root,
            repos,
            files: HashMap::new(),
            old,
            comparing,
            cache: HashMap::new(),
            work: Budget::new(2 << 30),
            values: 1_000_000,
        }
    }

    pub fn select(&mut self, source: &'a Source, budget: &mut Budget) -> Result<Projection> {
        if let Some(prior) = self.cache.get(source.key.as_str()) {
            return Ok(prior.clone());
        }
        let repo = source.repository.as_deref();
        let path = &source.path;
        let file = match self.files.entry((repo, path)) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => {
                let root = match repo {
                    None => self.root,
                    Some(name) => self
                        .repos
                        .get(name)
                        .with_context(|| format!("bind {name} with --repo {name}=PATH"))?,
                };
                let text = root.read(path)?;
                budget.charge(text.as_ref().map_or(0, String::len) + 128, "source files")?;
                entry.insert(File::new(text))
            }
        };
        let mut value = file.select(source, &mut self.work, &mut self.values)?;
        // A removed source or a failing selector can be the change a reader
        // came to find. Compare the selected value independently of success.
        if self.comparing == Some(repo) {
            value.changed = match self.old.get_mut(path) {
                None => file.body.is_some(),
                Some(_) if file.body.is_none() => true,
                Some(old) => {
                    let was = old
                        .select(source, &mut self.work, &mut self.values)
                        .context("base revision")?;
                    was.hash != value.hash
                }
            };
        }
        self.cache.insert(&source.key, value.clone());
        Ok(value)
    }
}
