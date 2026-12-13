//! Literal watches and folded candidate terms share a per-line matcher.
//! Keep registry order even when several terms or claims overlap.
use crate::{policy::finish_matches, storage::Budget};
use aho_corasick::{AhoCorasick, AhoCorasickKind};
use anyhow::Result;
use indexmap::IndexMap;
use std::collections::HashSet;

const MAX_TERMS: usize = 2048;
const MAX_BYTES: usize = 32 * 1024;

// A state inherits every matching suffix. With unique phrases at most
// one suffix of each byte length can end at that state. Bound both the
// trie size and its output lists before allocating the automaton.
const MAX_LENGTHS: usize = 64;

struct Index {
    matcher: AhoCorasick,
    owners: Vec<Vec<usize>>,
    seen: Vec<bool>,
    tail_start: usize,
}

pub(crate) struct Literals<'a> {
    index: Option<Index>,
    terms: Vec<(usize, &'a str)>,
    hits: Vec<bool>,
}

impl<'a> Literals<'a> {
    pub fn new(groups: impl Iterator<Item = &'a [String]>) -> Self {
        let mut indexed = IndexMap::<&str, Vec<usize>>::new();
        let mut lengths = HashSet::new();
        let mut terms = Vec::new();
        let mut tail = Vec::new();
        let mut bytes = 0;
        let mut hits = Vec::new();
        for (group, words) in groups.enumerate() {
            hits.push(false);
            for word in words {
                let word = word.as_str();
                if !indexed.contains_key(word) {
                    if word.is_empty()
                        || indexed.len() == MAX_TERMS
                        || word.len() > MAX_BYTES - bytes
                        || (lengths.len() == MAX_LENGTHS && !lengths.contains(&word.len()))
                    {
                        // Keep the rest of the index for all other phrases.
                        tail.push((group, word));
                        continue;
                    }
                    bytes += word.len();
                    lengths.insert(word.len());
                }
                let owners = indexed.entry(word).or_default();
                if owners.last() != Some(&group) {
                    owners.push(group);
                    terms.push((group, word));
                }
            }
        }
        let index = if indexed.len() < 8 {
            None
        } else {
            AhoCorasick::builder()
                .kind(Some(AhoCorasickKind::ContiguousNFA))
                .build(indexed.keys())
                .ok()
                .map(|matcher| Index {
                    matcher,
                    seen: vec![false; indexed.len()],
                    owners: indexed.into_values().collect(),
                    tail_start: terms.len(),
                })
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
        if let Some(index) = &mut self.index {
            work.charge(line.len() + 1, "indexed search")?;
            work.charge(index.seen.len(), "literal flags")?;
            index.seen.fill(false);
            complete = index.tail_start;
            for (i, m) in index.matcher.find_overlapping_iter(line).enumerate() {
                work.charge(1, "overlapping matches")?;
                if i == index.matcher.patterns_len() {
                    // Repeated prefixes can generate many copies of the same
                    // hit. Check every unresolved group directly on this line.
                    complete = 0;
                    break;
                }
                let pattern = m.pattern().as_usize();
                if !index.seen[pattern] {
                    let owners = &index.owners[pattern];
                    work.charge(owners.len(), "literal owners")?;
                    for &id in owners {
                        self.hits[id] = true;
                    }
                    index.seen[pattern] = true;
                }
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
    fn a_shared_suffix_is_compiled_once_and_retains_each_owner() {
        // Each NFA state inherits its suffix outputs. Compiling the duplicate
        // strings separately would build millions of entries for one byte.
        let mut words = vec!["a".to_owned(); 1024];
        words.push("a".repeat(8192));
        words.extend((0..7).map(|i| format!("q{i}")));
        let groups = [
            words,
            vec!["a".to_owned(), "a".to_owned()],
            vec!["q6".into()],
        ];
        let mut index = Literals::new(groups.iter().map(Vec::as_slice));
        assert_eq!(index.index.as_ref().unwrap().matcher.patterns_len(), 9);
        for (line, expected) in [
            ("a", vec![0, 1]),
            ("q6", vec![0, 2]),
            ("aa q6", vec![0, 1, 2]),
            ("z", vec![]),
        ] {
            let hits = index.matching(line, &mut Budget::new(128)).unwrap();
            assert_eq!(hits.collect::<Vec<_>>(), expected);
        }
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
        // Two groups, eight flags, and 13 bytes plus terminator. On a repeated
        // prefix we stop after nine matches, visit one owner and eight terms,
        // and check only "tail". Its hit resolves that whole group.
        let quiet = 4 + 8 + 14;
        let noisy = quiet + 9 + 1 + 8 + 14;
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
        // and extra phrase remain searchable without a second index.
        assert_eq!(check(&groups, "#2047. tail", 2200).unwrap(), [1, 2]);
        assert_eq!(check(&groups, last, 2200).unwrap(), [1, 2]);
        assert_eq!(check(&groups, &groups[0][0], 200_000).unwrap(), [0]);
        assert!(check(&groups, &"y".repeat(50_000), 100_000).is_err());
    }

    #[test]
    fn distinct_suffix_lengths_bound_the_inherited_output_lists() {
        let groups: Vec<_> = (1..=super::MAX_LENGTHS + 2)
            .map(|n| vec!["a".repeat(n)])
            .collect();
        let mut index = Literals::new(groups.iter().map(Vec::as_slice));
        assert_eq!(
            index.index.as_ref().unwrap().matcher.patterns_len(),
            super::MAX_LENGTHS
        );
        for n in [
            1,
            super::MAX_LENGTHS,
            super::MAX_LENGTHS + 1,
            super::MAX_LENGTHS + 2,
        ] {
            let line = "a".repeat(n);
            let hits = index.matching(&line, &mut Budget::new(8192)).unwrap();
            assert_eq!(hits.collect::<Vec<_>>(), (0..n).collect::<Vec<_>>());
        }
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
