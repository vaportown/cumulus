//! Prepare explicit verdicts and check them against a fresh scan.
//! Input is never interpreted as commands, dates, or filenames.
use crate::{
    Analysis, Date, Project, json,
    policy::{Admission, Assessment, admit},
    registry::{Review, Reviews, validate_evidence},
    storage::MAX_FILE,
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeMap, io::Read};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Verdict {
    fingerprint: String,
    assessment: Assessment,
    evidence: String,
}

/// A completed, versioned set of decisions. Read it before scanning the project.
#[derive(Debug)]
pub struct ReviewBatch {
    base: String,
    decisions: BTreeMap<String, Verdict>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Submitted {
    version: u8,
    base: String,
    decisions: BTreeMap<String, Verdict>,
}

fn base(reviews: &Reviews) -> Result<String> {
    Ok(json::digest(&serde_json::to_value(reviews)?))
}

/// Bound output as well as input. Pretty printing can expand a valid file.
/// A partial document must never be issued on a validation error.
pub fn review_json(value: &impl Serialize) -> Result<Vec<u8>> {
    let mut out = serde_json::to_vec_pretty(value)?;
    out.push(b'\n');
    ensure!(out.len() as u64 <= MAX_FILE, "review output exceeds 8 MiB");
    Ok(out)
}

impl ReviewBatch {
    /// Reject duplicate keys, missing decisions, and attempts to supply review dates.
    pub fn read(input: impl Read) -> Result<Self> {
        let mut text = String::new();
        input.take(MAX_FILE + 1).read_to_string(&mut text)?;
        ensure!(text.len() as u64 <= MAX_FILE, "review input exceeds 8 MiB");
        let raw = json::registry(&text)?;
        ensure!(raw.is_object(), "expected a review batch object");
        let entries = raw["decisions"]
            .as_object()
            .context("expected decisions keyed by claim ID")?;
        ensure!(!entries.is_empty(), "supply at least one decision");
        for (id, item) in entries {
            ensure!(
                crate::policy::valid_id(id.as_bytes()),
                "invalid claim ID {id:?}"
            );
            ensure!(
                item.is_object() && item["assessment"].is_string(),
                "{id}: supply an assessment string"
            );
        }
        let batch: Submitted = serde_json::from_value(raw)?;
        ensure!(batch.version == 1, "expected review batch version 1");
        for (id, item) in &batch.decisions {
            validate_evidence(&item.evidence).with_context(|| id.clone())?;
        }
        Ok(Self {
            base: batch.base,
            decisions: batch.decisions,
        })
    }

    pub(crate) fn overlay(&self, date: Date, reviews: &mut Reviews) -> Result<()> {
        ensure!(
            self.base == base(reviews)?,
            "stored reviews changed, prepare a fresh batch"
        );
        for (id, item) in &self.decisions {
            if let Some(prior) = reviews.get(id) {
                prior.age(date).with_context(|| format!("review {id}"))?;
            }
            reviews.insert(
                id.clone(),
                Review {
                    date: date.to_string(),
                    fingerprint: item.fingerprint.clone(),
                    assessment: item.assessment,
                    evidence: item.evidence.clone(),
                },
            );
        }
        Ok(())
    }
}

impl Analysis {
    /// Produce an unsigned worksheet. No verdict or evidence is inferred.
    /// Pass an empty ID list for the pending rows of this analysis.
    pub fn prepare(&self, ids: &[String]) -> Result<Value> {
        let mut entries = BTreeMap::new();
        for id in ids {
            let row = self.row(id)?;
            ensure!(
                entries.insert(id.as_str(), row).is_none(),
                "duplicate claim {id}"
            );
        }
        if ids.is_empty() {
            entries.extend(self.pending().map(|row| (row.id.as_str(), row)));
        }
        let decisions: BTreeMap<_, _> = entries
            .into_iter()
            .map(|(id, row)| {
                (
                    id,
                    json!({
                        "fingerprint":row.fingerprint, "assessment":null, "evidence":""
                    }),
                )
            })
            .collect();
        Ok(json!({"version":1, "base":base(&self.reviews)?, "decisions":decisions}))
    }
}

impl Project {
    /// Evaluate the proposed map once, including unchanged intermediate claims.
    /// Return no changes unless all proposed decisions match the current inputs.
    pub fn record_batch(&self, date: Date, batch: ReviewBatch) -> Result<Reviews> {
        let analysis = self.evaluate(date, self.registry()?, None, Some(&batch))?;
        for (id, item) in &batch.decisions {
            let row = analysis.row(id)?;
            match admit(
                item.assessment,
                row.fingerprint == item.fingerprint,
                row.status,
            ) {
                Admission::Accept => {}
                Admission::Changed => {
                    anyhow::bail!("{id}: evidence inputs changed, prepare a fresh batch")
                }
                Admission::Blocked => anyhow::bail!(
                    "{id}: resolve failed checks and review dependencies before recording support"
                ),
            }
        }
        Ok(analysis.reviews)
    }
}
