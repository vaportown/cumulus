//! File discovery, glob filtering, retired-name/marker/synonym scanning, and git diff line tracking.

use crate::spec::{
    index::sanitized_git,
    pattern::{IgnorePattern, inside_match},
    words::{identifier_at, matches, split_token, token_bounds, words, words_in_range},
};
use crate::storage::Root;
use aho_corasick::{AhoCorasick, AhoCorasickBuilder, Input, MatchKind};
use indexmap::IndexMap;
use regex::{Regex, RegexBuilder};
use rustix::fd::OwnedFd;
use rustix::io::Errno;
use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::Path;
use std::sync::LazyLock;

pub const MAX_BYTES: u64 = 2 * 1024 * 1024;
pub const SNIFF_BYTES: usize = 8192;
const SKIP_DIRS: &[&str] = &[".git", ".spec"];

static RAW_MARKER_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"spec\[(impl|verify|ref) ([^\]\n]*)\]").unwrap());
static HUNK_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^@@ -[0-9]+(?:,[0-9]+)? \+([0-9]+)(?:,[0-9]+)? @@").unwrap());

#[derive(Clone, Debug)]
pub struct Glob {
    pub pattern: String,
    regex: Regex,
}

impl Glob {
    pub fn new(pattern: &str) -> Self {
        let mut p = pattern.trim();
        while let Some(rest) = p.strip_prefix("./") {
            p = rest;
        }
        p = p.trim_end_matches('/');
        let chars: Vec<char> = p.chars().collect();
        let mut out = String::from(r"(?s)\A");
        let mut i = 0;
        while i < chars.len() {
            if i + 3 <= chars.len() && chars[i] == '*' && chars[i + 1] == '*' && chars[i + 2] == '/'
            {
                out.push_str("(?:.*/)?");
                i += 3;
            } else if i + 2 <= chars.len() && chars[i] == '*' && chars[i + 1] == '*' {
                out.push_str(".*");
                i += 2;
            } else if chars[i] == '*' {
                out.push_str("[^/]*");
                i += 1;
            } else if chars[i] == '?' {
                out.push_str("[^/]");
                i += 1;
            } else {
                out.push_str(&regex::escape(&chars[i].to_string()));
                i += 1;
            }
        }
        out.push_str(r"\z");
        Self {
            pattern: pattern.to_owned(),
            regex: Regex::new(&out).expect("valid glob regex"),
        }
    }

    pub fn matches(&self, path: &str) -> bool {
        let trimmed = path.trim_end_matches('/');
        let parts: Vec<&str> = trimmed.split('/').collect();
        let mut prefix = String::with_capacity(trimmed.len());
        for (idx, part) in parts.iter().enumerate() {
            if idx > 0 {
                prefix.push('/');
            }
            prefix.push_str(part);
            if self.regex.is_match(&prefix) {
                return true;
            }
        }
        false
    }
}

pub fn bad_pattern(pattern: &str) -> Option<&'static str> {
    if pattern.trim().is_empty() {
        return Some("is empty");
    }
    let bytes = pattern.as_bytes();
    if pattern.starts_with('/')
        || (bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':')
    {
        return Some("is absolute");
    }
    if pattern.split('/').any(|seg| seg == "..") {
        return Some("leaves the repository");
    }
    None
}

pub fn select(paths: &[String], include: Option<&[String]>, exclude: &[String]) -> Vec<String> {
    let inc: Option<Vec<Glob>> = include.map(|list| list.iter().map(|p| Glob::new(p)).collect());
    let exc: Vec<Glob> = exclude.iter().map(|p| Glob::new(p)).collect();
    let mut chosen = Vec::new();
    for path in paths {
        if let Some(inc_globs) = &inc
            && !inc_globs.iter().any(|g| g.matches(path))
        {
            continue;
        }
        if exc.iter().any(|g| g.matches(path)) {
            continue;
        }
        chosen.push(path.clone());
    }
    chosen
}

pub fn git_files(root: &Path, untracked: bool) -> Option<Vec<String>> {
    let probe = sanitized_git(root)
        .args(["rev-parse", "--is-inside-work-tree"])
        .output()
        .ok()?;
    if !probe.status.success() || probe.stdout.trim_ascii() != b"true" {
        return None;
    }
    let mut cmd = sanitized_git(root);
    cmd.args([
        "-c",
        "core.quotepath=off",
        "-c",
        "core.precomposeUnicode=false",
        "ls-files",
        "-z",
        "--cached",
    ]);
    if untracked {
        cmd.args(["--others", "--exclude-standard"]);
    }
    let out = cmd.output().ok()?;
    if !out.status.success() {
        return None;
    }
    let mut paths = BTreeSet::new();
    for entry in out.stdout.split(|&b| b == 0) {
        if !entry.is_empty() {
            paths.insert(std::str::from_utf8(entry).ok()?.to_owned());
        }
    }
    Some(paths.into_iter().collect())
}

pub fn walk_files(root: &Path) -> Vec<String> {
    fn visit(base: &Path, dir: &Path, found: &mut Vec<String>) {
        let Ok(rd) = std::fs::read_dir(dir) else {
            return;
        };
        let mut entries: Vec<_> = rd.filter_map(Result::ok).collect();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            let name = entry.file_name();
            let name_lossy = name.to_string_lossy();
            if ft.is_dir() {
                if SKIP_DIRS.contains(&name_lossy.as_ref()) {
                    continue;
                }
                visit(base, &entry.path(), found);
            } else if let Ok(rel) = entry.path().strip_prefix(base) {
                // A lossy conversion can name a different file.
                if let Some(path) = rel.to_str() {
                    found.push(path.to_owned());
                }
            }
        }
    }
    let mut found = Vec::new();
    visit(root, root, &mut found);
    found.sort();
    found
}

/// A source archive has no Git metadata, so its files define the snapshot.
/// In a checkout, a failed listing must never admit untracked evidence.
pub fn try_list_files(root: &Path, untracked: bool) -> super::SpecResult<Vec<String>> {
    let paths = match git_files(root, untracked) {
        Some(paths) => paths,
        None if root
            .ancestors()
            .any(|dir| match std::fs::symlink_metadata(dir.join(".git")) {
                Ok(_) => true,
                Err(err) => err.kind() != std::io::ErrorKind::NotFound,
            }) =>
        {
            return Err(super::Fatal::one(super::Problem::new(
                ".git",
                1,
                "could not list tracked files",
                "check that Git is on PATH and git ls-files returns UTF-8 paths in this checkout",
            )));
        }
        None => walk_files(root),
    };
    Ok(paths
        .into_iter()
        .filter(|p| !p.split('/').any(|seg| SKIP_DIRS.contains(&seg)))
        .collect())
}

/// For callers that can handle an empty listing on failure. Checks and
/// verification reports use `try_list_files` to propagate discovery errors.
pub fn list_files(root: &Path, untracked: bool) -> Vec<String> {
    try_list_files(root, untracked).unwrap_or_default()
}

pub fn read_text(root: &Path, path: &str) -> Result<String, &'static str> {
    let Ok(Root::Disk { dir, .. }) = Root::open(root) else {
        return Err("missing");
    };
    read_relative(&dir, path)
}

fn read_relative(dir: &OwnedFd, path: &str) -> Result<String, &'static str> {
    let data = read_bounded(dir, path, MAX_BYTES)?;
    if data[..data.len().min(SNIFF_BYTES)].contains(&0) {
        return Err("binary");
    }
    Ok(String::from_utf8_lossy(&data).into_owned())
}

// Keep the original bytes for pin comparisons. Opening each directory without
// following links also prevents a moved parent from redirecting a proof.
pub(super) fn read_bytes(root: &Path, path: &str, limit: u64) -> Result<Vec<u8>, &'static str> {
    let Ok(Root::Disk { dir, .. }) = Root::open(root) else {
        return Err("missing");
    };
    read_bounded(&dir, path, limit)
}

fn read_bounded(dir: &OwnedFd, path: &str, limit: u64) -> Result<Vec<u8>, &'static str> {
    let file = match Root::open_relative(dir, path) {
        Ok(Some(file)) => file,
        Err(err)
            if matches!(
                err.downcast_ref::<Errno>(),
                Some(&Errno::LOOP | &Errno::NOTDIR)
            ) =>
        {
            return Err("link");
        }
        _ => return Err("missing"),
    };
    let meta = file.metadata().map_err(|_| "missing")?;
    if !meta.is_file() {
        return Err("missing");
    }
    if meta.len() > limit {
        return Err("large");
    }
    let mut data = Vec::new();
    file.take(limit + 1)
        .read_to_end(&mut data)
        .map_err(|_| "missing")?;
    if data.len() as u64 > limit {
        return Err("large");
    }
    Ok(data)
}

#[derive(Clone, Debug)]
pub struct NameRule {
    pub name: String,
    pub term: String,
    pub since: String,
    pub kept: Option<String>,
    pub ignore: Vec<IgnorePattern>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RetiredOccurrence {
    pub name: String,
    pub path: String,
    pub line: usize,
    pub identifier: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Marker {
    pub verb: String,
    pub inner: String,
    pub path: String,
    pub line: usize,
}

#[derive(Clone, Debug, Default)]
pub struct ScanResult {
    pub files: usize,
    pub skipped: BTreeMap<String, Vec<String>>,
    pub occurrences: Vec<RetiredOccurrence>,
    pub excepted: BTreeMap<String, usize>,
    pub exceptions_used: BTreeSet<usize>,
    pub markers: Vec<Marker>,
    pub synonyms: BTreeMap<(String, String), Vec<(String, usize)>>,
}

enum CandidateMatcher {
    Ascii(AhoCorasick),
    Unicode(Regex),
}

impl CandidateMatcher {
    fn find_at(&self, text: &str, pos: usize) -> Option<(usize, usize)> {
        match self {
            Self::Ascii(ac) => ac
                .find(Input::new(text).span(pos..text.len()))
                .map(|m| (m.start(), m.end())),
            Self::Unicode(re) => re.find_at(text, pos).map(|m| (m.start(), m.end())),
        }
    }
}

pub struct Scanner {
    rules: IndexMap<String, NameRule>,
    single: IndexMap<String, Vec<(String, String)>>,
    multi: IndexMap<String, Vec<(String, String, Vec<String>)>>,
    longest: usize,
    exceptions: Vec<(String, Glob)>,
    candidates: Option<CandidateMatcher>,
}

impl Scanner {
    pub fn new(
        rules: Vec<NameRule>,
        synonyms: Vec<(String, String)>,
        exceptions: Vec<(String, Glob)>,
    ) -> Self {
        let mut rule_map = IndexMap::new();
        for r in rules {
            rule_map.insert(r.name.clone(), r);
        }
        let mut single: IndexMap<String, Vec<(String, String)>> = IndexMap::new();
        let mut multi: IndexMap<String, Vec<(String, String, Vec<String>)>> = IndexMap::new();
        let mut longest = 0usize;
        for (term, phrase) in synonyms {
            let parts: Vec<String> = words(&phrase).into_iter().map(|(w, _, _)| w).collect();
            if parts.is_empty() {
                continue;
            }
            if parts.len() == 1 {
                single
                    .entry(parts[0].clone())
                    .or_default()
                    .push((term, phrase));
            } else {
                longest = longest.max(parts.len());
                multi
                    .entry(parts[0].clone())
                    .or_default()
                    .push((term, phrase, parts));
            }
        }
        let mut firsts: Vec<String> = rule_map
            .keys()
            .chain(single.keys())
            .chain(multi.keys())
            .cloned()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        firsts.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
        let candidates = if firsts.is_empty() {
            None
        } else if firsts.iter().all(|w| w.is_ascii()) {
            Some(CandidateMatcher::Ascii(
                AhoCorasickBuilder::new()
                    .ascii_case_insensitive(true)
                    .match_kind(MatchKind::LeftmostLongest)
                    .build(&firsts)
                    .expect("valid Aho-Corasick candidate matcher"),
            ))
        } else {
            let alt = firsts
                .iter()
                .map(|w| regex::escape(w))
                .collect::<Vec<_>>()
                .join("|");
            Some(CandidateMatcher::Unicode(
                RegexBuilder::new(&alt)
                    .case_insensitive(true)
                    .build()
                    .expect("valid candidate alternation"),
            ))
        };
        Self {
            rules: rule_map,
            single,
            multi,
            longest,
            exceptions,
            candidates,
        }
    }

    pub fn scan(&self, root: &Path, paths: &[String]) -> ScanResult {
        self.try_scan(root, paths).unwrap_or_default()
    }

    pub fn try_scan(&self, root: &Path, paths: &[String]) -> super::SpecResult<ScanResult> {
        let mut result = ScanResult::default();
        let Ok(Root::Disk { dir, .. }) = Root::open(root) else {
            return Err(super::Fatal::one(super::Problem::new(
                ".",
                1,
                "cannot open the product directory",
                "check the directory and read permissions",
            )));
        };
        for path in paths {
            match read_relative(&dir, path) {
                Ok(text) => {
                    result.files += 1;
                    self.scan_text(path, &text, &mut result);
                }
                Err(skip) => {
                    if matches!(skip, "large" | "binary" | "link") {
                        result
                            .skipped
                            .entry(skip.to_owned())
                            .or_default()
                            .push(path.clone());
                    }
                }
            }
        }
        self.scan_paths(paths, &mut result);
        Ok(result)
    }

    fn is_excepted(&self, name: &str, path: &str, result: &mut ScanResult) -> bool {
        let mut hit = false;
        for (i, (ex_name, glob)) in self.exceptions.iter().enumerate() {
            if ex_name == name && glob.matches(path) {
                result.exceptions_used.insert(i);
                hit = true;
            }
        }
        hit
    }

    fn matching_exceptions_for_path(&self, path: &str) -> BTreeMap<String, Vec<usize>> {
        let mut by_name: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for (i, (ex_name, glob)) in self.exceptions.iter().enumerate() {
            if glob.matches(path) {
                by_name.entry(ex_name.clone()).or_default().push(i);
            }
        }
        by_name
    }

    fn record_with_cache(
        &self,
        rule: &NameRule,
        path: &str,
        line: usize,
        identifier: &str,
        path_exceptions: &BTreeMap<String, Vec<usize>>,
        result: &mut ScanResult,
    ) {
        if let Some(indices) = path_exceptions.get(&rule.name) {
            for &idx in indices {
                result.exceptions_used.insert(idx);
            }
            *result.excepted.entry(rule.name.clone()).or_default() += 1;
        } else {
            result.occurrences.push(RetiredOccurrence {
                name: rule.name.clone(),
                path: path.to_owned(),
                line,
                identifier: identifier.to_owned(),
            });
        }
    }

    fn record(
        &self,
        rule: &NameRule,
        path: &str,
        line: usize,
        identifier: &str,
        result: &mut ScanResult,
    ) {
        if self.is_excepted(&rule.name, path, result) {
            *result.excepted.entry(rule.name.clone()).or_default() += 1;
        } else {
            result.occurrences.push(RetiredOccurrence {
                name: rule.name.clone(),
                path: path.to_owned(),
                line,
                identifier: identifier.to_owned(),
            });
        }
    }

    pub fn scan_paths(&self, paths: &[String], result: &mut ScanResult) {
        if self.rules.is_empty() {
            return;
        }
        let mut items = BTreeSet::new();
        for path in paths {
            let parts: Vec<&str> = path.split('/').collect();
            for k in 1..parts.len() {
                items.insert(format!("{}/", parts[..k].join("/")));
            }
            items.insert(path.clone());
        }
        for item in items {
            let trimmed = item.trim_end_matches('/');
            let name = trimmed.rsplit('/').next().unwrap_or(trimmed);
            for (word, a, b) in words(name) {
                let Some(hit) = self.retired(&word) else {
                    continue;
                };
                if inside_match(&hit.ignore, name, a, b) {
                    continue;
                }
                self.record(hit, &item, 0, name, result);
            }
        }
    }

    pub fn scan_text(&self, path: &str, text: &str, result: &mut ScanResult) {
        let has_marker = text.contains("spec[");
        let first = self.candidates.as_ref().and_then(|re| re.find_at(text, 0));
        if !has_marker && first.is_none() {
            return;
        }
        let newlines: Vec<usize> = text
            .bytes()
            .enumerate()
            .filter_map(|(i, b)| (b == b'\n').then_some(i))
            .collect();
        let line_of = |pos: usize| newlines.partition_point(|&nl| nl < pos) + 1;
        let line_span = |number: usize| -> (usize, usize) {
            let start = if number > 1 {
                newlines[number - 2] + 1
            } else {
                0
            };
            let end = newlines.get(number - 1).copied().unwrap_or(text.len());
            (start, end)
        };

        if has_marker {
            let mut search_at = 0;
            while let Some(caps) = RAW_MARKER_RE.captures_at(text, search_at) {
                let full = caps.get(0).unwrap();
                let start = full.start();
                let preceded_by_word = text[..start]
                    .chars()
                    .next_back()
                    .is_some_and(|c| c.is_alphanumeric() || c == '_');
                if preceded_by_word {
                    search_at = start + 5;
                    continue;
                }
                result.markers.push(Marker {
                    verb: caps[1].to_owned(),
                    inner: caps[2].to_owned(),
                    path: path.to_owned(),
                    line: line_of(start),
                });
                search_at = full.end();
            }
        }

        let Some((first_start, _)) = first else {
            return;
        };
        let candidates = self.candidates.as_ref().unwrap();
        let path_exceptions = self.matching_exceptions_for_path(path);
        let mut ignore_spans: BTreeMap<(usize, String), Vec<(usize, usize)>> = BTreeMap::new();
        let mut seen_tokens = BTreeSet::new();
        let mut pos = first_start;
        let bytes = text.as_bytes();

        while let Some((m_start, m_end)) = candidates.find_at(text, pos) {
            // Fast skip 1 (left boundary): a split sub-word never begins at an ASCII lowercase
            // letter preceded by an ASCII letter (e.g., "log" inside "catalog").
            if m_start > 0
                && bytes[m_start].is_ascii_lowercase()
                && bytes[m_start - 1].is_ascii_alphabetic()
            {
                pos = m_start + 1;
                continue;
            }
            // Fast skip 2 (right boundary): under LeftmostLongest, when the matched candidate
            // begins with an ASCII letter, has only ASCII lowercase letters after its first byte,
            // is not preceded by non-ASCII UTF-8, and is immediately followed by ASCII lowercase
            // letters other than "", "s", or "es" (e.g., "lab" in "label" or "Lab" in "Label"),
            // no candidate or its -s/-es plural can match that sub-word. Digit-ending matches
            // (e.g., "2" in "2nd") and multi-capital prefixes (e.g., "HTTPS" in "HTTPServer" or
            // "HTTp" in "HTTpserver") are never skipped here because `split_token` splits them.
            if matches!(self.candidates, Some(CandidateMatcher::Ascii(_)))
                && m_end > m_start
                && m_end < bytes.len()
                && (m_start == 0 || bytes[m_start - 1] < 0x80)
                && bytes[m_start].is_ascii_alphabetic()
                && bytes[m_start + 1..m_end].iter().all(u8::is_ascii_lowercase)
                && bytes[m_end].is_ascii_lowercase()
            {
                let rest = &bytes[m_end..];
                let ok_s = rest[0] == b's' && (rest.len() == 1 || !rest[1].is_ascii_lowercase());
                let ok_es =
                    rest.starts_with(b"es") && (rest.len() == 2 || !rest[2].is_ascii_lowercase());
                if !ok_s && !ok_es {
                    pos = m_start + 1;
                    continue;
                }
            }
            let (a, b) = token_bounds(text, m_start);
            pos = b.max(m_end);
            if a == b || !seen_tokens.insert(a) {
                continue;
            }
            let token = &text[a..b];
            for (wa, wb) in split_token(token) {
                let word = token[wa..wb].to_lowercase();
                let start = a + wa;
                let end = a + wb;
                if let Some(hit) = self.retired(&word) {
                    let number = line_of(start);
                    let (s, e) = line_span(number);
                    let key = (number, hit.name.clone());
                    let spans = ignore_spans.entry(key).or_insert_with(|| {
                        let raw_line = &text[s..e];
                        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
                        hit.ignore
                            .iter()
                            .flat_map(|p| p.find_nonempty_spans(line))
                            .collect()
                    });
                    let inside = spans
                        .iter()
                        .any(|&(ms, me)| ms <= start - s && end - s <= me);
                    if !inside {
                        self.record_with_cache(
                            hit,
                            path,
                            number,
                            identifier_at(text, start, end),
                            &path_exceptions,
                            result,
                        );
                    }
                }

                let single_hits = self
                    .single
                    .get(&word)
                    .filter(|v| !v.is_empty())
                    .or_else(|| self.plural_single(&word));
                if let Some(entries) = single_hits {
                    let number = line_of(start);
                    for (term, phrase) in entries {
                        result
                            .synonyms
                            .entry((term.clone(), phrase.clone()))
                            .or_default()
                            .push((path.to_owned(), number));
                    }
                }

                if let Some(multi_entries) = self.multi.get(&word) {
                    let number = line_of(start);
                    let (_, e) = line_span(number);
                    let following = take_words_bounded(text, start, e, self.longest);
                    for (term, phrase, parts) in multi_entries {
                        if following.len() >= parts.len()
                            && (0..parts.len()).all(|k| matches(&following[k], &parts[k]))
                        {
                            result
                                .synonyms
                                .entry((term.clone(), phrase.clone()))
                                .or_default()
                                .push((path.to_owned(), number));
                        }
                    }
                }
            }
        }
    }

    fn retired(&self, word: &str) -> Option<&NameRule> {
        if let Some(rule) = self.rules.get(word) {
            return Some(rule);
        }
        if let Some(stem) = word.strip_suffix('s')
            && let Some(rule) = self.rules.get(stem)
        {
            return Some(rule);
        }
        if let Some(stem) = word.strip_suffix("es")
            && let Some(rule) = self.rules.get(stem)
        {
            return Some(rule);
        }
        None
    }

    fn plural_single(&self, word: &str) -> Option<&Vec<(String, String)>> {
        if let Some(stem) = word.strip_suffix('s')
            && let Some(v) = self.single.get(stem)
        {
            return Some(v);
        }
        if let Some(stem) = word.strip_suffix("es")
            && let Some(v) = self.single.get(stem)
        {
            return Some(v);
        }
        None
    }
}

/// Extract at most `limit` lowercased words from `text[start..end]` without scanning
/// the rest of the line once `limit` words have been collected.
fn take_words_bounded(text: &str, start: usize, end: usize, limit: usize) -> Vec<String> {
    if limit == 0 || start >= end {
        return Vec::new();
    }
    let slice = &text[start..end];
    let mut out = Vec::with_capacity(limit);
    let mut token_start: Option<usize> = None;
    for (idx, ch) in slice.char_indices() {
        if ch.is_alphanumeric() {
            if token_start.is_none() {
                token_start = Some(idx);
            }
        } else if let Some(ts) = token_start.take() {
            for (w, _, _) in words_in_range(slice, ts, idx) {
                out.push(w);
                if out.len() >= limit {
                    return out;
                }
            }
        }
    }
    if let Some(ts) = token_start {
        for (w, _, _) in words_in_range(slice, ts, slice.len()) {
            out.push(w);
            if out.len() >= limit {
                return out;
            }
        }
    }
    out
}

pub fn git_path(text: &str) -> String {
    if !(text.starts_with('"') && text.ends_with('"') && text.len() >= 2) {
        return text.to_owned();
    }
    let inner = &text.as_bytes()[1..text.len() - 1];
    let mut out = Vec::with_capacity(inner.len());
    let mut i = 0;
    while i < inner.len() {
        if inner[i] == b'\\' && i + 1 < inner.len() {
            let nxt = inner[i + 1];
            let esc = match nxt {
                b'a' => Some(7u8),
                b'b' => Some(8),
                b't' => Some(9),
                b'n' => Some(10),
                b'v' => Some(11),
                b'f' => Some(12),
                b'r' => Some(13),
                b'"' => Some(b'"'),
                b'\\' => Some(b'\\'),
                _ => None,
            };
            if let Some(byte) = esc {
                out.push(byte);
                i += 2;
                continue;
            }
            if i + 4 <= inner.len() && inner[i + 1..i + 4].iter().all(|b| matches!(b, b'0'..=b'7'))
            {
                let oct = std::str::from_utf8(&inner[i + 1..i + 4]).unwrap();
                if let Ok(val) = u8::from_str_radix(oct, 8) {
                    out.push(val);
                    i += 4;
                    continue;
                }
            }
        }
        out.push(inner[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn header_path(text: &str, prefix: &str) -> Option<String> {
    let trimmed = text.strip_suffix('\t').unwrap_or(text);
    let unquoted = git_path(trimmed);
    unquoted.strip_prefix(prefix).map(str::to_owned)
}

#[derive(Clone, Debug)]
pub enum AddedSet {
    Lines(BTreeSet<usize>),
    All,
}

impl AddedSet {
    pub fn contains(&self, line: usize) -> bool {
        match self {
            Self::Lines(set) => set.contains(&line),
            Self::All => true,
        }
    }
}

pub fn added_lines(root: &Path, reference: &str) -> Result<BTreeMap<String, AddedSet>, String> {
    if reference.is_empty() || reference.starts_with('-') {
        return Err("invalid revision".to_owned());
    }
    let out = sanitized_git(root)
        .args([
            "-c",
            "core.quotepath=off",
            "diff",
            "--no-color",
            "--no-ext-diff",
            "--unified=0",
            "--relative",
            reference,
            "--",
        ])
        .output()
        .map_err(|err| err.to_string())?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        let first = stderr
            .trim()
            .lines()
            .next()
            .map(str::to_owned)
            .unwrap_or_else(|| format!("git exited with code {}", out.status.code().unwrap_or(1)));
        return Err(first);
    }

    let mut added: BTreeMap<String, AddedSet> = BTreeMap::new();
    let insert_line = |map: &mut BTreeMap<String, AddedSet>, key: &str, ln: usize| match map
        .entry(key.to_owned())
        .or_insert_with(|| AddedSet::Lines(BTreeSet::new()))
    {
        AddedSet::Lines(set) => {
            set.insert(ln);
        }
        AddedSet::All => {}
    };

    let mut current_path: Option<String> = None;
    let mut line = 0usize;
    let mut new_file = false;
    let diff_text = String::from_utf8_lossy(&out.stdout);
    for raw in diff_text.split('\n') {
        if raw.starts_with("diff --git ") {
            current_path = None;
            new_file = false;
            continue;
        }
        if raw.starts_with("new file mode")
            || raw.starts_with("copy to ")
            || raw.starts_with("rename to ")
        {
            new_file = true;
            if let Some(rest) = raw
                .strip_prefix("copy to ")
                .or_else(|| raw.strip_prefix("rename to "))
            {
                let target = git_path(rest);
                insert_line(&mut added, &target, 0);
            }
            continue;
        }
        if let Some(rest) = raw.strip_prefix("+++ ") {
            current_path = header_path(rest, "b/");
            if let Some(ref p) = current_path
                && new_file
            {
                insert_line(&mut added, p, 0);
            }
            continue;
        }
        if raw.starts_with("@@") {
            line = HUNK_RE
                .captures(raw)
                .and_then(|c| c[1].parse::<usize>().ok())
                .unwrap_or(0);
            continue;
        }
        let Some(ref p) = current_path else {
            continue;
        };
        if raw.starts_with('+') {
            insert_line(&mut added, p, line);
            line += 1;
        } else if raw.starts_with(' ') {
            line += 1;
        }
    }

    if let Ok(others) = sanitized_git(root)
        .args([
            "-c",
            "core.quotepath=off",
            "ls-files",
            "-z",
            "--others",
            "--exclude-standard",
        ])
        .output()
        && others.status.success()
    {
        for entry in others.stdout.split(|&b| b == 0) {
            if !entry.is_empty() {
                added.insert(String::from_utf8_lossy(entry).into_owned(), AddedSet::All);
            }
        }
    }

    Ok(added)
}
