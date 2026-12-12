use crate::{Analysis, storage::Budget};
use anyhow::Result;
use serde::Serialize;
use serde_json::Value;
use std::collections::HashSet;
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
    covered: HashSet<(&'a str, usize)>,
}

impl Analysis {
    pub fn find(&self, text: &str) -> Result<Vec<Hit>> {
        self.search(&[Query {
            id: text,
            terms: vec![fold(text)],
            covered: HashSet::new(),
        }])
    }

    pub fn candidates(&self) -> Result<Vec<Hit>> {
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
                    covered: r
                        .occurrences
                        .iter()
                        .map(|t| (t.path.as_str(), t.line))
                        .collect(),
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
        let terms: usize = queries.iter().map(|q| q.terms.len()).sum();
        for (path, doc) in &self.docs {
            for (i, line) in doc.lines().enumerate() {
                let folded = fold(line);
                work.charge((folded.len() + 1).saturating_mul(terms), "term search")?;
                let mut matches = Vec::new();
                for q in queries {
                    if !q.covered.contains(&(path, i + 1))
                        && q.terms.iter().any(|t| folded.contains(t))
                    {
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
