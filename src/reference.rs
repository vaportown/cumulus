//! Reverse lookup for citations. A URL is an identifier supplied by an
//! author. Looking it up neither opens it nor evaluates a review.
use crate::{
    Occurrence, Project, document,
    policy::reference_key,
    registry::{Claim, Registry, Source},
    storage::Budget,
};
use anyhow::{Result, ensure};
use indexmap::IndexSet;
use serde::Serialize;
use std::collections::HashSet;

#[cfg(test)]
mod tests;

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
/// URL queries return strings. A repository query returns `Option<String>`
/// because a source can have a repository but no URL.
#[derive(Debug, Serialize)]
pub struct SourceCitation<Url> {
    pub index: usize,
    pub url: Url,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repository: Option<String>,
    pub path: String,
}

/// A citation with a URL. Keep this type concrete so callers can use
/// `url: "...".into()` in a struct literal without a type annotation.
pub type Citation = SourceCitation<String>;

/// Direct citations grouped by claim. Keep the ID once even when a long
/// identifier owns many snapshots.
#[derive(Debug, Serialize)]
pub struct References {
    pub id: String,
    pub direct: Vec<Citation>,
}

/// The registry was read without examining any passages. Serializes as
/// `null` to distinguish unknown locations from a scanned empty list.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Unscanned;

/// A reason to review a claim, including every immediate parent reached
/// from the matching citations. No review decision is implied.
#[derive(Debug, Serialize)]
pub struct SourceImpact<Locations, Url = String> {
    pub id: String,
    pub direct: Vec<SourceCitation<Url>>,
    pub via: Vec<String>,
    pub statement: String,
    pub review: String,
    pub occurrences: Locations,
}

/// A URL lookup with passages. A scanned claim can have an empty list.
pub type ReferenceImpact = SourceImpact<Vec<Occurrence>>;

/// Lookup by repository includes sources without a URL.
pub type RepositoryImpact<Locations = Vec<Occurrence>> = SourceImpact<Locations, Option<String>>;

fn citations<U>(claim: &Claim, select: &impl Fn(&Source) -> Option<U>) -> Vec<SourceCitation<U>> {
    claim
        .sources
        .iter()
        .enumerate()
        .filter_map(|(index, s)| {
            let url = select(s)?;
            Some(SourceCitation {
                index,
                url,
                repository: s.repository.clone(),
                path: s.path.clone(),
            })
        })
        .collect()
}

fn matching_urls(matches: impl Fn(&str) -> bool) -> impl Fn(&Source) -> Option<String> {
    move |s| s.url.as_ref().filter(|url| matches(url)).cloned()
}

fn from_repository(name: &str) -> Result<impl Fn(&Source) -> Option<Option<String>>> {
    ensure!(
        crate::policy::valid_id(name.as_bytes()),
        "invalid repository name"
    );
    // None skips the source. Some(None) selects a source that has no URL.
    Ok(move |s: &Source| (s.repository.as_deref() == Some(name)).then(|| s.url.clone()))
}

fn match_url(url: &str, mode: ReferenceMode) -> Result<impl Fn(&str) -> bool + '_> {
    ensure!(!crate::trim(url).is_empty(), "empty source URL");
    let exact = mode == ReferenceMode::Exact;
    let wanted = reference_key(url.as_bytes(), exact);
    Ok(move |stored: &str| reference_key(stored.as_bytes(), exact) == wanted)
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
                let direct = citations(&registry.claims[id], &matching_urls(|_| true));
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
        self.trace_citations(match_url(url, mode)?)
    }

    /// Export the union of all citation lookups in one document scan. Each
    /// claim appears once, after its parents. Keep a row for a given update
    /// when a direct URL matches or an entry in `via` was kept.
    pub fn reference_graph(&self) -> Result<Vec<ReferenceImpact>> {
        self.trace_citations(|_| true)
    }

    /// Find cited claims and dependents using only `cumulus.json`.
    /// Pass `None` for the whole graph. No passage has been scanned, even
    /// when the registry lists no targets for a particular claim.
    pub fn registry_references(
        &self,
        query: Option<(&str, ReferenceMode)>,
    ) -> Result<Vec<SourceImpact<Unscanned>>> {
        let registry = self.registry()?;
        Ok(match query {
            Some((url, mode)) => trace(&registry, match_url(url, mode)?),
            None => trace(&registry, |_| true),
        })
    }

    /// Find the claims that use a checkout, including those whose sources
    /// have no URL. This reads documents but never opens the checkout.
    pub fn repository_references(&self, name: &str) -> Result<Vec<RepositoryImpact>> {
        let registry = self.registry()?;
        let rows = trace_sources(&registry, from_repository(name)?);
        self.locate(&registry, rows)
    }

    /// Plan the same repository review before building any documents.
    pub fn repository_plan(&self, name: &str) -> Result<Vec<RepositoryImpact<Unscanned>>> {
        Ok(trace_sources(&self.registry()?, from_repository(name)?))
    }

    fn trace_citations(&self, matches: impl Fn(&str) -> bool) -> Result<Vec<ReferenceImpact>> {
        let registry = self.registry()?;
        self.locate(&registry, trace(&registry, matches))
    }

    fn locate<U>(
        &self,
        registry: &Registry,
        rows: Vec<SourceImpact<Unscanned, U>>,
    ) -> Result<Vec<SourceImpact<Vec<Occurrence>, U>>> {
        if rows.is_empty() {
            return Ok(Vec::new());
        }
        let (_, mut targets) =
            document::collect(&self.root, registry, &mut Budget::new(128 << 20))?;
        Ok(rows
            .into_iter()
            .map(|row| SourceImpact {
                occurrences: targets.remove(&row.id).unwrap(),
                id: row.id,
                direct: row.direct,
                via: row.via,
                statement: row.statement,
                review: row.review,
            })
            .collect())
    }
}

fn trace(registry: &Registry, matches: impl Fn(&str) -> bool) -> Vec<SourceImpact<Unscanned>> {
    trace_sources(registry, matching_urls(matches))
}

fn trace_sources<U>(
    registry: &Registry,
    select: impl Fn(&Source) -> Option<U>,
) -> Vec<SourceImpact<Unscanned, U>> {
    let mut reached = HashSet::new();
    let mut rows = Vec::new();
    // Parents precede children. Keep immediate edges rather than expanding
    // all paths through a diamond, which can be exponential.
    for id in &registry.order {
        let claim = &registry.claims[id];
        let direct = citations(claim, &select);
        let via: IndexSet<_> = claim
            .depends_on
            .iter()
            .filter(|parent| reached.contains(parent.as_str()))
            .collect();
        if direct.is_empty() && via.is_empty() {
            continue;
        }
        reached.insert(id.as_str());
        rows.push(SourceImpact {
            id: id.clone(),
            direct,
            via: via.into_iter().cloned().collect(),
            statement: claim.statement.clone(),
            review: claim.review.clone(),
            occurrences: Unscanned,
        });
    }
    rows
}
