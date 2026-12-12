//! Review-aware passages for local retrieval. Each occurrence keeps its
//! current location. Repeated text can share a key without losing attribution.
use crate::{Analysis, Anchor, Assessment, Status, json, storage::Budget};
use anyhow::Result;
use serde::Serialize;

#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Chunk<'a> {
    pub version: u8,
    pub key: String,
    pub claim: &'a str,
    pub path: &'a str,
    pub line: usize,
    pub start_line: usize,
    pub end_line: usize,
    #[serde(flatten)]
    pub anchor: &'a Anchor,
    pub text: &'a str,
    pub status: Status,
    pub assessment: Option<Assessment>,
    pub fingerprint: &'a str,
}

impl Analysis {
    /// Return the text used for each passage fingerprint. A key identifies
    /// equal content in one claim and document. It deliberately omits line
    /// numbers, source values, and evidence. Retain all occurrence locations.
    pub fn chunks(&self, claim: Option<&str>) -> Result<Vec<Chunk<'_>>> {
        if let Some(id) = claim {
            self.row(id)?;
        }
        let mut chunks = Vec::new();
        let mut output = Budget::new(256 << 20);
        for row in self
            .rows()
            .filter(|row| claim.is_none_or(|id| id == row.id))
        {
            for occurrence in &row.occurrences {
                let path = &occurrence.path;
                let (range, text) = self.docs[path].context(occurrence);
                output.charge(
                    512 + path.len() + row.id.len() + text.len(),
                    "passage export",
                )?;
                let key = json::digest(&serde_json::json!([
                    "cumulus.chunk/1",
                    row.id,
                    path,
                    occurrence.anchor,
                    text
                ]));
                chunks.push(Chunk {
                    version: 1,
                    key,
                    claim: &row.id,
                    path,
                    line: occurrence.line,
                    start_line: range.start + 1,
                    end_line: range.end,
                    anchor: &occurrence.anchor,
                    text,
                    status: row.status,
                    assessment: row.assessment,
                    fingerprint: &row.fingerprint,
                });
            }
        }
        Ok(chunks)
    }
}
