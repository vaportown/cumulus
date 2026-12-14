//! Review decisions. This module also compiles on its own under Kani.

// Resolve from either the library or the standalone proof crate.
#[path = "policy/coverage.rs"]
pub(crate) mod coverage;
#[path = "policy/move_pair.rs"]
pub(crate) mod move_pair;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(kani), derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(not(kani), serde(rename_all = "lowercase"))]
pub enum Assessment {
    Supported,
    Contradicted,
    Inconclusive,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(kani), derive(serde::Serialize))]
#[cfg_attr(not(kani), serde(rename_all = "lowercase"))]
pub enum Status {
    Ok,
    Review,
    Failed,
}

/// A passing review resolves this claim only. Keep source reachability
/// distinct from the decision, including on paths through approved claims.
#[derive(Default, Clone, Copy)]
pub(crate) struct Impact {
    pub changed: bool,
    pub pending: bool,
}

impl Impact {
    pub fn include(&mut self, parent: Decision) {
        self.changed |= parent.affected;
        self.pending |= parent.status != Status::Ok;
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Decision {
    pub status: Status,
    pub affected: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Evidence {
    Optional,
    FirstDue,
    Invalidated,
    Current {
        assessment: Assessment,
        expired: bool,
    },
}

impl Evidence {
    pub(crate) fn classify(record: Option<(Assessment, bool, u64)>, interval: Option<u64>) -> Self {
        match record {
            None if interval.is_some() => Self::FirstDue,
            None => Self::Optional,
            Some((_, false, _)) => Self::Invalidated,
            Some((assessment, true, age)) => Self::Current {
                assessment,
                expired: age >= interval.unwrap_or(30),
            },
        }
    }

    pub(crate) fn supported(self) -> bool {
        self == Self::Current {
            assessment: Assessment::Supported,
            expired: false,
        }
    }

    // Historical reports show every difference. A CI check can close a
    // difference only with matching, in-date support for the current inputs.
    pub(crate) fn show_change(self, gate: bool) -> bool {
        !gate || !self.supported()
    }

    pub(crate) fn decide(self, failed: bool, impact: Impact, gate: bool) -> Decision {
        let status = if failed {
            Status::Failed
        } else if impact.pending
            || (impact.changed && self.show_change(gate))
            || (self != Self::Optional && !self.supported())
        {
            Status::Review
        } else {
            Status::Ok
        };
        Decision {
            status,
            affected: impact.changed,
        }
    }
}

/// Decide a submitted assessment after evaluating the complete proposed
/// map, including failed checks and ancestors omitted from the submission.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Admission {
    Accept,
    Changed,
    Blocked,
}

pub(crate) fn admit(verdict: Assessment, matches: bool, status: Status) -> Admission {
    if !matches {
        Admission::Changed
    } else if verdict == Assessment::Supported && status != Status::Ok {
        Admission::Blocked
    } else {
        Admission::Accept
    }
}

/// A key may start inside a UTF-8 character. Compare the whole phrase
/// ending at the match position before decoding or reporting any hit.
pub(crate) fn search_key(word: &[u8], key_bytes: usize) -> &[u8] {
    &word[word.len().saturating_sub(key_bytes)..]
}

/// Find the longest usable suffix. One byte always fits the key limit.
/// Equal endings remain equal when shortened, so a narrower width cannot
/// need more keys. Check the widest choice first for shared URL endings.
pub(crate) fn suffix_width(max: usize, mut fits: impl FnMut(usize) -> bool) -> usize {
    assert!(max > 0);
    if fits(max) {
        return max;
    }
    let (mut yes, mut no) = (1, max);
    while no - yes > 1 {
        let mid = yes + (no - yes) / 2;
        if fits(mid) {
            yes = mid;
        } else {
            no = mid;
        }
    }
    yes
}

/// Leading bytes of phrases with one length and ending. Testing a bit
/// rejects a mismatched candidate before hashing a long slice of text.
#[derive(Default)]
pub(crate) struct LeadingBytes([u64; 4]);

impl LeadingBytes {
    pub fn insert(&mut self, byte: u8) {
        self.0[usize::from(byte / 64)] |= 1 << (byte % 64);
    }

    pub fn contains(&self, byte: u8) -> bool {
        self.0[usize::from(byte / 64)] & (1 << (byte % 64)) != 0
    }
}

pub(crate) fn phrase_at(line: &[u8], end: usize, length: usize) -> Option<&[u8]> {
    line.get(end.checked_sub(length)?..end)
}

/// Complete a partial literal search. A hit covers only its own group.
/// If the index was interrupted, the caller passes every term again.
pub(crate) fn finish_matches<T: Copy, E>(
    hits: &mut [bool],
    terms: &[(usize, T)],
    mut matches: impl FnMut(T) -> Result<bool, E>,
) -> Result<(), E> {
    for &(id, term) in terms {
        if !hits[id] {
            hits[id] = matches(term)?;
        }
    }
    Ok(())
}

/// Expand a matched span to the nearest outside paragraph boundaries.
/// Breaks are sorted zero-based line indices. None keeps the match's lines.
pub(crate) fn passage_span(
    span: std::ops::Range<usize>,
    lines: usize,
    breaks: Option<&[usize]>,
) -> std::ops::Range<usize> {
    let Some(breaks) = breaks else { return span };
    let left = breaks.partition_point(|&i| i < span.start);
    let right = breaks.partition_point(|&i| i < span.end);
    let start = if left == 0 { 0 } else { breaks[left - 1] + 1 };
    let end = breaks.get(right).copied().unwrap_or(lines);
    start..end
}

/// Compare identical word sequences within one document. Only a decrease
/// in covered copies paired with an increase in uncovered copies counts.
pub(crate) fn lost_passages(
    old_owned: usize,
    old_free: usize,
    new_owned: usize,
    new_free: usize,
) -> usize {
    old_owned
        .saturating_sub(new_owned)
        .min(new_free.saturating_sub(old_free))
}

/// Free copies that cannot be accounted for by moving a selector off
/// unchanged text. Swap the snapshots to count removed free copies.
pub(crate) fn extra_candidates(
    old_owned: usize,
    old_free: usize,
    new_owned: usize,
    new_free: usize,
) -> usize {
    new_free.saturating_sub(old_free) - lost_passages(old_owned, old_free, new_owned, new_free)
}

/// The short side of a split is evidence only when exactly one part
/// keeps a selector and the other fits below the ordinary phrase window.
pub(crate) fn split_fragment(
    first: usize,
    second: usize,
    first_kept: bool,
    second_kept: bool,
    window: usize,
) -> Option<std::ops::Range<usize>> {
    if first == 0 || second == 0 || first_kept == second_kept {
        return None;
    }
    let end = first.checked_add(second)?;
    let gap = if first_kept { first..end } else { 0..first };
    (gap.len() < window).then_some(gap)
}

/// v1 orders markers, then quotes, then literal watches. If identical
/// local contexts trade places across the marker/literal boundary, only
/// an intervening entry from another file can change the global sequence.
#[derive(Clone, Copy, Default)]
pub(crate) struct WatchOrder {
    last_marker: Option<usize>,
    first_literal: Option<usize>,
}

impl WatchOrder {
    pub fn observe(&mut self, file: usize, marker: bool, literal: bool) {
        if marker {
            self.last_marker = Some(file);
        }
        if literal {
            self.first_literal.get_or_insert(file);
        }
    }
    pub fn separates(&self, file: usize) -> bool {
        self.last_marker.is_some_and(|i| i > file) || self.first_literal.is_some_and(|i| i < file)
    }
}

/// A broken selector affects its owner. A downstream claim can require a
/// review, but only its own selections can fail.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
#[cfg_attr(kani, derive(kani::Arbitrary))]
pub(crate) enum EditImpact {
    #[default]
    Quiet,
    Affected,
    Broken,
}

impl EditImpact {
    pub fn observe(&mut self, changed: bool, broken: bool) {
        if broken {
            *self = Self::Broken;
        } else if changed && *self == Self::Quiet {
            *self = Self::Affected;
        }
    }

    pub fn affected(self) -> bool {
        self != Self::Quiet
    }
}

/// Compare in registry order. A claim can gain its first passage or lose
/// its last one. Never treat a truncated projection as a quiet suffix.
pub(crate) fn passage_hits<T: Eq>(
    changed: &mut [EditImpact],
    before: &[Option<T>],
    after: &[Option<T>],
) -> bool {
    if before.len() != changed.len() || after.len() != changed.len() {
        return false;
    }
    for i in 0..changed.len() {
        changed[i] = if before[i] != after[i] {
            EditImpact::Affected
        } else {
            EditImpact::Quiet
        };
    }
    true
}

/// Close the direct hits over a graph in dependency order. The registry
/// rejects cycles, so each parent has its final state before this visit.
pub(crate) fn propagate_edits<P: AsRef<[usize]>>(parents: &[P], changed: &mut [EditImpact]) {
    for (index, incoming) in parents.iter().enumerate() {
        for &parent in incoming.as_ref() {
            let inherited = changed[parent].affected();
            changed[index].observe(inherited, false);
        }
    }
}

/// Translate a borrowed JSON token's absolute address to a byte range.
/// Both half-open intervals must fit without arithmetic wraparound.
pub(crate) fn token_offsets(
    base: usize,
    len: usize,
    token: usize,
    size: usize,
) -> Option<std::ops::Range<usize>> {
    let end = base.checked_add(len)?;
    let stop = token.checked_add(size)?;
    (size > 0 && token >= base && stop <= end).then(|| token - base..stop - base)
}

/// Validate a literal replacement before allocating. Opposite search
/// directions also detect overlapping matches (such as "aa" in "aaa").
pub(crate) fn edit_span(
    len: usize,
    first: Option<usize>,
    last: Option<usize>,
    before: usize,
    after: usize,
    limit: usize,
) -> Option<std::ops::Range<usize>> {
    let start = first?;
    if first != last || before == 0 || before > len || start > len - before {
        return None;
    }
    ((len - before).checked_add(after)? <= limit).then_some(start..start + before)
}

// Validate the grammar over bytes. A dot starts a nonempty segment, whose
// first character may be a digit, underscore, or hyphen after the first dot.
pub(crate) fn valid_id(id: &[u8]) -> bool {
    if !matches!(id.first(), Some(b'a'..=b'z')) {
        return false;
    }
    let mut dot = false;
    for &b in id {
        match b {
            b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-' => dot = false,
            b'.' if !dot => dot = true,
            _ => return false,
        }
    }
    !dot
}

pub(crate) fn valid_pointer(bytes: &[u8]) -> bool {
    // RFC 6901 allows zero tokens. The empty pointer selects the root.
    if !bytes.is_empty() && bytes[0] != b'/' {
        return false;
    }
    let mut escaped = false;
    for &b in bytes {
        if escaped && b != b'0' && b != b'1' {
            return false;
        }
        escaped = b == b'~';
    }
    !escaped
}

// A replacement leaves array indices and object keys intact. Two resolved
// JSON pointers can interact only at the same node or along one branch.
// In a valid pointer every slash inside a token is encoded as ~1.
pub(crate) fn pointers_overlap(a: &[u8], b: &[u8]) -> bool {
    let (short, long) = if a.len() <= b.len() { (a, b) } else { (b, a) };
    long.starts_with(short) && (long.len() == short.len() || long[short.len()] == b'/')
}

// RFC 3986 section 3.5 separates a fragment with a literal '#'. Never
// decode the input or collapse distinct fragment-only references to "".
pub(crate) fn reference_key(url: &[u8], exact: bool) -> &[u8] {
    if !exact && url.first() != Some(&b'#') {
        for (i, &byte) in url.iter().enumerate() {
            if byte == b'#' {
                return &url[..i];
            }
        }
    }
    url
}

/// A line check accepts repeated text. A range requires exactly one
/// occurrence of each boundary, even outside the selected span.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum LineHits {
    #[default]
    Absent,
    Unique(usize, usize),
    Repeated,
}

impl LineHits {
    pub fn record(&mut self, start: usize, end: usize) {
        *self = match self {
            Self::Absent => Self::Unique(start, end),
            _ => Self::Repeated,
        };
    }

    pub fn present(self) -> bool {
        self != Self::Absent
    }

    pub fn through(self, last: Self) -> Option<std::ops::Range<usize>> {
        match (self, last) {
            (Self::Unique(left, _), Self::Unique(right, end)) if left < right => Some(left..end),
            _ => None,
        }
    }
}

/// A file pass includes selecting and hashing one range. Charge all
/// additional selected bytes, even if the ranges overlap. Keeping the
/// longest span in the pass makes the total independent of selector order.
#[derive(Default)]
pub(crate) struct RangeWork {
    longest: usize,
}

impl RangeWork {
    pub fn extra(&mut self, bytes: usize) -> usize {
        let charge = self.longest.min(bytes);
        self.longest = self.longest.max(bytes);
        charge
    }
}

#[cfg(kani)]
mod proofs {
    use super::*;

    #[kani::proof]
    fn split_fragments_never_include_the_retained_side() {
        let [a, b, window]: [usize; 3] = kani::any();
        let [left, right]: [bool; 2] = kani::any();
        let gap = split_fragment(a, b, left, right, window);
        let total = a as u128 + b as u128;
        let eligible = a > 0
            && b > 0
            && total <= usize::MAX as u128
            && ((left && !right && b < window) || (right && !left && a < window));
        assert_eq!(gap.is_some(), eligible);
        if let Some(range) = gap {
            assert!(range.start < range.end && range.end as u128 <= total);
            if left {
                assert!(range.start == a && range.len() == b);
            } else {
                assert!(range.start == 0 && range.end == a);
            }
        }
    }

    #[kani::proof]
    fn candidate_surplus_separates_rewrites_from_marker_changes() {
        let [a, b, c, d]: [usize; 4] = kani::any();
        let added = extra_candidates(a, b, c, d);
        let removed = extra_candidates(c, d, a, b);
        // Independently partition the surplus by the number of withdrawn
        // selectors. Avoid constructing unrepresentable totals.
        let lost = lost_passages(a, b, c, d);
        if d > b {
            let growth = d - b;
            if a <= c {
                assert_eq!(added, growth);
            } else {
                let withdrawn = a - c;
                assert_eq!(
                    added,
                    if growth > withdrawn {
                        growth - withdrawn
                    } else {
                        0
                    }
                );
            }
            assert_eq!(added + lost, growth);
        } else {
            assert_eq!(added, 0);
            assert_eq!(lost, 0);
        }
        assert!(added == 0 || removed == 0);
        assert!(added <= d && removed <= b);
        if a == c && b == d {
            assert!(added == 0 && removed == 0);
        }
    }

    #[kani::proof]
    fn lost_passages_preserve_multiplicity() {
        let [a, b, c, d]: [usize; 4] = kani::any();
        let n = lost_passages(a, b, c, d);
        assert_eq!(n > 0, a > c && d > b);
        assert!(n <= a && n <= d);
        if n > 0 {
            // The pairs consume all losses on at least one side, count
            // neither mere deletions nor additions, and fit both iterators.
            assert!(n + c <= a && n + b <= d);
            assert!(n + c == a || n + b == d);
        }
    }

    #[kani::proof]
    #[kani::unwind(10)]
    fn pointer_overlap_observes_whole_tokens() {
        let a: [u8; 8] = kani::any();
        let b: [u8; 8] = kani::any();
        let m: usize = kani::any();
        let n: usize = kani::any();
        kani::assume(m <= a.len() && n <= b.len());

        // Independent byte model. An earlier end must meet a separator
        // in the other path. Includes the root, empty tokens, and raw
        // bytes that no validated pointer would contain.
        let mut related = true;
        for i in 0..8 {
            if i < m && i < n {
                related &= a[i] == b[i];
            } else if i == m && i < n {
                related &= b[i] == b'/';
            } else if i == n && i < m {
                related &= a[i] == b'/';
            }
        }
        assert_eq!(pointers_overlap(&a[..m], &b[..n]), related);
    }

    #[kani::proof]
    #[kani::unwind(6)]
    fn extra_range_work_charges_all_but_one_maximum() {
        let mut work = RangeWork::default();
        let sizes: [usize; 4] = kani::any();
        let mut seen = 0u128;
        let mut billed = 0u128;
        let mut largest = 0;
        for n in sizes {
            let cost = work.extra(n);
            assert!(cost <= n);
            seen += n as u128;
            billed += cost as u128;
            if largest < n {
                largest = n;
            }
            assert_eq!(seen, billed + largest as u128);
        }
    }

    #[kani::proof]
    #[kani::unwind(8)]
    fn line_hits_preserve_presence_and_unique_order() {
        // Each row can match the start, the end, or neither. The two
        // boundaries of an admitted range are distinct trimmed strings.
        let rows: [u8; 6] = kani::any();
        let mut hits = [LineHits::Absent; 2];
        let mut count = [0u8; 2];
        let mut index = [0usize; 2];
        for (i, row) in rows.iter().enumerate() {
            if *row < 2 {
                let n = *row as usize;
                hits[n].record(i * 4, i * 4 + 3);
                count[n] += 1;
                index[n] = i;
            }
            assert_eq!(hits[0].present(), count[0] != 0);
            assert_eq!(hits[1].present(), count[1] != 0);
            let span = hits[0].through(hits[1]);
            assert_eq!(span.is_some(), count == [1, 1] && index[0] < index[1]);
            if let Some(span) = span {
                assert_eq!(span.start, index[0] * 4);
                assert_eq!(span.end, index[1] * 4 + 3);
            }
        }
    }

    #[kani::proof]
    #[kani::unwind(14)]
    fn references_drop_only_a_named_resources_fragment() {
        let bytes: [u8; 12] = kani::any();
        let size: usize = kani::any();
        kani::assume(size <= bytes.len());
        let exact: bool = kani::any();
        let input = &bytes[..size];
        let key = reference_key(input, exact);
        assert!(input.starts_with(key));
        assert_eq!(key.is_empty(), input.is_empty());
        if exact || input.first() == Some(&b'#') {
            assert_eq!(input, key);
        } else {
            assert!(!key.contains(&b'#'));
            assert!(key.len() == size || input[key.len()] == b'#');
        }
    }

    #[kani::proof]
    #[kani::unwind(6)]
    fn longest_fitting_suffix_keeps_the_key_cap() {
        let limit: usize = kani::any();
        kani::assume((1..=16).contains(&limit));
        let mut checks = 0;
        let selected = suffix_width(16, |width| {
            assert!((1..=16).contains(&width));
            checks += 1;
            width <= limit
        });
        assert_eq!(selected, limit);
        assert!(checks <= 5);
    }

    #[kani::proof]
    #[kani::unwind(10)]
    fn shorter_suffixes_cannot_split_a_key() {
        let a: [u8; 8] = kani::any();
        let b: [u8; 8] = kani::any();
        let left: usize = kani::any();
        let right: usize = kani::any();
        let wide: usize = kani::any();
        let short: usize = kani::any();
        kani::assume(left <= a.len() && right <= b.len());
        kani::assume(short > 0 && short <= wide);
        let (a, b) = (&a[..left], &b[..right]);
        if search_key(a, wide) == search_key(b, wide) {
            assert_eq!(search_key(a, short), search_key(b, short));
        }
    }

    #[kani::proof]
    fn leading_bytes_keep_exactly_the_inserted_values() {
        let mut set = LeadingBytes(kani::any());
        let probe = kani::any();
        let added = kani::any();
        let present = set.contains(probe);
        set.insert(added);
        assert_eq!(set.contains(probe), present || probe == added);
        assert!(!LeadingBytes::default().contains(probe));
    }

    #[kani::proof]
    #[kani::unwind(10)]
    fn split_keys_match_exactly_the_full_phrase() {
        // All byte values, including invalid UTF-8. Consider every possible
        // end position and both shorter and longer keys than the phrase.
        let line: [u8; 8] = kani::any();
        let word: [u8; 6] = kani::any();
        let end: usize = kani::any();
        let size: usize = kani::any();
        let width: usize = kani::any();
        kani::assume(end <= line.len());
        kani::assume(size > 0 && size <= word.len());
        kani::assume(width > 0 && width <= word.len() + 1);
        let word = &word[..size];
        let key = search_key(word, width);
        assert!(!key.is_empty() && key.len() <= width);
        let candidate = line[..end].ends_with(key);
        let matched = candidate && phrase_at(&line, end, word.len()) == Some(word);
        assert_eq!(matched, line[..end].ends_with(word));
    }

    #[kani::proof]
    #[kani::unwind(6)]
    fn identical_watches_cross_exactly_the_intervening_files() {
        // Additional identical entries from the edited file cancel. With
        // no intervening quote, compare the two insertion ranks among
        // entries from other documents, counting occurrences individually.
        let markers: [u8; 4] = kani::any();
        let literals: [u8; 4] = kani::any();
        let edited: usize = kani::any();
        kani::assume(edited < 4);
        let mut order = WatchOrder::default();
        let mut marker_rank = 0usize;
        let mut literal_rank = 0usize;
        for n in 0..4 {
            order.observe(n, markers[n] != 0, literals[n] != 0);
            if n < edited {
                marker_rank += markers[n] as usize;
                literal_rank += literals[n] as usize;
            }
            if n != edited {
                literal_rank += markers[n] as usize;
            }
        }
        assert_eq!(order.separates(edited), marker_rank != literal_rank);
    }

    #[kani::proof]
    #[kani::unwind(6)]
    fn passage_edits_cover_added_removed_and_replaced_contexts() {
        let old: [Option<u8>; 4] = kani::any();
        let new: [Option<u8>; 4] = kani::any();
        let mut changed: [EditImpact; 4] = kani::any();
        let initial = changed;
        let n: usize = kani::any();
        let a: usize = kani::any();
        let b: usize = kani::any();
        kani::assume(n <= 4 && a <= 4 && b <= 4);
        let ok = passage_hits(&mut changed[..n], &old[..a], &new[..b]);
        assert_eq!(ok, n == a && n == b);
        for i in 0..4 {
            let diff = match (old[i], new[i]) {
                (None, None) => false,
                (Some(x), Some(y)) => x != y,
                _ => true,
            };
            if ok && i < n {
                assert_eq!(changed[i].affected(), diff);
                assert_ne!(changed[i], EditImpact::Broken);
            } else {
                assert_eq!(changed[i], initial[i]);
            }
        }
    }

    fn graph_edges(edges: [bool; 6]) -> ([[usize; 3]; 4], [usize; 4]) {
        let mut slots = [[0usize; 3]; 4];
        let mut sizes = [0usize; 4];
        for child in 1..4 {
            for parent in 0..child {
                if edges[child * (child - 1) / 2 + parent] {
                    slots[child][sizes[child]] = parent;
                    sizes[child] += 1;
                }
            }
        }
        (slots, sizes)
    }

    #[kani::proof]
    #[kani::unwind(7)]
    fn edits_follow_exactly_the_reachable_paths() {
        // Four ordered claims, all six possible edges and all direct hits.
        let edges: [bool; 6] = kani::any();
        let mut result = [EditImpact::Quiet; 4];
        let changes: [[bool; 2]; 4] = kani::any();
        let problems: [[bool; 2]; 4] = kani::any();
        let mut direct = [false; 4];
        let mut broken = [false; 4];
        for i in 0..4 {
            for k in 0..2 {
                result[i].observe(changes[i][k], problems[i][k]);
            }
            broken[i] = problems[i][0] || problems[i][1];
            direct[i] = changes[i][0] || changes[i][1] || broken[i];
        }
        let (slots, sizes) = graph_edges(edges);
        let parents = [
            &slots[0][..sizes[0]],
            &slots[1][..sizes[1]],
            &slots[2][..sizes[2]],
            &slots[3][..sizes[3]],
        ];
        propagate_edits(&parents, &mut result);
        let mut hits = [false; 4];
        for i in 0..4 {
            assert_eq!(result[i] == EditImpact::Broken, broken[i]);
            hits[i] = result[i].affected();
        }
        let [a, b, c, d] = direct;
        let [ab, ac, bc, ad, bd, cd] = edges;
        assert_eq!(hits[0], a);
        assert_eq!(hits[1], b || (a && ab));
        assert_eq!(hits[2], c || (b && bc) || (a && (ac || (ab && bc))));
        assert_eq!(
            hits[3],
            d || (c && cd)
                || (b && (bd || (bc && cd)))
                || (a && (ad || (ab && bd) || (ac && cd) || (ab && bc && cd)))
        );
    }

    // A probe can evaluate source and document cases separately. Compare
    // the union of their closures with one propagation of the combined hits.
    #[kani::proof]
    #[kani::unwind(7)]
    fn separate_roles_reach_the_same_claims_as_a_joint_edit() {
        let edges: [bool; 6] = kani::any();
        let (slots, sizes) = graph_edges(edges);
        let parents = [
            &slots[0][..sizes[0]],
            &slots[1][..sizes[1]],
            &slots[2][..sizes[2]],
            &slots[3][..sizes[3]],
        ];
        let mut source: [EditImpact; 4] = kani::any();
        let mut document = [EditImpact::Quiet; 4];
        let mut joint = source;
        for i in 0..4 {
            let edit: bool = kani::any();
            document[i].observe(edit, false);
            joint[i].observe(edit, false);
        }
        propagate_edits(&parents, &mut source);
        propagate_edits(&parents, &mut document);
        propagate_edits(&parents, &mut joint);
        for i in 0..4 {
            assert_eq!(
                joint[i].affected(),
                source[i].affected() || document[i].affected()
            );
            assert_eq!(
                source[i] == EditImpact::Broken,
                joint[i] == EditImpact::Broken
            );
        }
    }

    #[kani::proof]
    fn token_offsets_bound_the_prefix_and_suffix() {
        let base: usize = kani::any();
        let len: usize = kani::any();
        let token: usize = kani::any();
        let size: usize = kani::any();
        let replacement: usize = kani::any();
        let limit: usize = kani::any();
        let span = token_offsets(base, len, token, size);
        // Compute the mathematical endpoints in a wider type. No assumption
        // about the supplied addresses, lengths, or available space.
        let end = base as u128 + len as u128;
        let stop = token as u128 + size as u128;
        let contained = base <= token && size > 0 && stop <= end && end <= usize::MAX as u128;
        assert_eq!(span.is_some(), contained);
        if let Some(r) = span {
            assert!(r.start < r.end && r.end <= len);
            assert_eq!(base + r.start, token);
            assert_eq!(base + r.end, token + size);
            let prefix = r.start;
            let suffix = len - r.end;
            let edit = edit_span(len, Some(prefix), Some(prefix), r.len(), replacement, limit);
            let result = len as u128 - size as u128 + replacement as u128;
            assert_eq!(edit.is_some(), result <= limit as u128);
            if let Some(selected) = edit {
                assert_eq!(selected, r);
                assert_eq!((prefix + replacement + suffix) as u128, result);
            }
        }
    }

    #[kani::proof]
    fn accepted_edits_have_one_bounded_span() {
        let len: usize = kani::any();
        let first: Option<usize> = kani::any();
        let last: Option<usize> = kani::any();
        let before: usize = kani::any();
        let after: usize = kani::any();
        let limit: usize = kani::any();
        let span = edit_span(len, first, last, before, after, limit);
        // Independent predicate using the remaining allowance, without
        // assuming any arithmetic preconditions on the search results.
        let allowed = first.is_some()
            && first == last
            && before > 0
            && first.unwrap() <= len
            && before <= len - first.unwrap()
            && after <= limit
            && len - before <= limit - after;
        assert_eq!(span.is_some(), allowed);
        if let Some(r) = span {
            assert!(r.start < r.end && r.end <= len);
            assert!(r.end - r.start == before);
            assert!(r.start + after + (len - r.end) <= limit);
        }
    }

    #[kani::proof]
    #[kani::unwind(6)]
    fn finishing_a_search_preserves_every_group() {
        // Any distribution of four terms among three groups, including
        // repeated owners and claims that the fast search already found.
        let mut hits: [bool; 3] = kani::any();
        let mut expected = hits;
        let mut probes = 0;
        let terms: [(u8, bool); 4] = kani::any();
        let mut pending = [(0, false); 4];
        for i in 0..4 {
            let (group, found) = terms[i];
            kani::assume(group < 3);
            let id = group as usize;
            if !expected[id] {
                probes += 1;
            }
            expected[id] |= found;
            pending[i] = (id, found);
        }
        let mut allowed: u8 = kani::any();
        let enough = allowed >= probes;
        let result = finish_matches(&mut hits, &pending, |matched| {
            allowed = allowed.checked_sub(1).ok_or(())?;
            Ok::<_, ()>(matched)
        });
        assert_eq!(result.is_ok(), enough);
        if result.is_ok() {
            assert!(hits == expected);
        } else {
            assert!(allowed == 0);
        }
    }

    #[kani::proof]
    fn every_review_decision() {
        let present: bool = kani::any();
        let required: bool = kani::any();
        let matches: bool = kani::any();
        let age: u64 = kani::any();
        let days: u64 = kani::any();
        let assessment = match kani::any::<u8>() {
            0 => Assessment::Supported,
            1 => Assessment::Contradicted,
            _ => Assessment::Inconclusive,
        };
        let failed: bool = kani::any();
        let changed: bool = kani::any();
        let dependency: bool = kani::any();
        let gate: bool = kani::any();
        let evidence = Evidence::classify(
            present.then_some((assessment, matches, age)),
            required.then_some(days),
        );
        let decision = evidence.decide(
            failed,
            Impact {
                changed,
                pending: dependency,
            },
            gate,
        );
        let result = decision.status;
        assert_eq!(decision.affected, changed);
        let valid = present
            && matches
            && age < (if required { days } else { 30 })
            && assessment == Assessment::Supported;
        // Independent specification of the complete set of passing cases.
        let pass = !failed
            && !dependency
            && if changed {
                gate && valid
            } else {
                valid || (!present && !required)
            };
        assert_eq!(result == Status::Failed, failed);
        assert_eq!(result == Status::Ok, pass);
        assert_eq!(evidence.show_change(gate), !(gate && valid));

        // Strict checks and exports set the default deadline even for an
        // optional claim. With the same upstream decisions this can only
        // close the gap left by a missing record. It must never revive one.
        let strict = Evidence::classify(
            present.then_some((assessment, matches, age)),
            Some(if required { days } else { 30 }),
        )
        .decide(
            failed,
            Impact {
                changed,
                pending: dependency,
            },
            gate,
        );
        assert_eq!(strict.status == Status::Ok, pass && present);
        assert_eq!(
            strict.status == Status::Ok,
            valid && !failed && !dependency && (!changed || gate)
        );
    }

    #[kani::proof]
    fn a_batch_cannot_hide_a_pending_ancestor() {
        // Change a parent, retain an intermediate review, and submit the
        // leaf. Inputs include a stale or missing middle record and any
        // 64-bit age. A non-supporting verdict must also match its inputs.
        fn opinion(choice: u8) -> Assessment {
            match choice {
                0 => Assessment::Supported,
                1 => Assessment::Contradicted,
                _ => Assessment::Inconclusive,
            }
        }
        let parent = opinion(kani::any());
        let parent_matches: bool = kani::any();
        let parent_failed: bool = kani::any();
        let root = Evidence::classify(Some((parent, parent_matches, 0)), Some(30)).decide(
            parent_failed,
            Impact::default(),
            false,
        );
        let mut path = Impact::default();
        path.include(root);
        let present: bool = kani::any();
        let middle = opinion(kani::any());
        let middle_matches: bool = kani::any();
        let age: u64 = kani::any();
        let days: u64 = kani::any();
        let middle_failed: bool = kani::any();
        let retained =
            Evidence::classify(present.then_some((middle, middle_matches, age)), Some(days))
                .decide(middle_failed, path, false);
        let mut last = Impact::default();
        last.include(retained);
        let leaf = opinion(kani::any());
        let leaf_matches: bool = kani::any();
        let leaf_failed: bool = kani::any();
        let result = Evidence::classify(Some((leaf, leaf_matches, 0)), Some(30)).decide(
            leaf_failed,
            last,
            false,
        );
        let accepted = admit(parent, parent_matches, root.status) == Admission::Accept
            && admit(leaf, leaf_matches, result.status) == Admission::Accept;
        let supported = parent == Assessment::Supported
            && !parent_failed
            && present
            && middle_matches
            && middle == Assessment::Supported
            && age < days
            && !middle_failed
            && !leaf_failed;
        assert_eq!(
            accepted,
            parent_matches
                && leaf_matches
                && (parent != Assessment::Supported || !parent_failed)
                && (leaf != Assessment::Supported || supported)
        );
    }

    #[kani::proof]
    fn change_reachability_is_independent_of_review_debt() {
        // A source fans out through two branches, one of which can have
        // unrelated overdue work. A selector can fail on any branch.
        let changed: [bool; 4] = kani::any();
        let failed: [bool; 4] = kani::any();
        let overdue: [bool; 4] = kani::any();
        let gate: bool = kani::any();
        let visit = |index: usize, mut impact: Impact| {
            impact.changed |= changed[index];
            let evidence = Evidence::classify(
                Some((Assessment::Supported, true, u64::from(overdue[index]))),
                Some(1),
            );
            evidence.decide(failed[index], impact, gate)
        };
        let root = visit(0, Impact::default());
        let mut fork = Impact::default();
        fork.include(root);
        let left = visit(1, fork);
        let right = visit(2, fork);
        let mut joined = Impact::default();
        joined.include(left);
        joined.include(right);
        let leaf = visit(3, joined);
        assert_eq!(left.affected, changed[0] || changed[1]);
        assert_eq!(right.affected, changed[0] || changed[2]);
        assert_eq!(
            leaf.affected,
            changed[0] || changed[1] || changed[2] || changed[3]
        );
        let blocked = failed[0]
            || failed[1]
            || failed[2]
            || failed[3]
            || overdue[0]
            || overdue[1]
            || overdue[2]
            || overdue[3];
        assert_eq!(
            leaf.status != Status::Ok,
            blocked || (!gate && leaf.affected)
        );
    }

    #[kani::proof]
    #[kani::unwind(4)]
    fn a_review_cannot_hide_an_affected_descendant() {
        let local: bool = kani::any();
        let left: bool = kani::any();
        let right: bool = kani::any();
        let reviewed = Evidence::classify(Some((Assessment::Supported, true, 0)), None);
        let mut child = Impact {
            changed: local,
            pending: false,
        };
        for changed in [left, right] {
            let parent = reviewed.decide(
                false,
                Impact {
                    changed,
                    pending: false,
                },
                true,
            );
            assert_eq!(parent.status, Status::Ok);
            child.include(parent);
        }
        let middle = reviewed.decide(false, child, true);
        let mut leaf = Impact::default();
        leaf.include(middle);
        let decision = Evidence::Optional.decide(false, leaf, true);
        assert_eq!(decision.status == Status::Review, local || left || right);
    }

    #[kani::proof]
    #[kani::unwind(10)]
    fn passage_bounds_preserve_the_quote_and_only_its_context() {
        let mask: [bool; 6] = kani::any();
        let lines: usize = kani::any();
        let start: usize = kani::any();
        let end: usize = kani::any();
        kani::assume(start < end && end <= lines && lines <= mask.len());
        let mut breaks = [0; 6];
        let mut count = 0;
        for i in 0..lines {
            if mask[i] {
                breaks[count] = i;
                count += 1;
            }
        }
        let narrow = passage_span(start..end, lines, None);
        assert!(narrow.start == start && narrow.end == end);
        let wide = passage_span(start..end, lines, Some(&breaks[..count]));
        assert!(wide.start <= start && end <= wide.end && wide.end <= lines);
        // Independent linear scan, including quotes across internal boundaries.
        let mut left = start;
        let mut right = end;
        while left > 0 && !mask[left - 1] {
            left -= 1;
        }
        while right < lines && !mask[right] {
            right += 1;
        }
        assert!(wide.start == left && wide.end == right);

        // Scanning just the region between two retained blank lines must
        // recover the same global span, even with extra boundaries inside.
        let lo: usize = kani::any();
        let hi: usize = kani::any();
        kani::assume(lo <= start && end <= hi && hi <= lines);
        kani::assume(lo == 0 || mask[lo - 1]);
        kani::assume(hi == lines || mask[hi]);
        let mut local = [0; 6];
        let mut n = 0;
        for i in lo..hi {
            if mask[i] {
                local[n] = i - lo;
                n += 1;
            }
        }
        let scoped = passage_span(start - lo..end - lo, hi - lo, Some(&local[..n]));
        assert_eq!(lo + scoped.start, wide.start);
        assert_eq!(lo + scoped.end, wide.end);
    }

    #[kani::proof]
    #[kani::unwind(14)]
    fn selectors_up_to_twelve_bytes() {
        let bytes: [u8; 12] = kani::any();
        let length: usize = kani::any();
        kani::assume(length <= bytes.len());
        let s = &bytes[..length];
        let mut id = !s.is_empty() && s[0].is_ascii_lowercase();
        let mut pointer = s.is_empty() || s[0] == b'/';
        for i in 0..length {
            let b = s[i];
            let next = s.get(i + 1);
            id &= b.is_ascii_lowercase()
                || b.is_ascii_digit()
                || b == b'-'
                || b == b'_'
                || (b == b'.' && next.is_some() && next != Some(&b'.'));
            pointer &= b != b'~' || matches!(next, Some(b'0' | b'1'));
        }
        assert_eq!(valid_id(s), id);
        assert_eq!(valid_pointer(s), pointer);
    }
}
