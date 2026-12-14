use crate::{
    json::{self, Canonical},
    policy::{LineHits, RangeWork},
    registry::{Registry, Selector, Source},
    storage::{Budget, Root},
};
use anyhow::{Context, Result};
use serde_json::Value;
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, hash_map::Entry};

#[derive(Clone)]
pub(crate) struct Projection {
    pub hash: String,
    pub problem: Option<&'static str>,
    pub changed: bool,
}

// Each file version gets its own offsets. The plan retains only the
// requested keys. Resolve long keys to slot numbers before replaying edits.
#[derive(Default)]
pub(crate) struct LinePlan<'a> {
    keys: indexmap::IndexSet<&'a str>,
    slots: HashMap<&'a str, (usize, Option<usize>)>,
    has_ranges: bool,
}

impl<'a> LinePlan<'a> {
    pub fn add(&mut self, source: &'a Source) {
        let slots = match &source.selector {
            Selector::Line(line) => (self.keys.insert_full(line).0, None),
            Selector::Range(range) => {
                self.has_ranges = true;
                let start = self.keys.insert_full(&range.start).0;
                let end = self.keys.insert_full(&range.end).0;
                (start, Some(end))
            }
            _ => return,
        };
        self.slots.insert(&source.key, slots);
    }

    fn collect(&self, text: &str, work: &mut Budget) -> Result<Vec<LineHits>> {
        // At most two slots per selector. The case runner's per-selector
        // charge includes the slots. A repeated line allocates nothing.
        work.charge(text.len() + 1, "source lines")?;
        let mut hits = vec![LineHits::Absent; self.keys.len()];
        let mut missing = self.keys.len();
        let mut offset = 0;
        let mut repeated = None;
        for line in text.split_terminator('\n') {
            let start = offset;
            offset += line.len() + 1;
            let key = crate::trim(line);
            // Once a boundary repeats, another copy cannot change its state.
            if key.is_empty() || repeated == Some(key) {
                continue;
            }
            // Comparing a few keys avoids hashing short lines in dense files.
            let found = if self.keys.len() <= 4 {
                self.keys.iter().position(|&candidate| candidate == key)
            } else {
                self.keys.get_index_of(key)
            };
            if let Some(i) = found {
                if !hits[i].present() {
                    missing -= 1;
                } else {
                    repeated = Some(key);
                }
                hits[i].record(start, start + line.len());
                // A late duplicate can break a range. Presence alone is
                // monotone, so a line-only plan may stop at the last hit.
                if missing == 0 && !self.has_ranges {
                    break;
                }
            }
        }
        Ok(hits)
    }
}

/// Project a list without cloning the selected JSON values.
fn project_items(
    hash: &mut Canonical,
    value: &Value,
    pointer: &str,
    work: &mut Budget,
) -> Result<Option<&'static str>> {
    let Some(items) = value.as_array() else {
        hash.raw("\0cumulus/v1/expected-array");
        return Ok(Some("expected a JSON array"));
    };
    // Even small items can repeat a long lookup. Reserve the whole cost
    // before processing any item, including a fixed allowance per row.
    let cost = (pointer.len() + 32)
        .checked_mul(items.len())
        .context("item pointer work overflow")?;
    work.charge(cost, "item pointer lookups")?;
    let complete = hash.array(items, Some(pointer));
    Ok((!complete).then_some("item pointer missing"))
}

pub(crate) struct File<'a> {
    plan: &'a LinePlan<'a>,
    body: Option<String>,
    parsed: Option<Cow<'a, Value>>,
    hits: Option<Vec<LineHits>>,
    ranges: RangeWork,
}

impl<'a> File<'a> {
    pub(crate) fn new(body: Option<String>, plan: &'a LinePlan<'a>) -> Self {
        Self {
            plan,
            body,
            parsed: None,
            hits: None,
            ranges: RangeWork::default(),
        }
    }

    pub(crate) fn using_json(mut self, parsed: Option<&'a Value>) -> Self {
        self.parsed = parsed.map(Cow::Borrowed);
        self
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
            if !matches!(s.selector, Selector::Line(_) | Selector::Range(_)) {
                work.charge(text.len() + 1, "source selection")?;
            }
            match &s.selector {
                Selector::File => hash.string(text),
                Selector::Contains(needle) => {
                    let found = text.contains(needle);
                    hash.raw(if found { "true" } else { "false" });
                    if !found {
                        problem = Some("expected text absent");
                    }
                }
                Selector::Line(_) | Selector::Range(_) => {
                    let &(start, end) = self
                        .plan
                        .slots
                        .get(s.key.as_str())
                        .context("missing source line plan")?;
                    let hits = match &self.hits {
                        Some(hits) => hits,
                        None => self.hits.insert(self.plan.collect(text, work)?),
                    };
                    let first = hits[start];
                    if let Some(end) = end {
                        if let Some(selected) =
                            first.through(hits[end]).and_then(|span| text.get(span))
                        {
                            work.charge(self.ranges.extra(selected.len()), "selected range")?;
                            hash.string(selected);
                        } else {
                            hash.raw("\0cumulus/v1/invalid-range");
                            problem = Some("range missing, reversed, or ambiguous");
                        }
                    } else {
                        let found = first.present();
                        hash.raw(if found { "true" } else { "false" });
                        if !found {
                            problem = Some("expected line absent");
                        }
                    }
                }
                Selector::Pointer {
                    path: pointer,
                    each,
                    ..
                } => {
                    if self.parsed.is_none() {
                        self.parsed = Some(Cow::Owned(
                            json::bounded(text, values)
                                .with_context(|| format!("parse {}", s.path))?,
                        ));
                    }
                    match self.parsed.as_ref().unwrap().pointer(pointer) {
                        Some(v) => match each {
                            None => hash.value(v),
                            Some(pointer) => {
                                problem = project_items(&mut hash, v, pointer, work)?;
                            }
                        },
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

type Target<'a> = (Option<&'a str>, &'a str);
type Plans<'a> = HashMap<Target<'a>, LinePlan<'a>>;

pub(crate) fn line_plans(registry: &Registry) -> Plans<'_> {
    let mut plans = HashMap::new();
    for source in registry.claims.values().flat_map(|c| &c.sources) {
        plans
            .entry((source.repository.as_deref(), source.path.as_str()))
            .or_insert_with(LinePlan::default)
            .add(source);
    }
    plans
}

pub(crate) struct Sources<'a> {
    root: &'a Root,
    repos: &'a BTreeMap<String, Root>,
    files: HashMap<Target<'a>, File<'a>>,
    plans: &'a Plans<'a>,
    old: HashMap<String, File<'a>>,
    comparing: Option<Option<&'a str>>,
    cache: HashMap<&'a str, Projection>,
    work: Budget,
    values: usize,
}

impl<'a> Sources<'a> {
    pub fn new(
        root: &'a Root,
        repos: &'a BTreeMap<String, Root>,
        base: Option<Base<'a>>,
        plans: &'a Plans<'a>,
    ) -> Self {
        let comparing = base.as_ref().map(|b| b.name);
        let old = base
            .map(|mut b| {
                plans
                    .iter()
                    .filter(|((repo, _), _)| *repo == b.name)
                    .filter_map(|((_, path), plan)| {
                        let (path, body) = b.files.remove_entry(*path)?;
                        Some((path, File::new(Some(body), plan)))
                    })
                    .collect()
            })
            .unwrap_or_default();
        Self {
            root,
            repos,
            files: HashMap::new(),
            plans,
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
                let plan = self
                    .plans
                    .get(&(repo, path.as_str()))
                    .context("missing source plan")?;
                entry.insert(File::new(text, plan))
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn check_cost(text: &str, selectors: Vec<serde_json::Value>, limit: usize) -> Result<usize> {
        let sources: Vec<_> = selectors
            .into_iter()
            .map(|v| Source::try_from(v).unwrap())
            .collect();
        let mut plan = LinePlan::default();
        for source in &sources {
            plan.add(source);
        }
        let mut file = File::new(Some(text.to_owned()), &plan);
        let mut work = Budget::new(limit);
        for source in &sources {
            let value = file.select(source, &mut work, &mut 500_000)?;
            assert_eq!(value.problem, None);
        }
        Ok(limit - work.remaining())
    }

    #[test]
    fn item_pointer_work_counts_every_row_before_traversal() {
        let text = r#"[{"text":"a"},{"text":"b"}]"#;
        let source = json!({"path":"file","pointer":"","each":"/text"});
        let cost = text.len() + 1 + 2 * ("/text".len() + 32);
        assert!(check_cost(text, vec![source.clone()], cost - 1).is_err());
        assert_eq!(check_cost(text, vec![source], cost).unwrap(), cost);
    }

    #[test]
    fn one_file_pass_includes_one_range_but_repeated_hash_work_is_bounded() {
        let text = format!("first\nsecond\n{}\nend", "x".repeat(8192));
        let outer = json!({"path":"file","range":{"start":"first","end":"end"}});
        let inner = json!({"path":"file","range":{"start":"second","end":"end"}});
        let line = json!({"path":"file","line":"first"});
        let pass = text.len() + 1;
        let both = pass + text.len() - "first\n".len();
        assert_eq!(check_cost(&text, vec![outer.clone()], pass).unwrap(), pass);
        for selectors in [
            vec![line.clone(), outer.clone(), inner.clone()],
            vec![inner.clone(), outer.clone(), line.clone()],
        ] {
            assert_eq!(check_cost(&text, selectors.clone(), both).unwrap(), both);
            assert!(check_cost(&text, selectors, both - 1).is_err());
        }
        let long = "y".repeat(8192);
        let long_line = json!({"path":"file","line":long});
        assert_eq!(
            check_cost(&long, vec![long_line], long.len() + 1).unwrap(),
            long.len() + 1
        );
    }
}
