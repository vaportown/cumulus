//! Index the findings from one report without changing its review decisions.
use crate::{Row, json, storage::Budget};
use anyhow::{Context, Result};
use indexmap::IndexMap;
use serde::Serialize;

/// One complete source definition and its positions in the selected claims.
/// Indices are zero-based within each claim's `sources` array.
#[derive(Debug, Serialize)]
pub struct SourceGroup<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repository: Option<&'a str>,
    pub path: &'a str,
    pub kind: &'static str,
    pub changed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub problem: Option<&'static str>,
    pub uses: IndexMap<&'a str, Vec<usize>>,
}

/// Group changed or broken selectors in first-encounter order. Pass rows
/// from a single analysis, after applying the desired report filter.
pub fn group_sources<'a>(rows: &[&'a Row]) -> Result<Vec<SourceGroup<'a>>> {
    let mut groups = IndexMap::new();
    // Bound both hashing and printing a long claim ID across many selectors.
    let mut names = Budget::new(32 << 20);
    for row in rows {
        for finding in &row.source_findings {
            names.charge(row.id.len(), "grouped claim names")?;
            let source = row.claim["sources"]
                .get(finding.index)
                .context("missing source index")?;
            // Use the same canonical key as the projection cache. Comparisons
            // by path or selected value alone conflate distinct assertions.
            let group = groups
                .entry(json::digest(source))
                .or_insert_with(|| SourceGroup {
                    repository: finding.repository.as_deref(),
                    path: &finding.path,
                    kind: finding.kind,
                    changed: finding.changed,
                    problem: finding.problem,
                    uses: IndexMap::new(),
                });
            group
                .uses
                .entry(row.id.as_str())
                .or_default()
                .push(finding.index);
        }
    }
    Ok(groups.into_values().collect())
}
