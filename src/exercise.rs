//! Replay independent edits against registered sources and passages.
//! Only the suite, the registry, and the tested files supply content.

use crate::{
    Project,
    document::{self, Passages},
    json,
    policy::{edit_span, passage_hits, propagate_edits, valid_id},
    registry::{Registry, Source, present},
    source::File,
    storage::{self, Budget, MAX_FILE},
};
use anyhow::{Context, Result, ensure};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};

/// Which selectors to exercise when the same file has multiple roles.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CaseKind {
    #[default]
    Source,
    Document,
}

impl CaseKind {
    fn is_source(&self) -> bool {
        *self == Self::Source
    }
}

/// One comparison from [Project::test_cases]. Both claim lists are sorted.
/// The report omits source text and absolute paths.
#[derive(Debug, Serialize)]
pub struct CaseResult {
    pub id: String,
    #[serde(skip_serializing_if = "CaseKind::is_source")]
    pub kind: CaseKind,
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
    #[serde(default)]
    kind: CaseKind,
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
        ensure!(
            raw.get("kind").is_none_or(Value::is_string),
            "expected a case kind string"
        );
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

    fn edit<'a>(&'a self, text: &'a str) -> Result<Edit<'a>> {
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
        Ok(Edit {
            prefix: &text[..span.start],
            before: &self.before,
            after: &self.after,
            suffix: &text[span.end..],
        })
    }
}

/// An edit is validated against the full file, even for a local comparison.
struct Edit<'a> {
    prefix: &'a str,
    before: &'a str,
    after: &'a str,
    suffix: &'a str,
}

impl<'a> Edit<'a> {
    fn apply(&self) -> String {
        [self.prefix, self.after, self.suffix].concat()
    }

    /// Keep both surrounding blank lines intact. These boundaries survive
    /// even an edit that joins or splits paragraphs inside the region.
    fn paragraphs(&self) -> Option<(String, String)> {
        let left = self
            .prefix
            .rsplit_once("\n\n")
            .map_or(self.prefix, |(_, s)| s);
        let right = self
            .suffix
            .find("\n\n")
            .map_or(self.suffix, |n| &self.suffix[..n + 1]);
        if left.len() == self.prefix.len() && right.len() == self.suffix.len() {
            return None;
        }
        let next = [left, self.after, right].concat();
        if document::has_marker(&next) {
            return None;
        }
        Some(([left, self.before, right].concat(), next))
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

    fn baseline<'b>(
        &'b self,
        registry: &Registry,
        target: Target<'b>,
        text: &str,
        work: &mut Budget,
        values: &mut usize,
    ) -> Result<Checks<'b>> {
        let mut file = File::new(Some(text.to_owned()));
        let mut checks = Checks {
            cost: 0,
            values: vec![],
        };
        for watch in self.selectors[&target].values() {
            // A shared selector is one projection, even if the same
            // release setting supports hundreds of distinct passages.
            let charge = 512 + 8 * watch.owners.len();
            work.charge(charge, "case selectors")?;
            checks.cost += charge;
            let prior = file.select(watch.source, work, values)?;
            if let Some(problem) = prior.problem {
                anyhow::bail!(
                    "{}: baseline {} {problem}",
                    registry.order[watch.owners[0]],
                    watch.source.location()
                );
            }
            checks.values.push((watch, prior.hash));
        }
        Ok(checks)
    }
}

struct Checks<'a> {
    cost: usize,
    values: Vec<(&'a Watch<'a>, String)>,
}

type Groups = BTreeMap<(Option<String>, String), Vec<(String, Case)>>;

impl Suite {
    fn groups(
        self,
        project: &Project,
        registry: &Registry,
        graph: &Graph,
        sources_only: bool,
    ) -> Result<Groups> {
        ensure!(
            self.version == 1 && !self.cases.is_empty(),
            "expected version 1 with at least one case"
        );
        let mut groups = Groups::new();
        let mut documents = None;
        for (id, raw) in self.cases {
            ensure!(valid_id(id.as_bytes()), "invalid case ID {id:?}");
            let case = Case::parse(raw, registry).with_context(|| id.clone())?;
            // Verify every path before reading any file named by a case.
            match case.kind {
                CaseKind::Source => {
                    let target = (case.repository.as_deref(), case.path.as_str());
                    ensure!(
                        graph.selectors.contains_key(&target),
                        "{id}: expected a registered source"
                    );
                }
                CaseKind::Document => {
                    ensure!(!sources_only, "{id}: use test_cases for document edits");
                    ensure!(
                        case.repository.is_none(),
                        "{id}: documents cannot declare a repository"
                    );
                    if documents.is_none() {
                        documents = Some(project.root.documents(&registry.documents)?);
                    }
                    ensure!(
                        documents.as_ref().unwrap().contains(&case.path),
                        "{id}: expected a registered document"
                    );
                }
            }
            let key = (case.repository.clone(), case.path.clone());
            groups.entry(key).or_default().push((id, case));
        }
        Ok(groups)
    }
}

impl Project {
    /// Run source cases only. Reject a mixed suite so this entry point never
    /// expands document patterns or silently discards tests.
    pub fn test_sources(&self) -> Result<Vec<CaseResult>> {
        self.run_cases(true)
    }

    /// Replay `cumulus.tests.json` in memory, reading each tested file once.
    /// Document cases evaluate passages independently of source selectors on
    /// the same path. Only document patterns need Git. No edit is written.
    /// A malformed case or broken anchor invalidates the entire report.
    pub fn test_cases(&self) -> Result<Vec<CaseResult>> {
        self.run_cases(false)
    }

    fn run_cases(&self, sources_only: bool) -> Result<Vec<CaseResult>> {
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
        let groups = suite.groups(self, &registry, &graph, sources_only)?;
        let mut work = Budget::new(2 << 30);
        let mut values = 1_000_000;
        let mut bytes = Budget::new(128 << 20);
        let mut results = Vec::new();
        let mut passages = None;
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
                .with_context(|| format!("{}: {path}: missing input", cases[0].0))?;
            bytes.charge(text.len() + 128, "case inputs and results")?;

            // A file such as a video script can be both a source and a
            // document. Cache the two baselines separately on first use.
            let mut sources = None;
            let mut document = None;
            for (id, case) in cases {
                work.charge(
                    graph.cost + text.len() + case.after.len(),
                    "case evaluation",
                )?;
                let edit = case.edit(&text).with_context(|| format!("{id}: {path}"))?;
                let mut changed = vec![false; graph.parents.len()];
                match case.kind {
                    CaseKind::Source => {
                        let checks = match &sources {
                            None => sources.insert(graph.baseline(
                                &registry,
                                (repo, path),
                                &text,
                                &mut work,
                                &mut values,
                            )?),
                            Some(checks) => checks,
                        };
                        let mut edit = File::new(Some(edit.apply()));
                        work.charge(checks.cost, "case selectors")?;
                        for (watch, hash) in &checks.values {
                            let value = edit
                                .select(watch.source, &mut work, &mut values)
                                .with_context(|| format!("{id}: edited source"))?;
                            if value.hash != *hash {
                                for &owner in &watch.owners {
                                    changed[owner] = true;
                                }
                            }
                        }
                    }
                    CaseKind::Document => {
                        let plan = passages.get_or_insert_with(|| Passages::new(&registry));
                        let before = match &document {
                            None => document.insert(
                                plan.projection(path, &text, &mut work, &mut values)
                                    .with_context(|| format!("{id}: baseline document"))?,
                            ),
                            Some(before) => before,
                        };
                        // With only literal watches, the unchanged ordered
                        // prefix and suffix cancel. Quotes can match at a
                        // distance and a marker can span blank lines.
                        let mut project = |input: &str| {
                            plan.projection(path, input, &mut work, &mut values)
                                .with_context(|| format!("{id}: edited document"))
                        };
                        let prior;
                        let (old, after) = if before.mentions_only
                            && let Some((left, right)) = edit.paragraphs()
                        {
                            prior = project(&left)?;
                            let next = project(&right)?;
                            before
                                .check_replacement(&prior, &next)
                                .with_context(|| id.clone())?;
                            (&prior, next)
                        } else {
                            (before, project(&edit.apply())?)
                        };
                        ensure!(
                            passage_hits(&mut changed, &old.digests, &after.digests),
                            "{id}: incomplete passage projection"
                        );
                    }
                }
                propagate_edits(&graph.parents, &mut changed);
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
                    kind: case.kind,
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
