//! A lexical comparison of surviving text. Coverage means that a selector
//! includes those words. Neither reading nor granting reviews is involved.
use crate::{
    Project,
    document::{self, Documents, Targets},
    history, json,
    registry::Registry,
    storage::{Budget, Root},
};
use anyhow::{Context, Result};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use unicase::UniCase;

mod candidates;
pub use candidates::{CandidateChange, CoverageCandidate};
use candidates::{Candidates, Terms};

const WORDS: usize = 6;

#[derive(Debug, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "camelCase")]
/// One-based inclusive lines. A pointer narrows the location to one string.
pub struct CoverageLocation {
    pub path: String,
    pub start_line: usize,
    pub end_line: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pointer: Option<String>,
}

#[derive(Debug, Serialize, PartialEq, Eq)]
/// The locations are examples when repeated text has several possible origins.
pub struct CoverageGap {
    pub previous: CoverageLocation,
    pub current: CoverageLocation,
    pub claims: Vec<String>,
    pub words: usize,
    pub ambiguous: bool,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
/// A document still tracked by Git but outside the new registry.
/// Equal paths mean the former name is still tracked. Different paths
/// name a unique staged deletion and addition with identical blob IDs.
pub struct CoverageExclusion {
    pub previous: String,
    pub current: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
/// Report locations, former claim IDs and the resolved revision without copying prose.
pub struct CoverageReport {
    pub version: u8,
    /// Resolved commit when comparing with Git. Omitted for two supplied projects.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    /// Minimum sequence for reflow matches. Shorter matches require a
    /// complete line, a field, or an exact split of an owned passage.
    pub window_words: usize,
    pub base_documents: usize,
    pub current_documents: usize,
    /// Former registered paths outside the current set, including deletions and renames.
    pub unregistered: Vec<String>,
    /// Git comparisons only. Snapshot comparisons have no shared index.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exclusions: Option<Vec<CoverageExclusion>>,
    pub gaps: Vec<CoverageGap>,
    /// Term changes outside all selected passages, only when requested.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub candidates: Option<Vec<CoverageCandidate>>,
}

struct Corpus {
    root: Root,
    documents: Documents,
    targets: Targets,
    terms: Option<Terms>,
}

impl Corpus {
    fn read(
        root: Root,
        registry: &Registry,
        names: BTreeSet<String>,
        discover: bool,
    ) -> Result<Self> {
        let (documents, targets) =
            document::collect_named(&root, registry, names, &mut Budget::new(128 << 20))?;
        Ok(Self {
            root,
            documents,
            targets,
            terms: discover.then(|| candidates::terms(registry)),
        })
    }

    fn layout(&self, budget: &mut Budget) -> Result<BTreeMap<&str, Layout<'_>>> {
        let mut layouts = BTreeMap::<&str, Layout<'_>>::new();
        for (id, occurrences) in &self.targets {
            for hit in occurrences {
                budget.charge(320, "coverage spans")?;
                let layout = layouts.entry(&hit.path).or_default();
                if let crate::Anchor::Quote {
                    pointer: Some(pointer),
                    ..
                } = &hit.anchor
                {
                    layout.fields.entry(pointer).or_default().insert(id);
                } else {
                    let (span, _) = self.documents[&hit.path].context(hit);
                    layout.edges.entry(span.start).or_default().push((id, true));
                    layout.edges.entry(span.end).or_default().push((id, false));
                }
            }
        }
        Ok(layouts)
    }
}

// Each ordinary anchor covers a line interval. A field covers one decoded
// string, even when several strings share the same physical line.
#[derive(Default)]
struct Layout<'a> {
    edges: BTreeMap<usize, Vec<(&'a str, bool)>>,
    fields: BTreeMap<&'a str, BTreeSet<&'a str>>,
}

impl Project {
    /// Include unselected term matches on both sides of a coverage comparison.
    /// The option on the current project controls the entire report.
    #[must_use]
    pub fn coverage_candidates(mut self, include: bool) -> Self {
        self.coverage_candidates = include;
        self
    }

    /// Compare the worktree with the registry and documents at one local
    /// commit. Source bindings, review decisions and the clock are irrelevant.
    pub fn coverage_since(&self, reference: &str) -> Result<CoverageReport> {
        let (base, registry, root, names) = history::coverage_base(self.root.path()?, reference)?;
        let old = Corpus::read(root, &registry, names, self.coverage_candidates)
            .context("read passages at base")?;
        drop(registry);
        compare(
            old,
            self.snapshot(self.coverage_candidates)?,
            Some((self.root.path()?, base)),
        )
    }

    /// Compare two projects, including editor buffers supplied through
    /// [Project::from_files]. Only explicit document paths work in memory.
    pub fn coverage_against(&self, previous: &Project) -> Result<CoverageReport> {
        compare(
            previous.snapshot(self.coverage_candidates)?,
            self.snapshot(self.coverage_candidates)?,
            None,
        )
    }

    fn snapshot(&self, discover: bool) -> Result<Corpus> {
        let registry = self.registry()?;
        let names = self.root.documents(&registry.documents)?;
        // Read once even if a withdrawn pointer needs a second view of the file.
        let mut budget = Budget::new(128 << 20);
        let mut files = BTreeMap::new();
        for name in &names {
            let bytes = self
                .root
                .read(name)?
                .with_context(|| format!("{name}: document missing"))?;
            budget.charge(bytes.len() + name.len() + 128, "coverage documents")?;
            files.insert(name.clone(), bytes);
        }
        Corpus::read(Root::Memory(files), &registry, names, discover)
            .context("read project passages")
    }
}

fn compare(
    mut old: Corpus,
    mut new: Corpus,
    git: Option<(&std::path::Path, String)>,
) -> Result<CoverageReport> {
    let mut memory = Budget::new(256 << 20);
    let terms = old
        .terms
        .take()
        .zip(new.terms.take())
        .map(|(a, b)| candidates::combine(a, b));
    let before = old.layout(&mut memory)?;
    let after = new.layout(&mut memory)?;
    let mut index = Index {
        candidates: terms.as_ref().map(Candidates::new),
        ..Index::default()
    };
    let fields: BTreeSet<_> = before
        .iter()
        .chain(&after)
        .filter(|(_, layout)| !layout.fields.is_empty())
        .map(|(&path, _)| path)
        .collect();
    index.documents(&old, &before, &fields, true, &mut memory)?;
    index.documents(&new, &after, &fields, false, &mut memory)?;
    let unregistered: Vec<_> = old
        .documents
        .keys()
        .filter(|p| !new.documents.contains_key(*p))
        .cloned()
        .collect();
    let candidates = index
        .candidates
        .take()
        .map(|table| table.finish(&old, &new));
    let gaps = index.finish()?;
    let (base, exclusions) = match git {
        Some((root, sha)) => {
            let found = history::exclusions(root, &sha, &unregistered, |path| {
                new.documents.contains_key(path)
            })?;
            (Some(sha), Some(found))
        }
        None => (None, None),
    };
    Ok(CoverageReport {
        version: 1,
        base,
        window_words: WORDS,
        base_documents: old.documents.len(),
        current_documents: new.documents.len(),
        unregistered,
        exclusions,
        gaps,
        candidates,
    })
}

// A segment has one fixed set of owners. A window cannot span a blank
// line, a marker, an ownership change, or a boundary between JSON fields.
struct Segment<'a> {
    path: &'a str,
    pointer: Option<String>,
    before: bool,
    claims: Vec<&'a str>,
    lines: Vec<usize>,
    last_alnum: usize,
    paragraph: Option<Vec<u32>>,
}

impl Segment<'_> {
    fn location(&self, start: usize, words: usize) -> Result<CoverageLocation> {
        let span = crate::policy::token_offsets(0, self.lines.len(), start, words)
            .context("coverage location outside a segment")?;
        Ok(CoverageLocation {
            path: self.path.to_owned(),
            start_line: self.lines[span.start],
            end_line: self.lines[span.end - 1],
            pointer: self.pointer.clone(),
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Ord, PartialOrd)]
struct Place {
    segment: usize,
    word: usize,
    width: usize,
}

type Phrase = [u32; WORDS];

#[derive(Default)]
struct Index<'a> {
    vocabulary: HashMap<String, u32>,
    segments: Vec<Segment<'a>>,
    windows: Vec<(Phrase, Place)>,
    candidates: Option<Candidates<'a>>,
}

// Charge once per retained spelling. Positions and windows have their own
// costs, including for a single word repeated throughout both snapshots.
fn intern(symbols: &mut HashMap<String, u32>, text: String, budget: &mut Budget) -> Result<u32> {
    use std::collections::hash_map::Entry;
    // Even an empty key costs 96 bytes, so the budget excludes u32::MAX,
    // which marks exact short matches.
    let next = symbols.len() as u32;
    Ok(match symbols.entry(text) {
        Entry::Occupied(e) => *e.get(),
        Entry::Vacant(e) => {
            budget.charge(96 + e.key().capacity(), "coverage vocabulary")?;
            *e.insert(next)
        }
    })
}

// A claim may select overlapping ranges. Keep it until its last range
// closes, regardless of the order of changes at the same line.
fn apply<'a>(active: &mut BTreeMap<&'a str, usize>, changes: &[(&'a str, bool)]) {
    for &(id, opening) in changes {
        if opening {
            *active.entry(id).or_default() += 1;
        } else if let Some(count) = active.get_mut(id) {
            *count -= 1;
            if *count == 0 {
                active.remove(id);
            }
        }
    }
}

// Layout-only rows recur across unrelated tables and sections. Keep
// links, images, actual cell values and all non-prose files eligible.
fn decoration(line: &str) -> bool {
    let text = line.trim();
    if text.contains('|')
        && text.contains('-')
        && text
            .bytes()
            .all(|b| b.is_ascii_whitespace() || matches!(b, b'|' | b'-' | b':'))
    {
        return true;
    }
    let Some(tag) = text.strip_prefix('<').and_then(|s| s.strip_suffix('>')) else {
        return false;
    };
    let (name, attr) = tag.split_once(' ').unwrap_or((tag, ""));
    matches!(
        name.trim_start_matches('/'),
        "p" | "div" | "span" | "center" | "br"
    ) && matches!(
        attr,
        "" | "/" | "align=\"center\"" | "align=\"left\"" | "align=\"right\""
    )
}

impl<'a> Index<'a> {
    fn documents(
        &mut self,
        corpus: &'a Corpus,
        layouts: &BTreeMap<&str, Layout<'a>>,
        fields: &BTreeSet<&str>,
        before: bool,
        budget: &mut Budget,
    ) -> Result<()> {
        for (path, doc) in &corpus.documents {
            let empty = Layout::default();
            let layout = layouts.get(path.as_str()).unwrap_or(&empty);
            if path.ends_with(".json") || fields.contains(path.as_str()) {
                let raw = corpus.root.read(path)?.context("missing JSON document")?;
                self.fields(path, &raw, layout, before, budget)
                    .with_context(|| format!("compare JSON strings in {path}"))?;
                continue;
            }
            let mut active = BTreeMap::<&str, usize>::new();
            let mut first = true;
            let mut tail = [0; WORDS];
            for (i, line) in doc.lines().enumerate() {
                if let Some(edges) = layout.edges.get(&i) {
                    apply(&mut active, edges);
                    first |= self
                        .segments
                        .last()
                        .is_none_or(|s| s.claims.iter().copied().ne(active.keys().copied()));
                }
                if line.trim().is_empty()
                    || document::has_marker(line)
                    || (doc.uses_paragraphs() && decoration(line))
                {
                    first = true;
                    continue;
                }
                if first {
                    budget.charge(160 + path.len() + active.len() * 32, "coverage segments")?;
                    self.segments.push(Segment {
                        path,
                        pointer: None,
                        before,
                        claims: active.keys().copied().collect(),
                        lines: vec![],
                        last_alnum: 0,
                        paragraph: doc.uses_paragraphs().then(Vec::new),
                    });
                    first = false;
                }
                let start = self.words(line, i + 1, &mut tail, budget)?;
                self.short(line, start, budget)?;
            }
        }
        Ok(())
    }

    fn words(
        &mut self,
        line: &str,
        number: usize,
        tail: &mut Phrase,
        budget: &mut Budget,
    ) -> Result<usize> {
        let segment = self.segments.len() - 1;
        let Segment {
            lines,
            paragraph,
            last_alnum,
            ..
        } = &mut self.segments[segment];
        let start = lines.len();
        for word in line.split_whitespace() {
            budget.charge(24, "coverage positions")?;
            let folded = UniCase::new(word).to_folded_case();
            let id = intern(&mut self.vocabulary, folded, budget)?;
            tail.rotate_left(1);
            tail[WORDS - 1] = id;
            lines.push(number);
            if word.chars().any(char::is_alphanumeric) {
                *last_alnum = lines.len();
            }
            if let Some(symbols) = paragraph {
                symbols.push(id);
            }
            if let Some(word) = lines.len().checked_sub(WORDS)
                && word < *last_alnum
            {
                budget.charge(80, "coverage windows")?;
                self.windows.push((
                    *tail,
                    Place {
                        segment,
                        word,
                        width: WORDS,
                    },
                ));
            }
        }
        Ok(start)
    }

    // Match a complete line or decoded field. The symbol budget excludes
    // the leading sentinel. Preserve case and interior spacing.
    fn short(&mut self, text: &str, start: usize, budget: &mut Budget) -> Result<()> {
        let segment = self.segments.len() - 1;
        let entry = &self.segments[segment];
        let width = entry.lines.len() - start;
        if entry.pointer.is_none()
            && let Some(candidates) = &mut self.candidates
            && let Some(&line) = entry.lines.get(start)
        {
            candidates.observe(entry, line, text)?;
        }
        let text = text.trim();
        if (1..WORDS).contains(&width)
            && !text.starts_with("```")
            && !text.starts_with("~~~")
            && start < entry.last_alnum
        {
            budget.charge(80, "coverage windows")?;
            let mut exact = [u32::MAX; WORDS];
            exact[WORDS - 1] = intern(&mut self.vocabulary, text.to_owned(), budget)?;
            self.windows.push((
                exact,
                Place {
                    segment,
                    word: start,
                    width,
                },
            ));
        }
        Ok(())
    }

    // Compare both snapshots as decoded strings, including during a
    // migration between ordinary quotes and pointer selectors. Walk the
    // line boundaries and ownership changes only once in source order.
    fn fields(
        &mut self,
        path: &'a str,
        raw: &str,
        layout: &Layout<'a>,
        before: bool,
        budget: &mut Budget,
    ) -> Result<()> {
        let mut active = BTreeMap::new();
        let mut edges = layout.edges.iter().peekable();
        let mut cursor = 0;
        let mut line = 0;
        json::visit_strings(raw, |pointer, span| {
            line += raw[cursor..span.start].matches(crate::LINE_ENDS).count();
            cursor = span.end;
            budget.charge(pointer.len() + 32, "coverage pointers")?;
            let field = layout.fields.get(pointer);
            let first_line = line + 1;
            let mut cue = self
                .candidates
                .as_ref()
                .map(|_| candidates::Field::default());
            let mut tail = [0; WORDS];
            // A literal Unicode separator changes the physical line. Its
            // escaped spelling (like \n) only separates decoded words.
            // Preserve each decoded separator until the short field is
            // complete. Its JSON spelling must not change the match.
            let mut joined = String::new();
            let mut first = true;
            for part in raw[span.start + 1..span.end - 1].split_inclusive(crate::LINE_ENDS) {
                while let Some((_, changes)) = edges.next_if(|&(&start, _)| start <= line) {
                    apply(&mut active, changes);
                }
                let value: String = serde_json::from_str(&format!("\"{part}\""))?;
                budget.charge(
                    32 * (1 + active.len() + field.map_or(0, BTreeSet::len)),
                    "coverage ownership",
                )?;
                let owners: BTreeSet<_> = active
                    .keys()
                    .chain(field.into_iter().flatten())
                    .copied()
                    .collect();
                if first
                    || self
                        .segments
                        .last()
                        .is_none_or(|s| s.claims.iter().ne(owners.iter()))
                {
                    if !first {
                        self.short(&joined, 0, budget)?;
                        joined.clear();
                    }
                    budget.charge(160 + path.len() + pointer.len(), "coverage fields")?;
                    self.segments.push(Segment {
                        path,
                        pointer: Some(pointer.to_owned()),
                        before,
                        claims: owners.into_iter().collect(),
                        lines: vec![],
                        last_alnum: 0,
                        paragraph: None,
                    });
                    first = false;
                }
                self.words(&value, line + 1, &mut tail, budget)?;
                if let (Some(cue), Some(segment)) = (&mut cue, self.segments.last()) {
                    cue.push(&value, segment.claims.is_empty());
                }
                if self.segments.last().is_some_and(|s| s.lines.len() < WORDS) {
                    if joined.is_empty() {
                        joined = value;
                    } else {
                        joined.push_str(&value);
                    }
                }
                line += usize::from(part.ends_with(crate::LINE_ENDS));
            }
            if !first {
                self.short(&joined, 0, budget)?;
                if let (Some(table), Some(value), Some(segment)) =
                    (&mut self.candidates, cue, self.segments.last())
                {
                    table.field(segment, first_line, value)?;
                }
            }
            Ok(())
        })
    }

    // Can two adjacent blocks reconstruct one unique former passage?
    // This catches a short qualification like “only on Linux” separated
    // by a new blank line. An intact copy or a second origin vetoes it.
    fn splits(&self, scopes: &[(usize, usize)], out: &mut Vec<(Place, Place, bool)>) {
        let mut paragraphs = HashMap::new();
        for (i, segment) in self.segments.iter().enumerate() {
            if let Some(words) = &segment.paragraph {
                paragraphs
                    .entry(scopes[i].0)
                    .or_insert_with(HashMap::new)
                    .entry(words.as_slice())
                    .and_modify(|hit| *hit = None)
                    .or_insert((segment.before && !segment.claims.is_empty()).then_some(i));
            }
        }
        let mut joined = Vec::new();
        for (i, pair) in self.segments.windows(2).enumerate() {
            let (first, second) = (&pair[0], &pair[1]);
            if first.before || scopes[i].0 != scopes[i + 1].0 {
                continue;
            }
            let (Some(a), Some(b)) = (&first.paragraph, &second.paragraph) else {
                continue;
            };
            let Some(gap) = crate::policy::split_fragment(
                a.len(),
                b.len(),
                !first.claims.is_empty(),
                !second.claims.is_empty(),
                WORDS,
            ) else {
                continue;
            };
            let (new, retained) = if gap.start == 0 {
                (i, second)
            } else {
                (i + 1, first)
            };
            if self.segments[new].last_alnum == 0 {
                continue;
            }
            let width = gap.len();
            joined.clear();
            joined.extend_from_slice(a);
            joined.extend_from_slice(b);
            let Some(Some(old)) = paragraphs
                .get_mut(&scopes[i].0)
                .and_then(|p| p.remove::<[u32]>(&joined))
            else {
                continue;
            };
            if retained
                .claims
                .iter()
                .any(|id| self.segments[old].claims.binary_search(id).is_ok())
            {
                out.push((
                    Place {
                        segment: new,
                        word: 0,
                        width,
                    },
                    Place {
                        segment: old,
                        word: gap.start,
                        width,
                    },
                    false,
                ));
            }
        }
    }

    fn finish(mut self) -> Result<Vec<CoverageGap>> {
        self.vocabulary = HashMap::new();
        // Sort on compact IDs, so long paths and repeated words do not
        // multiply the cost of comparing two sets of windows.
        let mut paths = HashMap::new();
        let mut ids = HashMap::new();
        let mut scopes = Vec::with_capacity(self.segments.len());
        for segment in &self.segments {
            let next = paths.len();
            let path = *paths.entry(segment.path).or_insert(next);
            let next = ids.len();
            let field = *ids
                .entry((path, segment.pointer.as_deref()))
                .or_insert(next);
            scopes.push((path, field));
        }
        self.windows
            .sort_unstable_by_key(|&(key, pos)| (key, scopes[pos.segment], pos));
        let mut matches = vec![];
        for group in self.windows.chunk_by(|a, b| a.0 == b.0) {
            // Across paths, infer a move only for a unique pair. Locally,
            // copies in other documents must not mask a loss.
            if let [(_, a), (_, b)] = group {
                let (old, new) = if self.segments[a.segment].before {
                    (a, b)
                } else {
                    (b, a)
                };
                if self.class(*old) == (true, true) && self.class(*new) == (false, false) {
                    matches.push((*new, *old, false));
                }
                continue;
            }
            for doc in group.chunk_by(|a, b| scopes[a.1.segment].0 == scopes[b.1.segment].0) {
                // Prefer the exact same pointer. Then account for retained
                // copies before pairing words moved among fields in this file.
                let start = matches.len();
                let fields = || doc.chunk_by(|a, b| scopes[a.1.segment].1 == scopes[b.1.segment].1);
                for field in fields() {
                    let (from, to, n, repeated) = self.unmatched(field);
                    matches.extend(to.zip(from).take(n).map(|(new, old)| (new, old, repeated)));
                }
                if scopes[doc[0].1.segment] != scopes[doc[doc.len() - 1].1.segment] {
                    let (_, _, losses, repeated) = self.unmatched(doc);
                    let extra = losses.saturating_sub(matches.len() - start);
                    if extra > 0 {
                        let from = fields().flat_map(|f| {
                            let (old, _, n, _) = self.unmatched(f);
                            old.skip(n)
                        });
                        let to = fields().flat_map(|f| {
                            let (_, new, n, _) = self.unmatched(f);
                            new.skip(n)
                        });
                        matches.extend(
                            to.zip(from)
                                .take(extra)
                                .map(|(new, old)| (new, old, repeated)),
                        );
                    }
                }
            }
        }
        self.splits(&scopes, &mut matches);
        drop(self.windows);
        matches.sort_unstable_by_key(|(new, old, _)| {
            (new.width, new.segment, old.segment, new.word, old.word)
        });
        let mut runs = vec![];
        for run in matches.chunk_by(|(a, b, _), (c, d, _)| {
            a.width == WORDS
                && c.width == WORDS
                && a.segment == c.segment
                && b.segment == d.segment
                && a.word + 1 == c.word
                && b.word + 1 == d.word
        }) {
            let (new, old, _) = run[0];
            runs.push((new, old, new.width + run.len() - 1, run.iter().any(|p| p.2)));
        }
        drop(matches);
        // A whole line can also form part of a longer reflowed match.
        // Retain the longer result without emitting its component lines.
        runs.sort_unstable_by_key(|(new, old, words, _)| {
            (new.segment, new.word, std::cmp::Reverse(*words), *old)
        });
        let mut through = None;
        let mut output = Budget::new(32 << 20);
        let mut gaps = vec![];
        for (new, old, words, ambiguous) in runs {
            let end = (new.segment, new.word + words);
            if words < WORDS && through.is_some_and(|p| p >= end) {
                continue;
            }
            through = through.max(Some(end));
            let (left, right) = (&self.segments[old.segment], &self.segments[new.segment]);
            output.charge(
                512 + left.path.len()
                    + right.path.len()
                    + left.pointer.as_ref().map_or(0, String::len)
                    + right.pointer.as_ref().map_or(0, String::len),
                "coverage report",
            )?;
            for id in &left.claims {
                output.charge(id.len() + 48, "coverage claims")?;
            }
            gaps.push(CoverageGap {
                previous: left.location(old.word, words)?,
                current: right.location(new.word, words)?,
                claims: left.claims.iter().map(|&s| s.to_owned()).collect(),
                words,
                ambiguous,
            });
        }
        gaps.sort_by(|a, b| (&a.current, &a.previous).cmp(&(&b.current, &b.previous)));
        Ok(gaps)
    }

    fn class(&self, p: Place) -> (bool, bool) {
        let segment = &self.segments[p.segment];
        (segment.before, !segment.claims.is_empty())
    }

    fn unmatched<'b>(
        &'b self,
        group: &'b [(Phrase, Place)],
    ) -> (
        impl Iterator<Item = Place> + 'b,
        impl Iterator<Item = Place> + 'b,
        usize,
        bool,
    ) {
        let mut counts = [[0usize; 2]; 2];
        for &(_, p) in group {
            let (old, covered) = self.class(p);
            counts[old as usize][covered as usize] += 1;
        }
        let [[new_free, new_owned], [old_free, old_owned]] = counts;
        let n = crate::policy::lost_passages(old_owned, old_free, new_owned, new_free);
        let sites = |side| {
            group
                .iter()
                .map(|&(_, p)| p)
                .filter(move |p| self.class(*p) == side)
        };
        let from = sites((true, true)).skip(new_owned);
        let to = sites((false, false)).skip(old_free);
        (from, to, n, old_owned > 1 || new_free > 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_words_pay_for_positions_but_share_the_vocabulary() {
        let index = |text: &str| {
            let mut index = Index::default();
            let mut budget = Budget::new(96 * 1024);
            let raw = serde_json::to_string(text).unwrap();
            index.fields("captions.json", &raw, &Layout::default(), true, &mut budget)?;
            Ok::<_, anyhow::Error>(index.windows.len())
        };
        let words = "check".to_owned() + &" check".repeat(799);
        assert_eq!(index(&words).unwrap(), 800 - WORDS + 1);
        assert!(index(&words.repeat(4)).is_err());
        let distinct = (0..800)
            .map(|n| format!("id{n:03}"))
            .collect::<Vec<_>>()
            .join(" ");
        assert_eq!(distinct.len(), words.len());
        assert!(index(&distinct).is_err());
    }

    #[test]
    fn charge_a_repeated_pointer_prefix_at_every_field() {
        let name = "x".repeat(256);
        let input = serde_json::json!({name: vec!["PRIVATE"; 20]}).to_string();
        let mut index = Index::default();
        let err = index
            .fields(
                "captions.json",
                &input,
                &Layout::default(),
                false,
                &mut Budget::new(4096),
            )
            .unwrap_err();
        assert!(err.to_string().contains("scan budget"));
        assert!(!err.to_string().contains("PRIVATE"));
        assert!((2..=5).contains(&index.segments.len()));
    }
}
