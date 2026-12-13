//! Exercise registered selectors with independent, in-memory source edits.
//! The only inputs are the suite, the registry, and the named source files.

use crate::{
    Project, json,
    policy::{edit_span, propagate_sources, valid_id},
    registry::{Registry, Source, present},
    source::File,
    storage::{self, Budget, MAX_FILE},
};
use anyhow::{Context, Result, ensure};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};

/// One comparison from [Project::test_sources]. Both claim lists are sorted.
/// The report omits source text and absolute paths.
#[derive(Debug, Serialize)]
pub struct CaseResult {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repository: Option<String>,
    pub path: String,
    pub expect: Vec<String>,
    pub affected: Vec<String>,
    pub passed: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Suite {
    version: u32,
    cases: BTreeMap<String, Value>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Case {
    #[serde(default, deserialize_with = "present")]
    repository: Option<String>,
    path: String,
    before: String,
    after: String,
    expect: Vec<String>,
}

impl Case {
    fn parse(raw: Value, registry: &Registry) -> Result<Self> {
        ensure!(raw.is_object(), "expected a case object");
        let mut case: Case = serde_json::from_value(raw)?;
        case.before = storage::normalize(case.before);
        case.after = storage::normalize(case.after);
        ensure!(!case.before.is_empty(), "before must be nonempty");
        ensure!(case.before != case.after, "replacement has no effect");
        case.expect.sort_unstable();
        for (index, id) in case.expect.iter().enumerate() {
            ensure!(registry.claims.contains_key(id), "unknown claim {id:?}");
            ensure!(
                index == 0 || id != &case.expect[index - 1],
                "duplicate claim {id}"
            );
        }
        Ok(case)
    }

    fn apply(&self, text: &str) -> Result<String> {
        let first = text.find(&self.before).context("before is absent")?;
        let last = text.rfind(&self.before);
        ensure!(last == Some(first), "before matches more than once");
        let span = edit_span(
            text.len(),
            Some(first),
            last,
            self.before.len(),
            self.after.len(),
            MAX_FILE as usize,
        )
        .context("edited file over 8 MiB")?;
        let mut result = String::with_capacity(text.len() - span.len() + self.after.len());
        result.push_str(&text[..span.start]);
        result.push_str(&self.after);
        result.push_str(&text[span.end..]);
        Ok(result)
    }
}

type Target<'a> = (Option<&'a str>, &'a str);

struct Watch<'a> {
    source: &'a Source,
    owners: Vec<usize>,
}

// Compile the topological order once. Propagation needs one bit per claim
// even when thousands of paths converge at the same dependent.
struct Graph<'a> {
    selectors: HashMap<Target<'a>, IndexMap<&'a str, Watch<'a>>>,
    parents: Vec<Vec<usize>>,
    cost: usize,
}

impl<'a> Graph<'a> {
    fn new(registry: &'a Registry) -> Self {
        let mut graph = Self {
            selectors: HashMap::new(),
            parents: Vec::new(),
            cost: 0,
        };
        let mut positions = HashMap::new();
        for (index, id) in registry.order.iter().enumerate() {
            let claim = &registry.claims[id];
            for source in &claim.sources {
                graph
                    .selectors
                    .entry((source.repository.as_deref(), &source.path))
                    .or_default()
                    .entry(source.key.as_str())
                    .or_insert_with(|| Watch {
                        source,
                        owners: Vec::new(),
                    })
                    .owners
                    .push(index);
            }
            graph.cost += 16 + claim.depends_on.len() * 8;
            graph.parents.push(
                claim
                    .depends_on
                    .iter()
                    .map(|parent| positions[parent])
                    .collect(),
            );
            positions.insert(id, index);
        }
        graph
    }
}

impl Project {
    /// Replay `cumulus.tests.json` without running commands or modifying files.
    /// A case matches when its expected claims equal the changed selectors'
    /// owners and their transitive dependents. A malformed case or broken
    /// baseline returns an error for the entire suite. Passage coverage and
    /// review decisions are separate checks.
    pub fn test_sources(&self) -> Result<Vec<CaseResult>> {
        let registry = self.registry()?;
        let suite = self
            .root
            .read("cumulus.tests.json")?
            .context("add cumulus.tests.json")?;
        let graph = Graph::new(&registry);
        let raw = json::registry(&suite).context("cumulus.tests.json")?;
        ensure!(
            raw.is_object() && raw["cases"].is_object(),
            "expected named cases"
        );
        let suite: Suite = serde_json::from_value(raw).context("cumulus.tests.json")?;
        ensure!(
            suite.version == 1 && !suite.cases.is_empty(),
            "expected version 1 with at least one case"
        );
        let mut groups = BTreeMap::new();
        for (id, raw) in suite.cases {
            ensure!(valid_id(id.as_bytes()), "invalid case ID {id:?}");
            let case = Case::parse(raw, &registry).with_context(|| id.clone())?;
            // Match the complete target before reading any path from the suite.
            let target = (case.repository.as_deref(), case.path.as_str());
            ensure!(
                graph.selectors.contains_key(&target),
                "{id}: expected a registered source"
            );
            let key = (case.repository.clone(), case.path.clone());
            groups.entry(key).or_insert_with(Vec::new).push((id, case));
        }

        let mut work = Budget::new(2 << 30);
        let mut values = 1_000_000;
        let mut bytes = Budget::new(128 << 20);
        let mut results = Vec::new();
        for ((repository, name), cases) in groups {
            let (repo, path) = (repository.as_deref(), name.as_str());
            let root = match repo {
                None => &self.root,
                Some(name) => self
                    .repos
                    .get(name)
                    .with_context(|| format!("bind {name} with --repo {name}=PATH"))?,
            };
            let text = root
                .read(path)?
                .with_context(|| format!("{path}: missing source"))?;
            bytes.charge(text.len() + 128, "case inputs and results")?;
            let mut baseline = File::new(Some(text.clone()));
            let mut checks = Vec::new();
            let mut case_cost = graph.cost;
            for watch in graph.selectors[&(repo, path)].values() {
                // A shared selector is one projection, even if the same
                // release setting supports hundreds of distinct passages.
                let charge = 512 + 8 * watch.owners.len();
                work.charge(charge, "case selectors")?;
                case_cost += charge;
                let source = watch.source;
                let prior = baseline.select(source, &mut work, &mut values)?;
                if let Some(problem) = prior.problem {
                    anyhow::bail!(
                        "{}: baseline {} {problem}",
                        registry.order[watch.owners[0]],
                        source.location()
                    );
                }
                checks.push((watch, prior.hash));
            }

            for (id, case) in cases {
                work.charge(case_cost + text.len() + case.after.len(), "case evaluation")?;
                let patched = case.apply(&text).with_context(|| format!("{id}: {path}"))?;
                let mut edit = File::new(Some(patched));
                let mut changed = vec![false; graph.parents.len()];
                for (watch, hash) in &checks {
                    let value = edit
                        .select(watch.source, &mut work, &mut values)
                        .with_context(|| format!("{id}: edited source"))?;
                    if value.hash != *hash {
                        for &owner in &watch.owners {
                            changed[owner] = true;
                        }
                    }
                }
                propagate_sources(&graph.parents, &mut changed);
                let mut affected = Vec::new();
                for (name, changed) in registry.order.iter().zip(changed) {
                    if changed {
                        bytes.charge(name.len() + 32, "case inputs and results")?;
                        affected.push(name.clone());
                    }
                }
                affected.sort_unstable();
                results.push(CaseResult {
                    id,
                    repository: case.repository,
                    path: case.path,
                    passed: affected == case.expect,
                    expect: case.expect,
                    affected,
                });
            }
        }
        results.sort_unstable_by(|a, b| a.id.cmp(&b.id));
        Ok(results)
    }
}
