use crate::{Analysis, document::Anchor, literal::Literals, storage::Budget};
use anyhow::Result;
use serde::Serialize;
use serde_json::Value;
use std::{collections::HashMap, ops::Range};
use unicase::UniCase;

#[derive(Serialize, Debug)]
pub struct Hit {
    pub path: String,
    pub line: usize,
    pub text: String,
    pub matches: Vec<String>,
}

fn fold(text: &str) -> String {
    UniCase::new(text).to_folded_case()
}

struct Query<'a> {
    id: &'a str,
    terms: Vec<String>,
    covered: Coverage<'a>,
}

// Keep one interval per occurrence regardless of paragraph size. Track
// the furthest end so a short nested span cannot hide a longer one.
#[derive(Default)]
struct Coverage<'a>(HashMap<&'a str, Vec<Range<usize>>>);

impl<'a> Coverage<'a> {
    fn new(spans: impl Iterator<Item = (&'a str, Range<usize>)>) -> Self {
        let mut coverage = Self::default();
        for (path, span) in spans {
            coverage.0.entry(path).or_default().push(span);
        }
        for ranges in coverage.0.values_mut() {
            ranges.sort_unstable_by_key(|r| r.start);
            let mut end = 0;
            for r in ranges {
                end = end.max(r.end);
                r.end = end;
            }
        }
        coverage
    }

    fn contains(&self, path: &str, line: usize) -> bool {
        self.0.get(path).is_some_and(|ranges| {
            let n = ranges.partition_point(|r| r.start <= line);
            n > 0 && line < ranges[n - 1].end
        })
    }
}

impl Analysis {
    pub fn find(&self, text: &str) -> Result<Vec<Hit>> {
        self.search(&[Query {
            id: text,
            terms: vec![fold(text)],
            covered: Coverage::default(),
        }])
    }

    /// Match terms outside each claim's selected starting lines (v1).
    pub fn candidates(&self) -> Result<Vec<Hit>> {
        self.term_hits(false)
    }

    /// Skip complete lines already included in this claim's fingerprints.
    /// A JSON pointer selects a string, never the entire source line.
    pub fn uncovered_candidates(&self) -> Result<Vec<Hit>> {
        self.term_hits(true)
    }

    fn term_hits(&self, full_context: bool) -> Result<Vec<Hit>> {
        let queries: Vec<_> = self
            .rows()
            .filter_map(|r| {
                let terms = r.claim["terms"].as_array()?;
                if terms.is_empty() {
                    return None;
                }
                Some(Query {
                    id: &r.id,
                    terms: terms.iter().filter_map(Value::as_str).map(fold).collect(),
                    covered: Coverage::new(r.occurrences.iter().filter_map(|t| {
                        let span = if !full_context {
                            t.line - 1..t.line
                        } else if matches!(
                            t.anchor,
                            Anchor::Quote {
                                pointer: Some(_),
                                ..
                            }
                        ) {
                            // Another string on the same physical line can
                            // contain the term and remain outside the claim.
                            return None;
                        } else {
                            self.docs[&t.path].context(t).0
                        };
                        Some((t.path.as_str(), span))
                    })),
                })
            })
            .collect();
        self.search(&queries)
    }

    fn search(&self, queries: &[Query<'_>]) -> Result<Vec<Hit>> {
        let mut hits = Vec::new();
        let mut budget = Budget::new(64 << 20);
        let mut work = Budget::new(2 << 30);
        if queries.is_empty() {
            return Ok(hits);
        }
        let empty = queries.iter().any(|q| q.terms.iter().any(String::is_empty));
        let mut terms = Literals::new(queries.iter().map(|q| q.terms.as_slice()));
        for (path, doc) in &self.docs {
            for (i, line) in doc.lines().enumerate() {
                if line.is_empty() && !empty {
                    continue;
                }
                let folded = fold(line);
                let mut matches = Vec::new();
                for group in terms.matching(&folded, &mut work)? {
                    let q = &queries[group];
                    if !q.covered.contains(path, i) {
                        budget.charge(q.id.len() + 32, "search results")?;
                        matches.push(q.id.to_owned());
                    }
                }
                if !matches.is_empty() {
                    budget.charge(path.len() + line.len() + 128, "search results")?;
                    hits.push(Hit {
                        path: path.clone(),
                        line: i + 1,
                        text: crate::trim(line).to_owned(),
                        matches,
                    });
                }
            }
        }
        Ok(hits)
    }
}

#[cfg(test)]
mod tests {
    use super::Coverage;
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn covered_lines_match_the_union_of_unsorted_ranges(
            spans in prop::collection::vec((any::<bool>(), 0usize..64, 1usize..65), 0..65)
        ) {
            let paths = ["a.md", "b.md"];
            let coverage = Coverage::new(spans.iter().map(|&(b, i, n)| (paths[b as usize], i..i+n)));
            for (file, path) in ["a.md", "b.md", "other.md"].into_iter().enumerate() {
                for line in 0..130 {
                    let expected = spans.iter().any(|&(b, i, n)| file == b as usize && (i..i+n).contains(&line));
                    prop_assert_eq!(coverage.contains(path, line), expected);
                }
            }
        }
    }
}
