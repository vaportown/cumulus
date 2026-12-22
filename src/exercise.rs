//! Replay independent edits against registered sources and passages.
//! An ordering tie between watches can require other registered documents.

mod change;
mod probe;
use change::Change;
pub use probe::Probe;

use crate::{
    Project,
    document::{self, Extent, PassageProjection, Passages},
    json,
    policy::{EditImpact, passage_hits, propagate_edits, valid_id},
    registry::{Registry, Source, present},
    source::{File, LinePlan},
    storage::Budget,
};
use anyhow::{Context, Result, ensure};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap};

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

/// One comparison from [Project::test_cases]. The claim lists are sorted.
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
    /// Optional exact set of claims with a direct selector failure.
    #[serde(rename = "expectBroken", skip_serializing_if = "Option::is_none")]
    pub expect_broken: Option<Vec<String>>,
    /// Report failures only for cases that asked for this distinction.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub broken: Option<Vec<String>>,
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
struct CaseFields {
    #[serde(default)]
    kind: CaseKind,
    #[serde(default, deserialize_with = "present")]
    repository: Option<String>,
    path: String,
    #[serde(default, deserialize_with = "present")]
    before: Option<String>,
    #[serde(default, deserialize_with = "present")]
    after: Option<String>,
    #[serde(default, deserialize_with = "present")]
    pointer: Option<String>,
    #[serde(default, deserialize_with = "present")]
    value: Option<Value>,
    expect: Vec<String>,
    #[serde(default, rename = "expectBroken", deserialize_with = "present")]
    expect_broken: Option<Vec<String>>,
}

struct Case {
    kind: CaseKind,
    repository: Option<String>,
    path: String,
    change: Change,
    expect: Vec<String>,
    expect_broken: Option<Vec<String>>,
}

// Only static edit errors can be shown in a probe without exposing inputs.
#[derive(Debug)]
struct EditProblem(&'static str);

impl std::fmt::Display for EditProblem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

impl Case {
    fn parse(raw: Value, registry: &Registry) -> Result<Self> {
        ensure!(raw.is_object(), "expected a case object");
        ensure!(
            raw.get("kind").is_none_or(Value::is_string),
            "expected a case kind string"
        );
        let fields: CaseFields = serde_json::from_value(raw)?;
        let change = match (fields.before, fields.after, fields.pointer, fields.value) {
            (Some(before), Some(after), None, None) => Change::literal(before, after)?,
            (None, None, Some(pointer), Some(value)) => Change::field(pointer, value)?,
            _ => anyhow::bail!("choose before and after or pointer and value"),
        };
        let mut case = Self {
            kind: fields.kind,
            repository: fields.repository,
            path: fields.path,
            change,
            expect: fields.expect,
            expect_broken: fields.expect_broken,
        };
        case.expect.sort_unstable();
        for (index, id) in case.expect.iter().enumerate() {
            ensure!(registry.claims.contains_key(id), "unknown claim {id:?}");
            ensure!(
                index == 0 || id != &case.expect[index - 1],
                "duplicate claim {id}"
            );
        }
        if let Some(broken) = &mut case.expect_broken {
            ensure!(case.kind.is_source(), "expectBroken needs a source case");
            broken.sort_unstable();
            for (index, id) in broken.iter().enumerate() {
                ensure!(
                    case.expect.binary_search(id).is_ok(),
                    "expectBroken claim {id:?} must also appear in expect"
                );
                ensure!(
                    index == 0 || id != &broken[index - 1],
                    "duplicate expectBroken claim {id}"
                );
            }
        }
        Ok(case)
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

    /// Keep the boundary on both sides intact. It survives even an edit that
    /// joins or splits passages inside the region. Include a marker that
    /// selects the first passage. Changed markers need the whole document.
    fn region(&self, boundary: &str) -> Option<(String, String)> {
        let left = self
            .prefix
            .rsplit_once(boundary)
            .map_or(self.prefix, |(_, s)| s);
        let outside = &self.prefix[..self.prefix.len() - left.len()];
        let left = match document::open_marker(outside) {
            Some(marker) => {
                let start = marker.as_ptr() as usize - self.prefix.as_ptr() as usize;
                &self.prefix[start..]
            }
            None => left,
        };
        let right = self
            .suffix
            .find(boundary)
            .map_or(self.suffix, |n| &self.suffix[..n + 1]);
        // Both versions of the region are scanned, but a full scan reads only
        // the edited file. Use whichever is smaller.
        let edges = left.len() + right.len();
        if 2 * edges + self.before.len() + self.after.len()
            >= self.prefix.len() + self.after.len() + self.suffix.len()
        {
            return None;
        }
        let old = [left, self.before, right].concat();
        let next = [left, self.after, right].concat();
        let markers = document::settled_markers(&old)?;
        (document::settled_markers(&next)? == markers).then_some((old, next))
    }
}

type Target<'a> = (Option<&'a str>, &'a str);

struct Watch<'a> {
    source: &'a Source,
    owners: Vec<usize>,
}

// Compile the topological order once. Keep one state per claim (quiet,
// affected, or broken), even if thousands of paths converge on it.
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
        parsed: Option<&Value>,
        work: &mut Budget,
        values: &mut usize,
    ) -> Result<Checks<'b>> {
        let watches = &self.selectors[&target];
        let mut lines = LinePlan::default();
        for watch in watches.values() {
            lines.add(watch.source);
        }
        let mut checks = Checks {
            lines,
            cost: 0,
            values: vec![],
        };
        let mut file = File::new(Some(text.to_owned()), &checks.lines).using_json(parsed);
        for watch in watches.values() {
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

// The suite shares a base pool, and each case adds its own allowance up to
// a fixed ceiling. A longer suite of ordinary cases gets room, while a
// runaway case still stops at the ceiling.
const SUITE_WORK: usize = 2 << 30;
const CASE_WORK: usize = 16 << 20;
const MAX_WORK: usize = 8 << 30;

fn case_work(cases: usize) -> usize {
    SUITE_WORK
        .saturating_add(cases.saturating_mul(CASE_WORK))
        .min(MAX_WORK)
}

struct Checks<'a> {
    lines: LinePlan<'a>,
    cost: usize,
    values: Vec<(&'a Watch<'a>, String)>,
}

type Groups = BTreeMap<(Option<String>, String), Vec<(String, Case)>>;

// An explicit watch and a literal watch share a v1 hash tag. Document
// order matters only if an edit exchanges them without changing the local
// digest. Reuse all tested inputs and stream other documents only on a tie.
struct Documents {
    ranks: BTreeMap<String, usize>,
    inputs: HashMap<String, String>,
}

impl Documents {
    fn load(
        project: &Project,
        names: BTreeSet<String>,
        groups: &Groups,
        bytes: &mut Budget,
    ) -> Result<Self> {
        let mut inputs = HashMap::new();
        for ((repo, path), cases) in groups {
            if repo.is_none() && names.contains(path) {
                let text = project
                    .root
                    .read(path)?
                    .with_context(|| format!("{}: {path}: missing input", cases[0].0))?;
                bytes.charge(text.len() + path.len() + 128, "case inputs and results")?;
                inputs.insert(path.clone(), text);
            }
        }
        let ranks = names.into_iter().enumerate().map(|(i, k)| (k, i)).collect();
        Ok(Self { ranks, inputs })
    }

    fn order(
        &self,
        project: &Project,
        plan: &mut Passages<'_>,
        bytes: &mut Budget,
        work: &mut Budget,
    ) -> Result<Vec<crate::policy::WatchOrder>> {
        let mut order = plan.watch_order();
        for (name, rank) in &self.ranks {
            let extra;
            let input = if let Some(body) = self.inputs.get(name) {
                body
            } else {
                extra = project
                    .root
                    .read(name)?
                    .with_context(|| format!("{name}: document missing"))?;
                bytes.charge(extra.len() + name.len() + 128, "case inputs and results")?;
                &extra
            };
            plan.observe_watches(name, input, *rank, &mut order, work)?;
        }
        Ok(order)
    }
}

struct Limits {
    work: Budget,
    values: usize,
    bytes: Budget,
}

struct DocumentCases<'a> {
    project: &'a Project,
    registry: &'a Registry,
    documents: &'a Documents,
    plan: Passages<'a>,
    order: Option<Vec<crate::policy::WatchOrder>>,
}

impl DocumentCases<'_> {
    fn compare(
        &mut self,
        path: &str,
        before: &PassageProjection,
        edit: &Edit<'_>,
        parsed: Option<&Value>,
        changed: &mut [EditImpact],
        limits: &mut Limits,
    ) -> Result<()> {
        // Literal watches keep their order, so the unchanged prefix and
        // suffix cancel. A quote is unique in the baseline, so its count in
        // the region decides whether it stays unique.
        let mut project = |input: (&str, Extent), value: Option<&Value>| {
            self.plan
                .projection(path, input, value, &mut limits.work, &mut limits.values)
        };
        let prior;
        let (old, after) = if let Some(boundary) = before.boundary
            && let Some((left, right)) = edit.region(boundary)
        {
            prior = project((&left, Extent::Region), None)?;
            let next = project((&right, Extent::Region), None)?;
            self.plan.check_region(path, before, &prior, &next)?;
            (&prior, next)
        } else {
            (before, project((&edit.apply(), Extent::Document), parsed)?)
        };
        ensure!(
            passage_hits(changed, &old.digests, &after.digests),
            "incomplete passage projection"
        );
        for (i, hit) in changed.iter_mut().enumerate() {
            if hit.affected()
                || old.markers[i] == after.markers[i]
                || self.documents.ranks.len() == 1
            {
                continue;
            }
            // Local sequence equality plus different marker
            // counts implies no local quote. Any quote for
            // this claim therefore comes from another path.
            if !self.registry.claims[&self.registry.order[i]]
                .targets
                .is_empty()
            {
                *hit = EditImpact::Affected;
            } else {
                let global = match &self.order {
                    Some(index) => index,
                    None => self.order.insert(
                        self.documents
                            .order(
                                self.project,
                                &mut self.plan,
                                &mut limits.bytes,
                                &mut limits.work,
                            )
                            .context("inspect watch order")?,
                    ),
                };
                hit.observe(global[i].separates(self.documents.ranks[path]), false);
            }
        }
        Ok(())
    }
}

impl Suite {
    fn groups(
        self,
        project: &Project,
        registry: &Registry,
        graph: &Graph,
        sources_only: bool,
    ) -> Result<(Groups, BTreeSet<String>)> {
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
        Ok((groups, documents.unwrap_or_default()))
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
        let (groups, names) = suite.groups(self, &registry, &graph, sources_only)?;
        self.evaluate_groups(&registry, &graph, groups, names)
    }

    fn evaluate_groups(
        &self,
        registry: &Registry,
        graph: &Graph<'_>,
        groups: Groups,
        names: BTreeSet<String>,
    ) -> Result<Vec<CaseResult>> {
        let cases = groups.values().map(Vec::len).sum();
        let mut limits = Limits {
            work: Budget::new(case_work(cases)),
            values: 1_000_000,
            bytes: Budget::new(128 << 20),
        };
        let mut results = Vec::new();
        let mut passages = None;
        let documents = Documents::load(self, names, &groups, &mut limits.bytes)?;
        for ((repository, name), cases) in groups {
            let (repo, path) = (repository.as_deref(), name.as_str());
            let root = match repo {
                None => &self.root,
                Some(name) => self
                    .repos
                    .get(name)
                    .with_context(|| format!("bind {name} with --repo {name}=PATH"))?,
            };
            let fresh;
            let text = if repo.is_none()
                && let Some(input) = documents.inputs.get(path)
            {
                input
            } else {
                fresh = root
                    .read(path)?
                    .with_context(|| format!("{}: {path}: missing input", cases[0].0))?;
                limits
                    .bytes
                    .charge(fresh.len() + 128, "case inputs and results")?;
                &fresh
            };

            // A file such as a video script can be both a source and a
            // document. Cache the two baselines separately on first use.
            let mut sources = None;
            let mut document = None;
            let original =
                if let Some((id, _)) = cases.iter().find(|(_, case)| case.change.is_field()) {
                    Some(json::bounded(text, &mut limits.values).with_context(|| {
                        format!("{id}: {path}: invalid or oversized JSON baseline")
                    })?)
                } else {
                    None
                };
            let mut last = None;
            for (id, case) in cases {
                limits.work.charge(
                    graph.cost + text.len() + case.change.replacement_len(),
                    "case evaluation",
                )?;
                let edit = case
                    .change
                    .edit(text, original.as_ref(), &mut limits)
                    .with_context(|| format!("{id}: {path}"))?;
                let parsed = case
                    .change
                    .checked_result(&edit, &mut last, &mut limits)
                    .with_context(|| format!("{id}: {path}"))?;
                let mut changed = vec![EditImpact::Quiet; graph.parents.len()];
                match case.kind {
                    CaseKind::Source => {
                        let checks = match &sources {
                            None => sources.insert(graph.baseline(
                                registry,
                                (repo, path),
                                text,
                                original.as_ref(),
                                &mut limits.work,
                                &mut limits.values,
                            )?),
                            Some(checks) => checks,
                        };
                        let edited = edit.apply();
                        let file_bytes = edited.len();
                        let mut edit = File::new(Some(edited), &checks.lines).using_json(parsed);
                        limits.work.charge(checks.cost, "case selectors")?;
                        for (watch, hash) in &checks.values {
                            if !case.change.can_affect(
                                &watch.source.selector,
                                file_bytes,
                                &mut limits.work,
                            )? {
                                continue;
                            }
                            let value = edit
                                .select(watch.source, &mut limits.work, &mut limits.values)
                                .with_context(|| format!("{id}: edited source"))?;
                            let different = value.hash != *hash;
                            for &owner in &watch.owners {
                                changed[owner].observe(different, value.problem.is_some());
                            }
                        }
                    }
                    CaseKind::Document => {
                        let runner = passages.get_or_insert_with(|| DocumentCases {
                            project: self,
                            registry,
                            documents: &documents,
                            plan: Passages::new(registry),
                            order: None,
                        });
                        let before = match &document {
                            None => document.insert(
                                runner
                                    .plan
                                    .projection(
                                        path,
                                        (text, Extent::Document),
                                        original.as_ref(),
                                        &mut limits.work,
                                        &mut limits.values,
                                    )
                                    .with_context(|| format!("{id}: baseline document"))?,
                            ),
                            Some(before) => before,
                        };
                        runner
                            .compare(path, before, &edit, parsed, &mut changed, &mut limits)
                            .with_context(|| format!("{id}: edited document"))?;
                    }
                }
                propagate_edits(&graph.parents, &mut changed);
                let mut affected = Vec::new();
                let mut broken = case.expect_broken.as_ref().map(|_| Vec::new());
                for (name, hit) in registry.order.iter().zip(changed) {
                    if hit.affected() {
                        limits
                            .bytes
                            .charge(name.len() + 32, "case inputs and results")?;
                        affected.push(name.clone());
                    }
                    if hit == EditImpact::Broken
                        && let Some(ids) = &mut broken
                    {
                        limits
                            .bytes
                            .charge(name.len() + 32, "case inputs and results")?;
                        ids.push(name.clone());
                    }
                }
                affected.sort_unstable();
                if let Some(ids) = &mut broken {
                    ids.sort_unstable();
                }
                results.push(CaseResult {
                    id,
                    kind: case.kind,
                    repository: case.repository,
                    path: case.path,
                    passed: affected == case.expect && broken == case.expect_broken,
                    expect_broken: case.expect_broken,
                    broken,
                    expect: case.expect,
                    affected,
                });
            }
        }
        results.sort_unstable_by(|a, b| a.id.cmp(&b.id));
        Ok(results)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn case_work_grows_with_the_suite() {
        assert_eq!(case_work(0), SUITE_WORK);
        assert_eq!(case_work(1), SUITE_WORK + CASE_WORK);
        assert_eq!(case_work(384), MAX_WORK);
        assert_eq!(case_work(usize::MAX), MAX_WORK);
    }

    struct Outcome {
        region: String,
        whole: String,
        regional: bool,
        work: [usize; 2],
    }

    // Compare the region path with a scan of the whole edited document.
    fn both(path: &str, targets: &Value, text: &str, change: &Change) -> Option<Outcome> {
        let registry = Registry::parse(
            &serde_json::json!({"version":1,"documents":[path],"claims":{
                "a":{"statement":"A","review":"Read","maxAgeDays":1,"targets":targets},
                "b":{"statement":"B","review":"Read","maxAgeDays":1,"mentions":["x", "yz"]},
                "c":{"statement":"C","review":"Read","maxAgeDays":1,"mentions":["w"],
                     "targets":[{"path":path,"quote":"Q"}]}
            }})
            .to_string(),
        )
        .unwrap();
        let project = Project::open(".").unwrap();
        let documents = Documents {
            ranks: BTreeMap::from([(path.to_owned(), 0)]),
            inputs: HashMap::new(),
        };
        let mut runner = DocumentCases {
            project: &project,
            registry: &registry,
            documents: &documents,
            plan: Passages::new(&registry),
            order: None,
        };
        let mut limits = Limits {
            work: Budget::new(1 << 30),
            values: 1000,
            bytes: Budget::new(1 << 20),
        };
        let edit = change.edit(text, None, &mut limits).ok()?;
        let mut before = runner
            .plan
            .projection(
                path,
                (text, Extent::Document),
                None,
                &mut limits.work,
                &mut limits.values,
            )
            .ok()?;
        let regional = before
            .boundary
            .and_then(|boundary| edit.region(boundary))
            .is_some();
        let mut run = |before: &PassageProjection| {
            let mut changed = vec![EditImpact::Quiet; registry.order.len()];
            let start = limits.work.remaining();
            let hits = match runner.compare(path, before, &edit, None, &mut changed, &mut limits) {
                Ok(()) => changed
                    .iter()
                    .map(|hit| if hit.affected() { '1' } else { '0' })
                    .collect(),
                Err(error) => format!("{error:#}"),
            };
            (hits, start - limits.work.remaining())
        };
        let (region, local) = run(&before);
        before.boundary = None;
        let (whole, full) = run(&before);
        Some(Outcome {
            region,
            whole,
            regional,
            work: [local, full],
        })
    }

    #[test]
    fn a_small_edit_to_a_marked_document_skips_the_rest() {
        let line = "// claim[a]\nplain x\n";
        let text = format!("Q\nP\n{}end [x]\n", line.repeat(2000));
        let targets = serde_json::json!([{"path":"a.ts","quote":"P"}]);
        let change = Change::literal("[x]".into(), "[n]".into()).unwrap();
        let result = both("a.ts", &targets, &text, &change).unwrap();
        assert_eq!(
            (result.region.as_str(), result.whole.as_str()),
            ("010", "010")
        );
        assert!(result.work[0] * 100 < result.work[1], "{:?}", result.work);
    }

    #[test]
    fn a_new_fence_can_disable_a_distant_marker() {
        let text = "Q\n\nP\n\n[n]\n\nn\n\n// claim[a]\nn\n".to_owned() + &"n\n\n".repeat(50);
        let targets = serde_json::json!([{"path":"a.md","quote":"P"}]);
        let change = Change::literal("[n]".into(), "~~~".into()).unwrap();
        let result = both("a.md", &targets, &text, &change).unwrap();
        assert!(!result.regional);
        assert_eq!(
            (result.region.as_str(), result.whole.as_str()),
            ("100", "100")
        );
    }

    #[test]
    fn a_region_that_costs_more_than_the_file_is_not_used() {
        let text = format!("Q\n\nP\n\n{}[n]\n", "n ".repeat(200));
        let targets = serde_json::json!([{"path":"a.md","quote":"P"}]);
        let change = Change::literal("[n]".into(), "[m]".into()).unwrap();
        let result = both("a.md", &targets, &text, &change).unwrap();
        assert!(!result.regional);
        assert_eq!(result.work[0], result.work[1]);
    }

    #[test]
    fn an_edited_region_matches_a_whole_scan() {
        use proptest::{
            sample::select,
            test_runner::{Config, RngAlgorithm, TestCaseError, TestRng, TestRunner},
        };
        let tokens = || {
            // Weight plain text, so that quiet edits are common.
            prop_oneof![
                4 => select(vec!["n", " ", "\n", "\n\n", " \n"]),
                1 => select(vec!["x", "yz", "w", "P", "R", "☁"]),
                1 => select(vec!["\u{2028}", "\u{b}", "// watch[b]\n", "// claim[c]\n", "# watch[a,b]\n", "```\n"]),
            ]
        };
        let prose = || proptest::collection::vec(tokens(), 0..4).prop_map(|v| v.concat());
        let quotes = select(vec![
            "P", "PR", "P\nR", "P\n\nR", "P\n", "\nP", "P R", "PP", "☁", "P\n \nR",
        ]);
        let gap = select(vec![
            "\n\n",
            "\n\n",
            "\n\n",
            "\n",
            "",
            " \n",
            "\n// claim[a]\n",
            "\n// watch[b]\n \n",
        ]);
        let input = (
            (prose(), prose(), prose(), prose()),
            (gap.clone(), gap.clone(), gap),
            (quotes.clone(), quotes),
            // An edit can start or end inside a quote or next to a line break.
            select(vec!["", "", "", "P", "Q", "\n", "P\n"]),
            select(vec!["", "", "", "P", "Q", "R", "\n", "\nR"]),
            (
                prose(),
                select(vec![
                    "",
                    "",
                    "",
                    "P",
                    "Q",
                    "PQ",
                    "P\nR",
                    "\n// claim[zz]\n",
                    "\n<!-- claim[a] -->\nn",
                ]),
            ),
            select(vec!["a.md", "a.ts", "a.txt"]),
            any::<[bool; 2]>(),
        );
        let checked = std::cell::Cell::new([0; 4]);
        let mut runner = TestRunner::new_with_rng(
            Config {
                cases: 1_000,
                max_global_rejects: 50_000,
                failure_persistence: None,
                ..Config::default()
            },
            TestRng::deterministic_rng(RngAlgorithm::ChaCha),
        );
        runner
            .run(
                &input,
                |(
                    (a, b, c, d),
                    (s1, s2, s3),
                    (q1, q2),
                    open,
                    close,
                    (new, extra),
                    path,
                    [narrow, padded_start],
                )| {
                    // The marker brackets make the replaced text unique.
                    let old = format!("{open}[{b}]{close}");
                    let text = format!("Q{s1}{a}{q1}{s2}{old}{c}{s3}{q2}{d}");
                    // Plain text at one end keeps the region the cheaper scan.
                    let padding = "n\n".repeat(200);
                    let text = if padded_start {
                        format!("{padding}\n{text}")
                    } else {
                        format!("{text}\n\n{padding}")
                    };
                    let mut targets = serde_json::json!([{"path":path,"quote":q1}]);
                    if q1 != q2 {
                        let mut second = serde_json::json!({"path":path,"quote":q2});
                        if narrow && !q2.contains('\n') {
                            second["context"] = "line".into();
                        }
                        targets.as_array_mut().unwrap().push(second);
                    }
                    let Ok(change) = Change::literal(old, format!("{new}{extra}")) else {
                        return Err(TestCaseError::reject("unchanged"));
                    };
                    let result = both(path, &targets, &text, &change)
                        .filter(|result| result.regional)
                        .ok_or_else(|| TestCaseError::reject("no region"))?;
                    prop_assert_eq!(&result.region, &result.whole);
                    let mut n = checked.get();
                    n[match result.whole.as_str() {
                        "000" => 0,
                        s if s.starts_with(['0', '1']) => 1,
                        _ => 2,
                    }] += 1;
                    let marked = text.contains("\n// ") || text.contains("\n# ");
                    n[3] += usize::from(marked);
                    checked.set(n);
                    Ok(())
                },
            )
            .unwrap();
        // Quiet edits, changed passages, lost quotes, and regions of marked
        // documents must all occur.
        assert!(checked.get().iter().all(|&n| n > 30), "{:?}", checked.get());
    }
}
