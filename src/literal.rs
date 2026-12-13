//! Literal watches and folded candidate terms share a per-line matcher.
//! Keep registry order even when several terms or claims overlap.
use crate::{policy::finish_matches, storage::Budget};
use aho_corasick::{AhoCorasick, AhoCorasickKind};
use anyhow::Result;

const MAX_TERMS: usize = 2048;
const MAX_BYTES: usize = 32 * 1024;

pub(crate) struct Literals<'a> {
    index: Option<AhoCorasick>,
    // Pattern IDs address the prefix. A long term or a full index leaves
    // that term in the tail without disabling the index for everyone else.
    terms: Vec<(usize, &'a str)>,
    hits: Vec<bool>,
}

impl<'a> Literals<'a> {
    pub fn new(groups: impl Iterator<Item = &'a [String]>) -> Self {
        let mut terms = Vec::new();
        let mut tail = Vec::new();
        let mut bytes = 0;
        let mut hits = Vec::new();
        for (group, words) in groups.enumerate() {
            hits.push(false);
            for word in words {
                let term = (group, word.as_str());
                if terms.len() < MAX_TERMS && word.len() <= MAX_BYTES - bytes && !word.is_empty() {
                    bytes += word.len();
                    terms.push(term);
                } else {
                    tail.push(term);
                }
            }
        }
        let index = if terms.len() < 8 {
            None
        } else {
            AhoCorasick::builder()
                .kind(Some(AhoCorasickKind::ContiguousNFA))
                .build(terms.iter().map(|&(_, word)| word))
                .ok()
        };
        terms.extend(tail);
        Self { index, terms, hits }
    }

    pub fn matching(
        &mut self,
        line: &str,
        work: &mut Budget,
    ) -> Result<impl Iterator<Item = usize> + '_> {
        // Clearing and reading the flags both cost work, even on blank lines.
        work.charge(self.hits.len().saturating_mul(2), "literal groups")?;
        self.hits.fill(false);
        let mut complete = 0;
        if let Some(index) = &self.index {
            work.charge(line.len() + 1, "indexed search")?;
            complete = index.patterns_len();
            for (i, m) in index.find_overlapping_iter(line).enumerate() {
                work.charge(1, "overlapping matches")?;
                if i == index.patterns_len() {
                    // Repeated prefixes can generate many copies of the same
                    // hit. Check every unresolved group directly on this line.
                    complete = 0;
                    break;
                }
                self.hits[self.terms[m.pattern().as_usize()].0] = true;
            }
        }
        let pending = &self.terms[complete..];
        work.charge(pending.len(), "literal terms")?;
        finish_matches(&mut self.hits, pending, |word| {
            work.charge(line.len() + 1, "literal search")?;
            Ok::<_, anyhow::Error>(line.contains(word))
        })?;
        Ok(self
            .hits
            .iter()
            .enumerate()
            .filter_map(|(i, &hit)| hit.then_some(i)))
    }
}

#[cfg(test)]
mod tests {
    use super::{Budget, Literals};
    use proptest::prelude::*;

    fn check(groups: &[Vec<String>], line: &str, allowance: usize) -> anyhow::Result<Vec<usize>> {
        let mut search = Literals::new(groups.iter().map(Vec::as_slice));
        let mut work = Budget::new(allowance);
        Ok(search.matching(line, &mut work)?.collect())
    }

    #[test]
    fn budget_includes_repeated_matches_and_only_the_fallbacks_we_run() {
        let groups = [
            vec!["a".into()],
            vec!["tail", "b", "c", "d", "e", "f", "g"]
                .into_iter()
                .map(str::to_owned)
                .collect(),
        ];
        // Two flags cleared and read, 13 bytes plus terminator. On a repeated
        // prefix we stop after nine matches, inspect eight pending owners,
        // and check only "tail". Its hit resolves that whole group.
        let quiet = 4 + 14;
        let noisy = quiet + 9 + 8 + 14;
        for (line, allowance, expected) in [
            (".............", quiet, vec![]),
            ("aaaaaaaaatail", noisy, vec![0, 1]),
        ] {
            assert_eq!(check(&groups, line, allowance).unwrap(), expected);
            assert!(check(&groups, line, allowance - 1).is_err());
        }
    }

    #[test]
    fn a_full_dictionary_keeps_the_index_and_checks_the_unindexed_tail() {
        let terms: Vec<_> = (0..super::MAX_TERMS).map(|i| format!("#{i}.")).collect();
        let last = "#2047.";
        let groups = [
            vec!["x".repeat(super::MAX_BYTES + 1)],
            terms,
            vec!["tail".to_owned(), last.into()],
        ];
        // Far too little for a scan per term. The overlong first entry
        // and final two entries remain searchable without a second index.
        assert_eq!(check(&groups, "#2047. tail", 100).unwrap(), [1, 2]);
        assert_eq!(check(&groups, last, 100).unwrap(), [1, 2]);
        assert_eq!(check(&groups, &groups[0][0], 200_000).unwrap(), [0]);
        assert!(check(&groups, &"y".repeat(50_000), 100_000).is_err());
    }

    proptest! {
        #[test]
        fn matches_equal_one_contains_per_group(
            random in prop::collection::vec(prop::collection::vec(".{0,12}", 0..5), 0..6),
            line in ".{0,96}", small in any::<bool>(), oversized in any::<bool>(),
        ) {
            let mut groups = vec![
                vec!["a".to_owned(), "aba".into(), "a".into()],
                vec!["aba".to_owned(), "ba".into(), "☁a".into()],
                vec!["☁".to_owned(), "tail".into()],
            ];
            groups.extend(random);
            if small { groups.truncate(1); }
            let together = groups.iter().flatten().cloned().collect();
            if oversized { groups[0].insert(0, "☁".repeat(11_000)); }
            let mut index = Literals::new(groups.iter().map(Vec::as_slice));
            for text in [line, "☁ababa".into(), "a".repeat(128) + "tail", together, String::new()] {
                let expected: Vec<_> = groups.iter().enumerate()
                    .filter(|(_, terms)| terms.iter().any(|s| text.contains(s)))
                    .map(|(i, _)| i).collect();
                let actual = index.matching(&text, &mut Budget::new(1 << 25)).unwrap();
                prop_assert_eq!(actual.collect::<Vec<_>>(), expected);
            }
        }
    }
}
