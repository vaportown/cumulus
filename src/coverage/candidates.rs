//! An optional lead for content that neither side's normal gap report can
//! discover on its own. No text is serialized, including deleted prose.
use super::{Corpus, Segment};
use crate::policy::extra_candidates;
use crate::{literal::Literals, registry::Registry, storage::Budget};
use anyhow::Result;
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};
use std::ops::Range;
use unicase::UniCase;

/// The path entered or left the registry, or matches changed on a shared path.
#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "lowercase")]
pub enum CandidateChange {
    Added,
    Removed,
    Registered,
    Unregistered,
}

impl CandidateChange {
    pub fn label(self) -> &'static str {
        match self {
            Self::Added => "added",
            Self::Removed => "removed",
            Self::Registered => "registered",
            Self::Unregistered => "unregistered",
        }
    }
}

/// All unselected copies of one spelling with the same path, pointer and
/// matching term owners. Lines are one-based. We cannot tell which copy moved.
#[derive(Debug, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "camelCase")]
pub struct CoverageCandidate {
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pointer: Option<String>,
    pub previous_lines: Vec<usize>,
    pub current_lines: Vec<usize>,
    pub matches: Vec<String>,
    pub change: CandidateChange,
    /// Number of additional or missing unselected copies.
    pub count: usize,
}

// Registry order has no bearing on whether the set of matching IDs changed.
pub(super) type Terms = BTreeMap<String, Vec<String>>;

pub(super) fn terms(registry: &Registry) -> Terms {
    registry
        .claims
        .iter()
        .filter(|(_, c)| !c.terms.is_empty())
        .map(|(id, c)| {
            (
                id.clone(),
                c.terms
                    .iter()
                    .map(|t| UniCase::new(t.as_str()).to_folded_case())
                    .collect(),
            )
        })
        .collect()
}

// Search both snapshots with the same vocabulary. Changing a list of terms
// cannot turn untouched prose into a rewrite. Preserve retired terms so a
// deleted heading can be the only remaining lead.
pub(super) fn combine(mut previous: Terms, current: Terms) -> Terms {
    for (id, terms) in current {
        previous.entry(id).or_default().extend(terms);
    }
    for terms in previous.values_mut() {
        terms.sort_unstable();
        terms.dedup();
    }
    previous
}

#[derive(PartialEq, Eq, Hash)]
struct Key {
    path: String,
    pointer: Option<String>,
    text: String,
    matches: Vec<String>,
}

#[derive(Default)]
struct Copies {
    previous: Vec<usize>,
    current: Vec<usize>,
    previous_selected: usize,
    current_selected: usize,
    // A pointer occurs once per snapshot. If only part of its string
    // was selected, report the IDs that matched the remaining text.
    visible: Option<Vec<String>>,
}

/// Compare each decoded value as a unit, even if ordinary line selectors
/// start and stop inside it. Search only contiguous unselected regions
/// for the IDs to disclose. Never join words across a selected region.
#[derive(Default)]
pub(super) struct Field {
    text: String,
    free: Vec<Range<usize>>,
}

impl Field {
    pub(super) fn push(&mut self, part: &str, unselected: bool) {
        let start = self.text.len();
        self.text.push_str(part);
        if unselected {
            if let Some(previous) = self.free.last_mut()
                && previous.end == start
            {
                previous.end = self.text.len();
            } else {
                self.free.push(start..self.text.len());
            }
        }
    }
}

pub(super) struct Candidates<'a> {
    ids: Vec<&'a str>,
    phrases: Literals<'a>,
    groups: HashMap<Key, Copies>,
    memory: Budget,
    work: Budget,
}

impl<'a> Candidates<'a> {
    pub(super) fn new(terms: &'a Terms) -> Self {
        Self {
            ids: terms.keys().map(String::as_str).collect(),
            phrases: Literals::new(terms.values().map(Vec::as_slice)),
            groups: HashMap::new(),
            memory: Budget::new(64 << 20),
            work: Budget::new(2 << 30),
        }
    }

    pub(super) fn observe(&mut self, segment: &Segment<'_>, line: usize, text: &str) -> Result<()> {
        self.add(segment, line, text, None)
    }

    pub(super) fn field(&mut self, segment: &Segment<'_>, line: usize, field: Field) -> Result<()> {
        self.add(segment, line, &field.text, Some(&field.free))
    }

    fn matching(&mut self, text: &str) -> Result<Vec<String>> {
        let folded = UniCase::new(text).to_folded_case();
        let mut matches = Vec::new();
        for i in self.phrases.matching(&folded, &mut self.work)? {
            let id = self.ids[i];
            self.memory
                .charge(id.len() + 48, "coverage candidate IDs")?;
            matches.push(id.to_owned());
        }
        Ok(matches)
    }

    fn add(
        &mut self,
        segment: &Segment<'_>,
        line: usize,
        text: &str,
        free: Option<&[Range<usize>]>,
    ) -> Result<()> {
        if self.ids.is_empty() || text.trim().is_empty() {
            return Ok(());
        }
        // Leading and trailing spaces can be part of a search term.
        let matches = self.matching(text)?;
        if matches.is_empty() {
            return Ok(());
        }
        let mut visible = None;
        let selected = match free {
            None => !segment.claims.is_empty(),
            Some([]) => true,
            Some([r]) if *r == (0..text.len()) => false,
            Some(parts) => {
                let mut hits = Vec::new();
                for part in parts {
                    hits.extend(self.matching(&text[part.clone()])?);
                }
                hits.sort_unstable();
                hits.dedup();
                let covered = hits.is_empty();
                if !covered {
                    visible = Some(hits);
                }
                covered
            }
        };
        self.memory.charge(
            384 + segment.path.len() + segment.pointer.as_ref().map_or(0, String::len) + text.len(),
            "coverage candidates",
        )?;
        let key = Key {
            path: segment.path.to_owned(),
            pointer: segment.pointer.clone(),
            text: text.trim().to_owned(),
            matches,
        };
        let copies = self.groups.entry(key).or_default();
        if visible.is_some() {
            copies.visible = visible;
        }
        match (segment.before, !selected) {
            (true, true) => copies.previous.push(line),
            (true, false) => copies.previous_selected += 1,
            (false, true) => copies.current.push(line),
            (false, false) => copies.current_selected += 1,
        }
        Ok(())
    }

    pub(super) fn finish(self, old: &Corpus, new: &Corpus) -> Vec<CoverageCandidate> {
        let mut results = Vec::new();
        for (key, copies) in self.groups {
            let a = copies.previous_selected;
            let b = copies.previous.len();
            let c = copies.current_selected;
            let d = copies.current.len();
            let added = extra_candidates(a, b, c, d);
            let removed = extra_candidates(c, d, a, b);
            if added > 0 || removed > 0 {
                let change = if !old.documents.contains_key(&key.path) {
                    CandidateChange::Registered
                } else if !new.documents.contains_key(&key.path) {
                    CandidateChange::Unregistered
                } else if added > 0 {
                    CandidateChange::Added
                } else {
                    CandidateChange::Removed
                };
                results.push(CoverageCandidate {
                    count: added.max(removed),
                    change,
                    path: key.path,
                    pointer: key.pointer,
                    matches: copies.visible.unwrap_or(key.matches),
                    previous_lines: copies.previous,
                    current_lines: copies.current,
                });
            }
        }
        results.sort_unstable();
        results
    }
}

#[cfg(test)]
mod tests {
    use super::extra_candidates;
    use proptest::prelude::*;

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1024))]

        #[test]
        fn wide_total_agrees_with_the_unmatched_count(
            [a,b,c,d] in any::<[usize;4]>()
        ) {
            let old = a as u128 + b as u128;
            let new = c as u128 + d as u128;
            prop_assert_eq!(extra_candidates(a,b,c,d) as u128,
                new.saturating_sub(old).min(d.saturating_sub(b) as u128));
            prop_assert_eq!(extra_candidates(c,d,a,b) as u128,
                old.saturating_sub(new).min(b.saturating_sub(d) as u128));
        }
    }
}
