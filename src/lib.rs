//! Locate passages whose sources or recorded reviews need attention.
//!
//! [Project] reads a local registry and its declared inputs. Supply a date for
//! repeatable evaluations, or call [Project::scan] for today's UTC date.
//! A passing result covers configured checks, not the truth of an assertion.

mod batch;
mod chunk;
mod coverage;
mod document;
mod exercise;
mod group;
mod history;
mod json;
mod literal;
mod policy;
mod reference;
mod registry;
mod search;
mod source;
pub mod spec;
mod storage;

use anyhow::{Context, Result, ensure};
use document::Documents;
use indexmap::IndexMap;
use json::Canonical;
use policy::{Decision, Evidence, Impact, valid_id};
use registry::{Registry, Reviews};
use serde::Serialize;
use serde_json::Value;
use source::{Base, Sources};
use std::{collections::BTreeMap, path::Path};
use storage::{Budget, Root};
pub use time::Date;
use time::OffsetDateTime;

pub use batch::{ReviewBatch, review_json};
pub use chunk::Chunk;
pub use coverage::{
    CandidateChange, CoverageCandidate, CoverageExclusion, CoverageGap, CoverageLocation,
    CoverageReport,
};
pub use document::{Anchor, Occurrence};
pub use exercise::{CaseKind, CaseResult, Probe};
pub use group::{SourceGroup, group_sources};
pub use history::read_revision;
pub use policy::{Assessment, Status};
pub use reference::{
    Citation, ReferenceImpact, ReferenceMode, References, RepositoryImpact, SourceCitation,
    SourceImpact, Unscanned,
};
pub use registry::{QuoteContext, Review};
pub use search::Hit;

// Storage normalizes CRLF and CR before documents are split. The same
// alphabet also rejects line breaks in registry strings decoded from JSON.
const LINE_ENDS: [char; 10] = [
    '\n', '\r', '\x0b', '\x0c', '\x1c', '\x1d', '\x1e', '\u{85}', '\u{2028}', '\u{2029}',
];

pub struct Project {
    root: Root,
    repos: BTreeMap<String, Root>,
    require_reviews: bool,
    coverage_candidates: bool,
}

#[derive(Clone, Copy, Debug)]
pub enum Comparison<'a> {
    /// Evaluate current files and evidence.
    Current,
    /// Show all selected changes, even those reviewed since the base.
    Affected {
        since: &'a str,
        repository: Option<&'a str>,
    },
    /// Allow a matching, unexpired supporting review to resolve a change.
    Check {
        since: &'a str,
        repository: Option<&'a str>,
    },
}

/// Why a claim appears in a report. A claim can have several triggers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ReviewTrigger {
    SourceChanged,
    SourceProblem,
    Dependency,
    MissingPassage,
    FirstReview,
    EvidenceChanged,
    Expired,
    Unsupported,
}

/// Check a claim ID without reading a registry.
pub fn valid_claim_id(id: &str) -> bool {
    valid_id(id.as_bytes())
}

/// One directly changed or broken source. The zero-based index addresses
/// the entry in the claim's `sources` array at this registry revision.
/// Keep selected file contents and local checkout paths out of reports.
#[derive(Serialize, Debug)]
pub struct SourceFinding {
    pub index: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repository: Option<String>,
    pub path: String,
    pub kind: &'static str,
    pub changed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub problem: Option<&'static str>,
}

#[derive(Serialize, Debug)]
pub struct Row {
    pub id: String,
    pub status: Status,
    pub reasons: Vec<String>,
    /// Direct source findings in registry order. Available to Rust callers
    /// and the CLI's `--selectors` report. Ordinary JSON rows stay compatible.
    #[serde(skip)]
    pub source_findings: Vec<SourceFinding>,
    pub fingerprint: String,
    pub assessment: Option<Assessment>,
    pub occurrences: Vec<Occurrence>,
    #[serde(flatten)]
    pub claim: Value,
    #[serde(skip)]
    dependency_pending: bool,
    #[serde(skip)]
    dependency_changed: bool,
    #[serde(skip)]
    missing_passage: bool,
    #[serde(skip)]
    evidence: Evidence,
    #[serde(skip)]
    affected: bool,
    #[serde(skip)]
    source_failures: usize,
    #[serde(skip)]
    source_changes: std::ops::Range<usize>,
}

impl Row {
    /// Return each trigger once, even if several selectors changed. This
    /// includes changed inputs already resolved by a supporting review.
    pub fn review_triggers(&self) -> impl Iterator<Item = ReviewTrigger> {
        use ReviewTrigger::*;
        [
            self.source_findings
                .iter()
                .any(|hit| hit.changed)
                .then_some(SourceChanged),
            (self.source_failures > 0).then_some(SourceProblem),
            (self.dependency_changed || self.dependency_pending).then_some(Dependency),
            self.missing_passage.then_some(MissingPassage),
            match self.evidence {
                Evidence::FirstDue => Some(FirstReview),
                Evidence::Invalidated => Some(EvidenceChanged),
                Evidence::Current { expired: true, .. } => Some(Expired),
                _ => None,
            },
            matches!(
                self.assessment,
                Some(Assessment::Contradicted | Assessment::Inconclusive)
            )
            .then_some(Unsupported),
        ]
        .into_iter()
        .flatten()
    }

    /// Whether the reason at this position comes from a direct selector.
    /// A missing passage can fall between source failures and changes.
    pub fn is_source_reason(&self, index: usize) -> bool {
        index < self.source_failures || self.source_changes.contains(&index)
    }
}

pub struct Analysis {
    rows: IndexMap<String, Row>,
    docs: Documents,
    reviews: Reviews,
    date: Date,
}

impl Analysis {
    pub fn rows(&self) -> impl ExactSizeIterator<Item = &Row> {
        self.rows.values()
    }

    pub fn row(&self, id: &str) -> Result<&Row> {
        self.rows
            .get(id)
            .with_context(|| format!("unknown claim {id:?}"))
    }

    pub fn pending(&self) -> impl Iterator<Item = &Row> {
        self.rows().filter(|row| row.status != Status::Ok)
    }

    /// Claims whose selected inputs changed, and their transitive dependents.
    /// Includes newly broken selectors and resolved reviews. An analysis
    /// without a comparison has no changes, even when reviews are overdue.
    pub fn changes(&self) -> impl Iterator<Item = &Row> {
        self.rows().filter(|row| row.affected)
    }

    /// Return an updated review map for inspection. No files are changed.
    pub fn record(
        &self,
        id: &str,
        assessment: Assessment,
        evidence: &str,
    ) -> Result<BTreeMap<String, Review>> {
        let row = self.row(id)?;
        registry::validate_evidence(evidence)?;
        if assessment == Assessment::Supported {
            ensure!(
                row.status != Status::Failed,
                "resolve failed source checks before recording support"
            );
            ensure!(
                !row.dependency_pending,
                "review dependencies before recording support"
            );
        }
        let mut records = self.reviews.clone();
        records.insert(
            id.to_owned(),
            Review {
                date: self.date.to_string(),
                fingerprint: row.fingerprint.clone(),
                assessment,
                evidence: evidence.to_owned(),
            },
        );
        Ok(records)
    }
}

const BINDING_USAGE: &str = "use --repo NAME=PATH once per repository";

fn check_binding(name: &str, path: &Path, duplicate: bool) -> Result<()> {
    ensure!(
        valid_id(name.as_bytes()) && !duplicate && !path.as_os_str().is_empty(),
        BINDING_USAGE
    );
    Ok(())
}

/// Parse repeated `NAME=PATH` options without touching the filesystem.
/// Query-only callers can validate shared options without opening checkouts.
pub fn repository_bindings<'a>(
    args: impl IntoIterator<Item = &'a str>,
) -> Result<BTreeMap<&'a str, &'a Path>> {
    let mut paths = BTreeMap::new();
    for arg in args {
        let (name, path) = arg.split_once('=').context(BINDING_USAGE)?;
        let path = Path::new(path);
        check_binding(name, path, paths.contains_key(name))?;
        paths.insert(name, path);
    }
    Ok(paths)
}

impl Project {
    pub fn open(root: impl AsRef<Path>) -> Result<Self> {
        Ok(Self {
            root: Root::open(root.as_ref())?,
            repos: BTreeMap::new(),
            require_reviews: false,
            coverage_candidates: false,
        })
    }

    /// Evaluate UTF-8 files supplied by a caller without creating a checkout.
    /// The map must include `cumulus.json`. Git document patterns need a checkout.
    pub fn from_files(files: BTreeMap<String, String>) -> Result<Self> {
        for (path, body) in &files {
            storage::validate_path(path)?;
            ensure!(
                body.len() as u64 <= storage::MAX_FILE,
                "{path}: file over 8 MiB"
            );
        }
        Ok(Self {
            root: Root::Memory(files),
            repos: BTreeMap::new(),
            require_reviews: false,
            coverage_candidates: false,
        })
    }

    /// Require a recorded assessment even for claims without a deadline.
    /// The default interval is 30 UTC days. This does not change fingerprints.
    #[must_use]
    pub fn require_reviews(mut self, required: bool) -> Self {
        self.require_reviews = required;
        self
    }

    pub fn bind(&mut self, name: &str, path: impl AsRef<Path>) -> Result<()> {
        check_binding(name, path.as_ref(), self.repos.contains_key(name))?;
        self.repos
            .insert(name.to_owned(), Root::open(path.as_ref())?);
        Ok(())
    }

    fn registry(&self) -> Result<Registry> {
        let text = self
            .root
            .read("cumulus.json")?
            .context("add cumulus.json in this directory or run cumulus demo")?;
        Registry::parse(&text).context("cumulus.json")
    }

    pub fn scan(&self) -> Result<Analysis> {
        self.analyze(OffsetDateTime::now_utc().date(), Comparison::Current)
    }

    /// Compare local sources against an in-memory snapshot. Missing paths
    /// represent files that did not exist at the supplied revision.
    pub fn affected_by_files(
        &self,
        date: Date,
        files: BTreeMap<String, String>,
    ) -> Result<Analysis> {
        let mut remaining = Budget::new(128 << 20);
        let mut previous = BTreeMap::new();
        for (path, body) in files {
            storage::validate_path(&path)?;
            ensure!(
                body.len() as u64 <= storage::MAX_FILE,
                "{path}: base over 8 MiB"
            );
            remaining.charge(body.len() + path.len() + 128, "base sources")?;
            previous.insert(path, storage::normalize(body));
        }
        self.evaluate(
            date,
            self.registry()?,
            Some(Base {
                name: None,
                files: previous,
                gate: false,
            }),
            None,
        )
    }

    pub fn analyze(&self, date: Date, comparison: Comparison<'_>) -> Result<Analysis> {
        let registry = self.registry()?;
        let base = match comparison {
            Comparison::Current => None,
            Comparison::Affected { since, repository }
            | Comparison::Check { since, repository } => {
                let root = match repository {
                    None => &self.root,
                    Some(name) => self
                        .repos
                        .get(name)
                        .context("bind the selected repository with --repo")?,
                };
                let paths: Vec<_> = registry
                    .claims
                    .values()
                    .flat_map(|c| &c.sources)
                    .filter(|s| s.repository.as_deref() == repository)
                    .map(|s| s.path.as_str())
                    .collect();
                ensure!(
                    repository.is_none() || !paths.is_empty(),
                    "no sources use the selected repository"
                );
                Some(Base {
                    name: repository,
                    files: read_revision(root.path()?, since, &paths)?,
                    gate: matches!(comparison, Comparison::Check { .. }),
                })
            }
        };
        self.evaluate(date, registry, base, None)
    }

    fn evaluate(
        &self,
        date: Date,
        registry: Registry,
        base: Option<Base<'_>>,
        batch: Option<&ReviewBatch>,
    ) -> Result<Analysis> {
        let mut reviews = self
            .root
            .read("cumulus.reviews.json")?
            .map(|s| registry::reviews(&s))
            .transpose()
            .context("cumulus.reviews.json")?
            .unwrap_or_default();
        if let Some(batch) = batch {
            batch.overlay(date, &mut reviews)?;
        }
        for id in reviews.keys() {
            ensure!(
                registry.claims.contains_key(id),
                "review for unknown claim {id}"
            );
        }
        let mut budget = Budget::new(128 << 20);
        let (docs, mut targets) = document::collect(&self.root, &registry, &mut budget)?;
        let gate = base.as_ref().is_some_and(|b| b.gate);
        let plans = source::line_plans(&registry);
        let mut sources = Sources::new(&self.root, &self.repos, base, &plans);
        let mut rows: IndexMap<String, Row> = IndexMap::new();
        for id in &registry.order {
            let claim = &registry.claims[id];
            let mut failures = Vec::new();
            let mut changes = Vec::new();
            let mut impact = Impact::default();
            let mut inputs = BTreeMap::new();
            let mut source_findings = Vec::new();
            for (index, source) in claim.sources.iter().enumerate() {
                let projection = sources
                    .select(source, &mut budget)
                    .with_context(|| id.clone())?;
                inputs.insert(source.key.as_str(), projection.hash);
                impact.changed |= projection.changed;
                if projection.changed || projection.problem.is_some() {
                    source_findings.push(SourceFinding {
                        index,
                        repository: source.repository.clone(),
                        path: source.path.clone(),
                        kind: source.kind(),
                        changed: projection.changed,
                        problem: projection.problem,
                    });
                }
                if let Some(problem) = projection.problem {
                    failures.push(format!("{} {problem}", source.location()));
                } else if projection.changed {
                    changes.push(format!("{} changed", source.location()));
                }
            }
            let mut dependencies = Vec::new();
            let source_failures = failures.len();
            let changed_sources = changes.len();
            let mut dependency_changed = false;
            for parent in &claim.depends_on {
                let row = &rows[parent];
                dependency_changed |= row.affected;
                inputs.insert(parent, row.fingerprint.clone());
                impact.include(Decision {
                    status: row.status,
                    affected: row.affected,
                });
                if row.status != Status::Ok {
                    dependencies.push(format!("review {parent}"));
                } else if row.affected {
                    changes.push(format!("dependency {parent} changed"));
                }
            }
            let occurrences = targets.remove(id).unwrap();
            let missing_passage = occurrences.is_empty() && !registry.parents.contains(id);
            if missing_passage {
                failures.push("no occurrences".to_owned());
            }
            let mut hash = Canonical::default();
            hash.raw("[");
            hash.value(&claim.raw);
            hash.raw(", ");
            hash.value(&serde_json::to_value(inputs)?);
            hash.raw(", [");
            for (i, target) in occurrences.iter().enumerate() {
                if i != 0 {
                    hash.raw(", ");
                }
                docs[&target.path].hash_context(target, &mut hash);
            }
            hash.raw("]]");
            let fingerprint = hash.finish();
            let record = if let Some(review) = reviews.get(id) {
                let age = review.age(date).with_context(|| format!("review {id}"))?;
                Some((review.assessment, review.fingerprint == fingerprint, age))
            } else {
                None
            };
            let interval = claim
                .max_age_days
                .or((self.require_reviews || batch.is_some()).then_some(30));
            let evidence = Evidence::classify(record, interval);
            let decision = evidence.decide(!failures.is_empty(), impact, gate);
            let mut reasons = failures;
            let mut source_changes = reasons.len()..reasons.len();
            if evidence.show_change(gate) {
                source_changes.end += changed_sources;
                reasons.extend(changes);
            }
            reasons.extend(dependencies);
            let mut assessment = None;
            match evidence {
                Evidence::Optional => {}
                Evidence::FirstDue => reasons.push("first review due".to_owned()),
                Evidence::Invalidated => reasons.push("evidence inputs changed".to_owned()),
                Evidence::Current {
                    assessment: opinion,
                    expired,
                } => {
                    assessment = Some(opinion);
                    match opinion {
                        Assessment::Supported => {}
                        Assessment::Contradicted => reasons.push("contradicted".to_owned()),
                        Assessment::Inconclusive => reasons.push("inconclusive".to_owned()),
                    }
                    if expired {
                        reasons.push("review due".to_owned());
                    }
                }
            }
            rows.insert(
                id.clone(),
                Row {
                    id: id.clone(),
                    status: decision.status,
                    reasons,
                    source_findings,
                    fingerprint,
                    assessment,
                    occurrences,
                    claim: claim.raw.clone(),
                    dependency_pending: impact.pending,
                    dependency_changed,
                    missing_passage,
                    evidence,
                    affected: decision.affected,
                    source_failures,
                    source_changes,
                },
            );
        }
        Ok(Analysis {
            rows,
            docs,
            reviews,
            date,
        })
    }
}

/// Replay the removal of a Linux build entirely in memory.
pub fn demo() -> Result<Analysis> {
    let project = Project::from_files(BTreeMap::from([
        (
            "README.md".into(),
            "<!-- claim[cli.platforms] -->\nThe CLI runs on macOS and Linux.".into(),
        ),
        (
            "install.md".into(),
            "# Install\n\n<!-- claim[cli.platforms] -->\nDownload the Linux build.".into(),
        ),
        ("platforms.json".into(), r#"{"os":["macOS"]}"#.into()),
        (
            "cumulus.json".into(),
            r#"{
          "version":1, "documents":["README.md","install.md"],
          "claims":{"cli.platforms":{
            "statement":"The CLI ships for Linux.",
            "sources":[{"path":"platforms.json","pointer":"/os"}],
            "review":"Check the release targets."
          }}
        }"#
            .into(),
        ),
    ]))?;
    let files = BTreeMap::from([(
        "platforms.json".to_owned(),
        r#"{"os":["macOS","Linux"]}"#.to_owned(),
    )]);
    project.affected_by_files(OffsetDateTime::now_utc().date(), files)
}

fn trim(s: &str) -> &str {
    s.trim_matches(|c: char| c.is_whitespace() || matches!(c, '\x1c'..='\x1f'))
}

#[cfg(test)]
mod properties;
