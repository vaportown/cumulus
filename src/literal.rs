//! Literal watches and folded candidate terms share a per-line matcher.
//! Keep registry order even when several terms or claims overlap.
use crate::{
    policy::{finish_matches, phrase_at, search_key},
    storage::Budget,
};
use aho_corasick::{AhoCorasick, AhoCorasickKind};
use anyhow::Result;
use indexmap::{IndexMap, IndexSet};
use std::collections::HashSet;

const MAX_TERMS: usize = 2048;
const MAX_BYTES: usize = 32 * 1024;

// A state inherits at most one matching suffix per key length. Prefer
// whole phrases. When either limit would be exceeded, use up to 16 bytes
// per phrase. Keys may start inside a Unicode character.
const MAX_LENGTHS: usize = 64;
const SHORT_KEY: usize = MAX_BYTES / MAX_TERMS;

fn key_width<'a>(words: impl Iterator<Item = &'a [u8]>) -> usize {
    let mut bytes = 0;
    let mut lengths = HashSet::new();
    for word in words {
        bytes += word.len();
        lengths.insert(word.len());
        if bytes > MAX_BYTES || lengths.len() > MAX_LENGTHS {
            return SHORT_KEY;
        }
    }
    MAX_BYTES
}

struct Index<'a> {
    matcher: AhoCorasick,
    lengths: Option<Vec<Vec<usize>>>,
    phrases: IndexMap<&'a [u8], Vec<usize>>,
    seen: Vec<bool>,
    touched: Vec<usize>,
    tail_start: usize,
}

impl<'a> Index<'a> {
    fn build(words: IndexMap<&'a [u8], Vec<usize>>, tail_start: usize) -> Option<Self> {
        if words.len() < 8 {
            return None;
        }
        let count = words.len();
        let width = key_width(words.keys().copied());
        let mut builder = AhoCorasick::builder();
        builder.kind(Some(AhoCorasickKind::ContiguousNFA));
        let (matcher, lengths) = if width == MAX_BYTES {
            // Each match identifies the complete phrase by insertion order.
            (builder.build(words.keys()).ok()?, None)
        } else {
            let mut buckets = IndexMap::<&[u8], IndexSet<usize>>::new();
            for &word in words.keys() {
                buckets
                    .entry(search_key(word, width))
                    .or_default()
                    .insert(word.len());
            }
            let matcher = builder.build(buckets.keys()).ok()?;
            let lengths = buckets
                .into_values()
                .map(|set| set.into_iter().collect())
                .collect();
            (matcher, Some(lengths))
        };
        Some(Self {
            matcher,
            lengths,
            phrases: words,
            seen: vec![false; count],
            touched: Vec::new(),
            tail_start,
        })
    }

    // Check each length once per candidate position, even if thousands
    // of URLs share an ending. Only a full phrase can resolve a group.
    // Return the first term needing a direct search.
    fn search(&mut self, line: &[u8], hits: &mut [bool], work: &mut Budget) -> Result<usize> {
        work.charge(line.len() + 1, "indexed search")?;
        for id in self.touched.drain(..) {
            self.seen[id] = false;
        }
        let mut mark = |id: usize, work: &mut Budget| -> Result<()> {
            if !self.seen[id] {
                // Charge the flag write and its eventual reset only on a hit.
                let owners = &self.phrases[id];
                work.charge(owners.len() + 2, "literal owners and flags")?;
                for &owner in owners {
                    hits[owner] = true;
                }
                self.seen[id] = true;
                self.touched.push(id);
            }
            Ok(())
        };
        for (i, m) in self.matcher.find_overlapping_iter(line).enumerate() {
            work.charge(1, "overlapping matches")?;
            if i == self.phrases.len() {
                // Charge each candidate length, but count a repeated ending
                // only once toward the cutoff for switching to direct scans.
                return Ok(0);
            }
            let pattern = m.pattern().as_usize();
            let Some(lengths) = &self.lengths else {
                mark(pattern, work)?;
                continue;
            };
            for &length in &lengths[pattern] {
                work.charge(1, "literal length")?;
                let Some(word) = phrase_at(line, m.end(), length) else {
                    continue;
                };
                work.charge(word.len(), "literal lookup")?;
                if let Some(id) = self.phrases.get_index_of(word) {
                    mark(id, work)?;
                }
            }
        }
        Ok(self.tail_start)
    }
}

pub(crate) struct Literals<'a> {
    index: Option<Index<'a>>,
    terms: Vec<(usize, &'a str)>,
    hits: Vec<bool>,
}

impl<'a> Literals<'a> {
    pub fn new(groups: impl Iterator<Item = &'a [String]>) -> Self {
        let mut indexed = IndexMap::<&[u8], Vec<usize>>::new();
        let mut terms = Vec::new();
        let mut tail = Vec::new();
        let mut hits = Vec::new();
        for (group, words) in groups.enumerate() {
            hits.push(false);
            for word in words {
                let word = word.as_str();
                if word.is_empty()
                    || word.len() > MAX_BYTES
                    || (indexed.len() == MAX_TERMS && !indexed.contains_key(word.as_bytes()))
                {
                    tail.push((group, word));
                    continue;
                }
                let owners = indexed.entry(word.as_bytes()).or_default();
                if owners.last() != Some(&group) {
                    owners.push(group);
                    terms.push((group, word));
                }
            }
        }
        let index = Index::build(indexed, terms.len());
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
        let complete = match &mut self.index {
            Some(index) => index.search(line.as_bytes(), &mut self.hits, work)?,
            None => 0,
        };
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
        // Two groups and 13 bytes plus terminator. On a repeated
        // prefix we stop after nine matches, visit one
        // owner and eight terms, and check only "tail" for its group.
        let quiet = 4 + 14;
        let noisy = quiet + 9 + 1 + 2 + 8 + 14;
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
            super::SHORT_KEY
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

    #[test]
    fn long_shared_endings_remain_searchable_with_a_fixed_work_allowance() {
        // 1,500 URLs exceed the old byte budget. They all cite the same
        // fragment in different files. One candidate is not 1,500 hits.
        let groups: Vec<Vec<_>> = (0..1500)
            .map(|i| vec![format!("https://example.org/manual/{i}/index.html#config")])
            .collect();
        let last = &groups[1499][0];
        let quiet = ".".repeat(8192);
        let mut search = Literals::new(groups.iter().map(Vec::as_slice));
        let mut work = Budget::new(64 << 10);
        let hits = search.matching(&quiet, &mut work).unwrap();
        assert_eq!(hits.count(), 0);
        let hits = search.matching(last, &mut Budget::new(128 << 10)).unwrap();
        assert_eq!(hits.collect::<Vec<_>>(), [1499]);
    }

    #[test]
    fn a_partial_ending_cannot_hide_a_later_match_or_survive_a_shorter_line() {
        // The last 16 bytes start inside the UTF-8 encoding of the cloud.
        let end = "☁abcdefghijklmno";
        let left = format!("left{end}");
        let right = format!("right{end}");
        let mut groups = vec![
            vec![left.clone(), right.clone()],
            vec![right.clone()],
            vec![left.clone(), left.clone()],
            vec![end.into()],
        ];
        groups.extend((0..8).map(|i| vec![format!("neighbor{i}")]));
        groups.push(vec!["z".repeat(super::MAX_BYTES)]);
        let mut search = Literals::new(groups.iter().map(Vec::as_slice));
        for (line, expected) in [
            (end.to_owned(), vec![3]),
            (format!("x{end}{left}"), vec![0, 2, 3]),
            (format!("{left}{right}"), vec![0, 1, 2, 3]),
            (format!("{}{}", end.repeat(100), right), vec![0, 1, 3]),
            (String::new(), vec![]),
        ] {
            let hits = search.matching(&line, &mut Budget::new(1 << 20)).unwrap();
            assert_eq!(hits.collect::<Vec<_>>(), expected);
        }
    }

    #[test]
    fn only_a_confirmed_phrase_can_reach_a_claim() {
        let mut groups: Vec<_> = (0..16)
            .map(|i| vec![format!("chapter{i:02}/shared-ending.txt")])
            .collect();
        groups[0].push("z".repeat(super::MAX_BYTES));
        let negative = "chapter00/shared-ending.tx";
        let line = format!("{negative}X/shared-ending.txt");
        assert!(check(&groups, &line, 32 + line.len() + 1).is_err());
        assert_eq!(check(&groups, &line, 4096).unwrap().len(), 0);
    }

    #[test]
    fn repeated_endings_do_not_force_a_direct_scan_when_full_terms_fit() {
        let groups: Vec<_> = (0..512)
            .map(|i| vec![format!("entry{i:03}/reference.html#run")])
            .collect();
        let line = ".".repeat(8192) + "/reference.html#run /reference.html#run";
        assert!(check(&groups, &line, 16 << 10).unwrap().is_empty());
    }

    #[test]
    fn repeated_ending_crosses_the_index_limit_without_rescanning_every_url() {
        // One extra 28-byte word crosses the 32 KiB limit. Two unrelated
        // links with that same ending used to trigger 1,171 direct scans.
        for count in [1170, 1171] {
            let groups: Vec<_> = (0..count)
                .map(|i| vec![format!("entry{i:04}/reference.html#run")])
                .collect();
            let line = ".".repeat(1000) + "/reference.html#run /reference.html#run";
            assert!(check(&groups, &line, 4096).unwrap().is_empty());
            let line = format!("{} {}", groups[7][0], groups[count - 1][0]);
            assert_eq!(check(&groups, &line, 4096).unwrap(), [7, count - 1]);
        }
    }

    #[test]
    fn one_ending_can_have_many_possible_lengths() {
        let words: Vec<_> = (0..900)
            .map(|i| format!("{i:03}{}/reference.html#run", "a".repeat(i % 32)))
            .collect();
        let line = " [a](other/reference.html#run)".repeat(30);
        let group = [words];
        assert!(check(&group, &line, 64 << 10).unwrap().is_empty());
        let last = format!("{} {}", line, group[0][899]);
        assert_eq!(check(&group, &last, 64 << 10).unwrap(), [0]);
        assert!(check(&group, &line, 1024).is_err());
    }

    #[test]
    fn a_full_match_does_not_rehash_the_same_long_word() {
        let mut words = vec!["a".repeat(8192)];
        words.extend((0..1800).map(|i| format!("key:{i:04}")));
        let groups = [words];
        assert_eq!(check(&groups, &"a".repeat(10100), 32 << 10).unwrap(), [0]);
    }

    proptest! {
        #[test]
        fn suffix_candidates_match_independent_searches_after_every_reset(
            prefixes in prop::collection::vec("[abcé☁]{0,28}", 8..30),
            endings in prop::collection::vec("[abcé☁]{16,24}", 1..5),
            order in prop::collection::vec(0usize..48, 3..40),
            cut in 0usize..500,
        ) {
            let mut groups = vec![vec![]; 9];
            groups[0].push("z".repeat(super::MAX_BYTES));
            let mut words = vec![];
            for (i, prefix) in prefixes.iter().enumerate() {
                let word = format!("{prefix}{}", endings[i % endings.len()]);
                groups[i % 9].push(word.clone());
                groups[(i * 5) % 9].push(word.clone());
                words.push(word);
            }
            let line: String = order.iter().map(|i|words[i%words.len()].as_str()).collect();
            let mut search = Literals::new(groups.iter().map(Vec::as_slice));
            let _ = search.matching(&line, &mut Budget::new(cut));
            for text in [line, endings.concat(), words.concat(), "unrelated".into()] {
                let expected: Vec<_> = groups.iter().enumerate()
                    .filter(|(_, terms)| terms.iter().any(|s| text.contains(s)))
                    .map(|(i, _)| i).collect();
                let actual = search.matching(&text, &mut Budget::new(1 << 25)).unwrap();
                prop_assert_eq!(actual.collect::<Vec<_>>(), expected);
            }
        }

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
