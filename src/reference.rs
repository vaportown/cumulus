//! Reverse lookup for citations. A URL is an identifier supplied by an
//! author. Looking it up neither opens it nor evaluates a review.
use crate::{
    Occurrence, Project, document, policy::reference_key, registry::Claim, storage::Budget,
};
use anyhow::{Result, ensure};
use indexmap::IndexSet;
use serde::Serialize;
use std::collections::HashSet;

/// How a notice about an upstream resource should match stored citations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReferenceMode {
    /// Compare the spelling before the first literal `#`. A fragment-only
    /// reference has no resource name, so it requires an exact match.
    Resource,
    /// Require the complete spelling, including any fragment.
    Exact,
}

/// A citation in the current registry. `index` is zero-based within `sources`.
#[derive(Debug, Serialize)]
pub struct Citation {
    pub index: usize,
    pub url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repository: Option<String>,
    pub path: String,
}

/// Direct citations grouped by claim. Keep the ID once even when a long
/// identifier owns many snapshots.
#[derive(Debug, Serialize)]
pub struct References {
    pub id: String,
    pub direct: Vec<Citation>,
}

/// A reason to review a claim, including every immediate parent reached
/// from the matching citations. No review decision is implied.
#[derive(Debug, Serialize)]
pub struct ReferenceImpact {
    pub id: String,
    pub direct: Vec<Citation>,
    pub via: Vec<String>,
    pub statement: String,
    pub review: String,
    pub occurrences: Vec<Occurrence>,
}

fn citations(claim: &Claim, matches: impl Fn(&str) -> bool) -> Vec<Citation> {
    claim
        .sources
        .iter()
        .enumerate()
        .filter_map(|(index, s)| {
            let url = s.url.as_ref().filter(|url| matches(url))?;
            Some(Citation {
                index,
                url: url.clone(),
                repository: s.repository.clone(),
                path: s.path.clone(),
            })
        })
        .collect()
}

impl Project {
    /// List every annotated URL, in dependency and source order. Reads only
    /// `cumulus.json`, so the inventory also works before generating documents.
    pub fn references(&self) -> Result<Vec<References>> {
        let registry = self.registry()?;
        Ok(registry
            .order
            .iter()
            .filter_map(|id| {
                let direct = citations(&registry.claims[id], |_| true);
                (!direct.is_empty()).then(|| References {
                    id: id.clone(),
                    direct,
                })
            })
            .collect())
    }

    /// Trace an upstream reference to direct claims, dependents and passages.
    /// The registry and documents suffice. Sources, reviews, Git history and
    /// remote URLs are never read by this operation.
    pub fn referencing(&self, url: &str, mode: ReferenceMode) -> Result<Vec<ReferenceImpact>> {
        ensure!(!crate::trim(url).is_empty(), "empty source URL");
        let exact = mode == ReferenceMode::Exact;
        let wanted = reference_key(url.as_bytes(), exact);
        self.trace_citations(|stored| reference_key(stored.as_bytes(), exact) == wanted)
    }

    /// Export the union of all citation lookups in one document scan. Each
    /// claim appears once, after its parents. Keep a row for a given update
    /// when a direct URL matches or an entry in `via` was kept.
    pub fn reference_graph(&self) -> Result<Vec<ReferenceImpact>> {
        self.trace_citations(|_| true)
    }

    fn trace_citations(&self, matches: impl Fn(&str) -> bool) -> Result<Vec<ReferenceImpact>> {
        let registry = self.registry()?;
        let mut reached = HashSet::new();
        let mut rows = Vec::new();
        // Parents precede children. Keep immediate edges rather than expanding
        // all paths through a diamond, which can be exponential.
        for id in &registry.order {
            let claim = &registry.claims[id];
            let direct = citations(claim, &matches);
            let via: IndexSet<_> = claim
                .depends_on
                .iter()
                .filter(|parent| reached.contains(parent.as_str()))
                .collect();
            if direct.is_empty() && via.is_empty() {
                continue;
            }
            reached.insert(id.as_str());
            rows.push(ReferenceImpact {
                id: id.clone(),
                direct,
                via: via.into_iter().cloned().collect(),
                statement: claim.statement.clone(),
                review: claim.review.clone(),
                occurrences: Vec::new(),
            });
        }
        if !rows.is_empty() {
            let (_, mut targets) =
                document::collect(&self.root, &registry, &mut Budget::new(128 << 20))?;
            for row in &mut rows {
                row.occurrences = targets.remove(&row.id).unwrap();
            }
        }
        Ok(rows)
    }
}
