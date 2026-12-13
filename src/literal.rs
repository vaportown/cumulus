//! Literal watches and folded candidate terms share a per-line matcher.
//! Keep registry order even when several terms or claims overlap.
use crate::{
    policy::{LeadingBytes, finish_matches, phrase_at, search_key, suffix_width},
    storage::Budget,
};
use aho_corasick::{AhoCorasick, AhoCorasickKind};
use anyhow::Result;
use indexmap::IndexMap;
use std::collections::HashSet;

const MAX_KEYS: usize = 2048;
const MAX_BYTES: usize = 32 * 1024;
// Bound the exact-match table separately. Adding a second phrase with the
// same ending costs a dictionary entry but no additional automaton states.
const MAX_PHRASES: usize = 16_384;
const MAX_LENGTHS: usize = 64;
const SHORT_KEY: usize = MAX_BYTES / MAX_KEYS;
const _: () = assert!(MAX_KEYS >= 256 && SHORT_KEY <= MAX_LENGTHS);

// A state inherits at most one matching suffix per key length. Keep full
// phrases when all three matcher limits fit. Otherwise each key takes up
// to SHORT_KEY bytes. A single byte has at most 256 distinct values.
fn key_width<'a>(words: impl ExactSizeIterator<Item = &'a [u8]> + Clone) -> usize {
    if words.len() > MAX_KEYS {
        let mut keys = HashSet::with_capacity(MAX_KEYS + 1);
        return suffix_width(SHORT_KEY, |width| {
            keys.clear();
            words.clone().all(|word| {
                keys.insert(search_key(word, width));
                keys.len() <= MAX_KEYS
            })
        });
    }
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

// A one- or two-byte key can match ordinary prose on nearly every byte.
// Group longer phrases by five ending bytes before trying any lengths.
// This table borrows the original text and adds no automaton states.
const FILTER_BYTES: usize = 5;

#[derive(Default)]
struct Bucket<'a> {
    lengths: IndexMap<usize, LeadingBytes>,
    filtered: IndexMap<&'a [u8], IndexMap<usize, LeadingBytes>>,
}

impl<'a> Bucket<'a> {
    fn insert(&mut self, word: &'a [u8], width: usize) {
        let lengths = if width < FILTER_BYTES && word.len() >= FILTER_BYTES {
            self.filtered
                .entry(search_key(word, FILTER_BYTES))
                .or_default()
        } else {
            &mut self.lengths
        };
        lengths.entry(word.len()).or_default().insert(word[0]);
    }

    fn candidates(
        &self,
        prefix: &[u8],
        work: &mut Budget,
    ) -> Result<impl Iterator<Item = (&usize, &LeadingBytes)> + '_> {
        let extra = if !self.filtered.is_empty() && prefix.len() >= FILTER_BYTES {
            work.charge(FILTER_BYTES, "literal filter")?;
            self.filtered.get(search_key(prefix, FILTER_BYTES))
        } else {
            None
        };
        Ok(self.lengths.iter().chain(extra.into_iter().flatten()))
    }
}

struct Index<'a> {
    matcher: AhoCorasick,
    buckets: Option<Vec<Bucket<'a>>>,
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
        let (matcher, buckets) = if width == MAX_BYTES {
            // Each match identifies the complete phrase by insertion order.
            (builder.build(words.keys()).ok()?, None)
        } else {
            let mut buckets = IndexMap::<&[u8], Bucket>::new();
            for &word in words.keys() {
                buckets
                    .entry(search_key(word, width))
                    .or_default()
                    .insert(word, width);
            }
            let matcher = builder.build(buckets.keys()).ok()?;
            (matcher, Some(buckets.into_values().collect()))
        };
        Some(Self {
            matcher,
            buckets,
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
        // Even a miss hashes the whole candidate. Never spend more on
        // lookups than one direct pass per distinct phrase on this line.
        // Direct searches and index work both draw from the shared budget.
        let mut lookup_bytes = self.phrases.len().saturating_mul(line.len() + 1);
        let mut positions = 0;
        for m in self.matcher.find_overlapping_iter(line) {
            work.charge(1, "overlapping matches")?;
            let pattern = m.pattern().as_usize();
            if let Some(buckets) = &self.buckets {
                let mut found = false;
                for (&length, starts) in buckets[pattern].candidates(&line[..m.end()], work)? {
                    work.charge(1, "literal length")?;
                    let Some(word) = phrase_at(line, m.end(), length) else {
                        continue;
                    };
                    work.charge(1, "literal first byte")?;
                    if !starts.contains(word[0]) {
                        continue;
                    }
                    let Some(remaining) = lookup_bytes.checked_sub(word.len()) else {
                        return Ok(0);
                    };
                    lookup_bytes = remaining;
                    work.charge(word.len(), "literal lookup")?;
                    if let Some(id) = self.phrases.get_index_of(word) {
                        mark(id, work)?;
                        found = true;
                    }
                }
                if !found {
                    continue;
                }
            } else {
                mark(pattern, work)?;
            }
            // Count a confirmed position once, regardless of the number
            // of lengths. A short key alone is not a confirmed match.
            if positions == self.phrases.len() {
                return Ok(0);
            }
            positions += 1;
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
                    || (indexed.len() == MAX_PHRASES && !indexed.contains_key(word.as_bytes()))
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
    fn crossing_the_key_limit_keeps_a_long_guide_within_one_line_scan() {
        // A registry with 2,099 phrases overflowed after 2,048. The last
        // 51 phrases cost 51 extra line scans on every document edit.
        let mut words = (0..2024)
            .map(|i| format!("manual/{i:04}/setup#option{i:04}"))
            .collect::<Vec<_>>();
        words.extend((0..75).map(|i| format!("translation/{i:04}/setup#option{i:04}")));
        let last = words.last().unwrap().clone();
        let line = ".".repeat(200 << 10) + &last;
        let groups = [words, vec![last.clone(), last], vec![]];
        let mut search = Literals::new(groups.iter().map(Vec::as_slice));
        let hits = search
            .matching(&line, &mut Budget::new(line.len() + 128))
            .unwrap();
        assert_eq!(hits.collect::<Vec<_>>(), [0, 1]);
        assert_eq!(search.index.as_ref().unwrap().matcher.patterns_len(), 2024);
    }

    #[test]
    fn distinct_short_terms_do_not_fall_back_to_line_scans() {
        // The full words fit the byte limit, but exceed the key limit.
        let words: Vec<_> = (0..4096).map(|i| format!("k{i:04}")).collect();
        let groups = [words, vec!["k4095".into()], vec!["k3095".into()]];
        let line = ".".repeat(2048) + "f4095 k4095";
        assert_eq!(check(&groups, &line, 4096).unwrap(), [0, 1]);
        let search = Literals::new(groups.iter().map(Vec::as_slice));
        assert_eq!(search.index.unwrap().matcher.patterns_len(), 1000);
    }

    #[test]
    fn last_byte_of_a_character_can_be_the_longest_shared_key() {
        let ending = "☁abcdefghijklm"; // 16 bytes
        let mut words: Vec<_> = (0..2047).map(|i| format!("/{i:015}")).collect();
        words.push(format!("a{ending}"));
        // U+2601 and U+3601 share the last two UTF-8 bytes.
        let second = "b㘁abcdefghijklm";
        let groups = [words, vec![second.to_owned()], vec![format!("x{ending}")]];
        let mut search = Literals::new(groups.iter().map(Vec::as_slice));
        let hits = search
            .matching(&format!("b{ending} {second}"), &mut Budget::new(512))
            .unwrap();
        assert_eq!(hits.collect::<Vec<_>>(), [1]);
        let index = search.index.unwrap();
        assert_eq!(index.matcher.patterns_len(), 2048);
        assert_eq!(index.matcher.max_pattern_len(), 15);
    }

    #[test]
    fn a_full_dictionary_keeps_the_index_and_checks_the_unindexed_tail() {
        let terms: Vec<_> = (0..super::MAX_PHRASES).map(|i| format!("#{i}.")).collect();
        let last = "#16383.";
        let groups = [
            vec!["x".repeat(super::MAX_BYTES + 1)],
            terms,
            vec!["tail".to_owned(), last.into()],
        ];
        // Far too little for a scan per term. The overlong first entry
        // and extra phrase remain searchable without a second index.
        assert_eq!(check(&groups, "#16383. tail", 2200).unwrap(), [1, 2]);
        assert_eq!(check(&groups, last, 2200).unwrap(), [1, 2]);
        assert_eq!(check(&groups, "tail", 2200).unwrap(), [2]);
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

    #[test]
    fn repeated_near_misses_bound_lookups_and_keep_late_matches() {
        let mut long = vec![format!("ab{}", "a".repeat(32_766))];
        long.extend((0..7).map(|i| format!("word-{i}")));
        let lengths = (0..64)
            .map(|i| format!("0{i}1{}", "0".repeat(510 + i)))
            .collect::<Vec<_>>();
        // The same first byte and ending survive both filters. Hashing a
        // slice on each visit exhausts 2 GiB without a single full match.
        for (terms, noise) in [(long, "a".repeat(103_000)), (lengths, "0".repeat(78_000))] {
            let first = terms[0].clone();
            let count = terms.len();
            let groups = [terms, vec![first.clone()]];
            for (line, expected) in [(noise.clone(), vec![]), (noise + &first, vec![0, 1])] {
                // Allow the indexed work and one direct pass per phrase.
                let limit = (2 * count + 4) * (line.len() + 1);
                assert_eq!(check(&groups, &line, limit).unwrap(), expected);
            }
        }
    }

    fn two_byte_endings(prefix: &str) -> Vec<String> {
        let chars = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
        (0..2048)
            .map(|i| format!("{prefix}{}{}", chars[i / 62] as char, chars[i % 62] as char))
            .collect()
    }

    #[test]
    fn short_tags_do_not_force_a_direct_scan_for_every_letter() {
        let mut words = two_byte_endings("#");
        words.push(format!("{}anchor.html", "x".repeat(2048)));
        let groups = [words, vec!["#aa".into()]];
        let noise = "readme.html ".repeat(450);
        assert!(check(&groups, &noise, 128 << 10).unwrap().is_empty());
        assert_eq!(check(&groups, &(noise + "#aa"), 128 << 10).unwrap(), [0, 1]);
    }

    #[test]
    fn unrelated_links_skip_long_phrases_with_the_same_extension() {
        let mut words = two_byte_endings("unique-id=");
        words.extend((2048..2096).map(|i| format!("{}anchor.html", "x".repeat(i))));
        let groups = [words, vec!["☁".repeat(684) + "anchor.html"]];
        // Both words of length 2,063 share a suffix with
        // the noise. Keep every leading byte for each length.
        let noise = "readme.html ".repeat(900);
        assert!(check(&groups, &noise, 256 << 10).unwrap().is_empty());
        for (group, term) in [(0, 2048), (0, 2052), (1, 0)] {
            let line = format!("{noise}{}", groups[group][term]);
            assert_eq!(check(&groups, &line, 512 << 10).unwrap(), [group]);
        }
    }

    #[test]
    fn one_byte_keys_can_reject_noise_before_probing_long_phrases() {
        let alphabet = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
        let words = (0..4096)
            .map(|i| {
                format!(
                    "{}/{}{}",
                    "manual/".repeat(16),
                    alphabet[i / 64] as char,
                    alphabet[i % 64] as char
                )
            })
            .collect::<Vec<_>>();
        let last = words[4095].clone();
        let groups = [
            words,
            vec!["X__".into()],
            vec![last.clone()],
            vec!["000__".into()],
        ];
        let mut search = Literals::new(groups.iter().map(Vec::as_slice));
        assert_eq!(search.index.as_ref().unwrap().matcher.max_pattern_len(), 1);
        // Noise exceeds the number of patterns. It must not force a
        // direct scan of all 4,096 long phrases or hide short terms.
        let noise = "x".repeat(8192);
        for (line, expected) in [
            (format!("{noise} X__"), vec![1]),
            (format!("{noise} 000__ {last}"), vec![0, 2, 3]),
            ("X__ 000__".into(), vec![1, 3]),
            (noise, vec![]),
        ] {
            let hits = search.matching(&line, &mut Budget::new(80 << 10)).unwrap();
            assert_eq!(hits.collect::<Vec<_>>(), expected);
        }
    }

    #[test]
    fn noisy_short_keys_search_each_unresolved_group_after_an_interruption() {
        let mut words = (0..4096).map(|i| format!("k{i:04}")).collect::<Vec<_>>();
        let late = words.pop().unwrap();
        let groups = [
            words,
            vec![late.clone()],
            vec!["k0012".into(), late.clone()],
        ];
        let mut search = Literals::new(groups.iter().map(Vec::as_slice));
        let line = format!("k0012 {} {late}", "k0012 ".repeat(4100));
        // This stops after the first confirmed hit. The next line must
        // start with all the flags unset and retain both owners.
        assert!(
            search
                .matching(&line, &mut Budget::new(line.len() + 24))
                .is_err()
        );
        for (text, expected) in [
            (line.as_str(), vec![0, 1, 2]),
            ("k0012", vec![0, 2]),
            ("095", vec![]),
        ] {
            let actual = search.matching(text, &mut Budget::new(1 << 20)).unwrap();
            assert_eq!(actual.collect::<Vec<_>>(), expected);
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(32))]
        #[test]
        fn adaptive_keys_match_direct_search(
            salt in any::<u32>(), count in 2049usize..3000,
            endings in prop::collection::vec("[abé⌘]{0,12}", 1..8),
            chosen in prop::collection::vec(0usize..3000, 2..12),
        ) {
            let mut groups = vec![vec![]; 35];
            let mut lines = vec![String::new(), endings.concat(), "é⌘/ab".into()];
            for i in 0..count {
                let value = (i as u32).wrapping_mul(salt | 1);
                let word = format!("{value:08x}{}{}", "a".repeat(i % 4), endings[i % endings.len()]);
                if chosen.contains(&i) {
                    lines[0].push_str(&word);
                }
                groups[i % 35].push(word.clone());
                if i % 7 == 0 {
                    groups[(i + 1) % 35].push(word);
                }
            }
            let mut search = Literals::new(groups.iter().map(Vec::as_slice));
            let index = search.index.as_ref().unwrap();
            prop_assert_eq!(index.phrases.len(), count);
            prop_assert!(index.matcher.patterns_len() <= super::MAX_KEYS);
            prop_assert!(index.matcher.max_pattern_len() <= super::SHORT_KEY);
            let width = index.matcher.max_pattern_len();
            if width < super::SHORT_KEY {
                let longer = index.phrases.keys().map(|w| &w[w.len().saturating_sub(width+1)..]).collect::<std::collections::HashSet<_>>();
                prop_assert!(longer.len() > super::MAX_KEYS);
            }
            for text in lines {
                let expected: Vec<_> = groups.iter().enumerate()
                    .filter(|(_, terms)| terms.iter().any(|s| text.contains(s)))
                    .map(|(i, _)| i).collect();
                let actual = search.matching(&text, &mut Budget::new(1 << 25)).unwrap();
                prop_assert_eq!(actual.collect::<Vec<_>>(), expected);
            }
        }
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
