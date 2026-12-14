use crate::history;
use anyhow::{Context, Result, ensure};
use regex::Regex;
use rustix::{
    fd::OwnedFd,
    fs::{self, Mode, OFlags},
    io::Errno,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::Read,
    path::{Path, PathBuf},
    sync::LazyLock,
};

pub(crate) const MAX_FILE: u64 = 8 * 1024 * 1024;

pub(crate) struct Budget(usize);

impl Budget {
    pub fn new(bytes: usize) -> Self {
        Self(bytes)
    }

    pub fn remaining(&self) -> usize {
        self.0
    }

    pub fn charge(&mut self, bytes: usize, purpose: &str) -> Result<()> {
        self.0 = self
            .0
            .checked_sub(bytes)
            .with_context(|| format!("{purpose} exceeds the scan budget"))?;
        Ok(())
    }
}

pub(crate) fn validate_path(path: &str) -> Result<()> {
    static NONPRINTING: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"[[\p{C}\p{Z}]&&[^ ]]").unwrap());
    ensure!(
        !path.trim().is_empty()
            && path.len() <= 4096
            && !path.contains(['\\', ':'])
            && !NONPRINTING.is_match(path)
            && !path
                .split('/')
                .any(|s| matches!(s, "" | "." | "..") || s.eq_ignore_ascii_case(".git")),
        "use printable repository-relative paths: {path:?}"
    );
    Ok(())
}

pub(crate) fn normalize(s: String) -> String {
    if s.contains('\r') {
        s.replace("\r\n", "\n").replace('\r', "\n")
    } else {
        s
    }
}

pub(crate) enum Root {
    Disk { path: PathBuf, dir: OwnedFd },
    Memory(BTreeMap<String, String>),
}

// A successful openat can resolve another spelling on a case-insensitive
// volume. Git and in-memory snapshots use the exact bytes of every component.
// Inspect the descriptor name only for comparison. Never reopen that path.
fn exact_name(parent: &OwnedFd, fd: &OwnedFd, part: &str, budget: &mut Budget) -> Result<bool> {
    #[cfg(target_vendor = "apple")]
    let path = fs::getpath(fd);
    #[cfg(target_os = "linux")]
    let path = {
        use std::os::fd::AsRawFd;
        fs::readlink(format!("/proc/self/fd/{}", fd.as_raw_fd()), Vec::new())
    };
    #[cfg(any(target_vendor = "apple", target_os = "linux"))]
    if let Ok(path) = path {
        return Ok(path.as_bytes().rsplit(|&b| b == b'/').next() == Some(part.as_bytes()));
    }

    // Long absolute paths can exceed F_GETPATH's buffer. Linux containers
    // can omit procfs. Only enumerate siblings in the held directory.
    listed_name(parent, part, budget)
}

fn listed_name(parent: &OwnedFd, part: &str, budget: &mut Budget) -> Result<bool> {
    for entry in fs::Dir::read_from(parent)? {
        let entry = entry?;
        let bytes = entry.file_name().to_bytes();
        budget.charge(bytes.len() + 64, "directory entries")?;
        if bytes == part.as_bytes() {
            return Ok(true);
        }
    }
    Ok(false)
}

impl Root {
    pub fn open(path: &Path) -> Result<Self> {
        let path = path
            .canonicalize()
            .with_context(|| format!("open {}", path.display()))?;
        let dir = fs::open(
            &path,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
        )?;
        Ok(Self::Disk { path, dir })
    }

    pub fn path(&self) -> Result<&Path> {
        match self {
            Self::Disk { path, .. } => Ok(path),
            Self::Memory(_) => anyhow::bail!("Git requires a checkout"),
        }
    }

    pub fn read(&self, name: &str) -> Result<Option<String>> {
        validate_path(name)?;
        let dir = match self {
            Self::Disk { dir, .. } => dir,
            Self::Memory(files) => return Ok(files.get(name).cloned().map(normalize)),
        };
        let Some(file) = Self::open_relative(dir, name)? else {
            return Ok(None);
        };
        let meta = file.metadata()?;
        ensure!(
            meta.is_file() && meta.len() <= MAX_FILE,
            "{name}: expected a file up to 8 MiB"
        );
        let mut body = String::new();
        file.take(MAX_FILE + 1)
            .read_to_string(&mut body)
            .with_context(|| format!("read {name} as UTF-8"))?;
        ensure!(body.len() as u64 <= MAX_FILE, "{name}: file over 8 MiB");
        Ok(Some(normalize(body)))
    }

    // Both claim lookup and the spec scanner use this walk. Git paths can
    // contain punctuation excluded by the claim syntax, so enforce the path
    // boundary here separately from the registry's naming rules.
    pub(crate) fn open_relative(dir: &OwnedFd, name: &str) -> Result<Option<File>> {
        ensure!(
            !name
                .split('/')
                .any(|part| matches!(part, "" | "." | "..") || part.eq_ignore_ascii_case(".git")),
            "expected a relative path"
        );
        // Hold the directory open while resolving the next component. A
        // symlink swap between a path check and a later open cannot redirect us.
        let mut parent = None;
        let mut entries = Budget::new(32 << 20);
        let mut parts = name.split('/').peekable();
        while let Some(part) = parts.next() {
            let mut flags = OFlags::RDONLY
                | OFlags::CLOEXEC
                | OFlags::NOFOLLOW
                | OFlags::NONBLOCK
                | OFlags::NOCTTY;
            if parts.peek().is_some() {
                flags |= OFlags::DIRECTORY;
            }
            let base = parent.as_ref().unwrap_or(dir);
            let fd = match fs::openat(base, part, flags, Mode::empty()) {
                Ok(fd) => fd,
                Err(Errno::NOENT) => return Ok(None),
                Err(err) => {
                    return Err(err)
                        .with_context(|| format!("{name}: open regular files without symlinks"));
                }
            };
            if !exact_name(base, &fd, part, &mut entries)
                .with_context(|| format!("verify spelling of {name}"))?
            {
                return Ok(None);
            }
            parent = Some(fd);
        }
        let file = File::from(parent.context("empty path")?);
        Ok(Some(file))
    }

    pub fn documents(&self, patterns: &[String]) -> Result<BTreeSet<String>> {
        Self::expand_documents(patterns, || history::tracked(self.path()?))
    }

    // A live scan lists the index. A historical scan lists the commit's
    // tree. Use the same matcher and charge the same work for both.
    pub(crate) fn expand_documents(
        patterns: &[String],
        list: impl FnOnce() -> Result<String>,
    ) -> Result<BTreeSet<String>> {
        let tracked = if patterns.iter().any(|p| p.contains('*')) {
            list()?
        } else {
            String::new()
        };
        let mut names = BTreeSet::new();
        let mut work = Budget::new(1 << 30);
        for pattern in patterns {
            if !pattern.contains('*') {
                names.insert(pattern.clone());
                continue;
            }
            let matcher = glob(pattern)?;
            let mut found = false;
            for name in tracked.split_terminator('\0') {
                work.charge(name.len() + 1, "document expansion")?;
                if matcher.is_match(name) {
                    ensure!(
                        name.len() <= 4096,
                        "matched document path exceeds 4096 bytes"
                    );
                    validate_path(name)?;
                    found = true;
                    names.insert(name.to_owned());
                }
            }
            ensure!(found, "{pattern}: no tracked documents");
        }
        Ok(names)
    }
}

// fnmatch uses a case-sensitive star that crosses directory boundaries. Build
// a bounded automaton, including shell-style character ranges and negation.
pub(crate) fn glob(pattern: &str) -> Result<Regex> {
    let chars: Vec<char> = pattern.chars().collect();
    let mut out = String::from(r"(?s)\A");
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        i += 1;
        match c {
            '*' => {
                out.push_str(".*");
                while chars.get(i) == Some(&'*') {
                    i += 1;
                }
            }
            '?' => out.push('.'),
            '[' => {
                let negated = chars.get(i) == Some(&'!');
                let start = i + usize::from(negated);
                let next = start + usize::from(chars.get(start) == Some(&']'));
                let Some(end) = (next..chars.len()).find(|j| chars[*j] == ']') else {
                    out.push_str(r"\[");
                    continue;
                };
                let mut ranges = String::new();
                i = start;
                while i < end {
                    let lo = chars[i];
                    if i + 2 < end && chars[i + 1] == '-' {
                        let hi = chars[i + 2];
                        if lo <= hi {
                            ranges
                                .push_str(&format!(r"\x{{{:x}}}-\x{{{:x}}}", lo as u32, hi as u32));
                        }
                        i += 3;
                    } else {
                        ranges.push_str(&format!(r"\x{{{:x}}}", lo as u32));
                        i += 1;
                    }
                }
                i = end + 1;
                if ranges.is_empty() {
                    out.push_str(if negated { "." } else { r"[a&&b]" });
                } else {
                    out.push_str(if negated { "[^" } else { "[" });
                    out.push_str(&ranges);
                    out.push(']');
                }
            }
            _ => out.push_str(&regex::escape(&c.to_string())),
        }
    }
    out.push_str(r"\z");
    Ok(Regex::new(&out)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn document_expansion_lists_only_for_stars_and_uses_exact_spelling() {
        let literal = "notes[1]?.md".to_owned();
        assert_eq!(
            Root::expand_documents(std::slice::from_ref(&literal), || panic!("unexpected list"))
                .unwrap(),
            BTreeSet::from([literal])
        );
        let names = Root::expand_documents(&["[a-b]*/?.md".into(), "a/*.md".into()], || {
            Ok("a/nested/é.md\0a/nested/e\u{301}.md\0b/x.md\0B/y.md\0c/z.md\0".into())
        })
        .unwrap();
        assert_eq!(
            names,
            BTreeSet::from([
                "a/nested/é.md".into(),
                "a/nested/e\u{301}.md".into(),
                "b/x.md".into()
            ])
        );
        let long = "a".repeat(4097);
        let error = Root::expand_documents(&["*".into()], || Ok(long)).unwrap_err();
        assert!(error.to_string().len() < 100);
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(96))]
        #[test]
        fn disk_paths_match_in_memory_paths(
            dir in "[A-Za-z]{1,12}", stem in "[A-Za-z]{1,12}",
            suffix in prop::sample::select(vec!["", "é", "e\u{301}", "リンゴ", "ß", "Ω"]),
        ) {
            let tmp = tempfile::tempdir().unwrap();
            let folder = tmp.path().join(&dir);
            std::fs::create_dir(&folder).unwrap();
            let name = format!("{stem}{suffix}.md");
            std::fs::write(folder.join(&name), "body").unwrap();
            let entry = std::fs::read_dir(&folder).unwrap().next().unwrap().unwrap();
            let stored = entry.file_name().into_string().unwrap();
            let disk = Root::open(tmp.path()).unwrap();
            let memory = Root::Memory(BTreeMap::from([(format!("{dir}/{stored}"), "body".into())]));
            for parent in [&dir, &dir.to_lowercase(), &dir.to_uppercase()] {
                for file in [&stored, &name, &name.to_lowercase(), &name.to_uppercase(),
                    &format!("{stem}é.md"), &format!("{stem}e\u{301}.md")] {
                    let path = format!("{parent}/{file}");
                    prop_assert_eq!(disk.read(&path).unwrap(), memory.read(&path).unwrap(), "{}", path);
                }
            }
        }
    }

    #[test]
    fn directory_fallback_requires_exact_bytes_and_limits_work() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("HttpServer.swift"), "server").unwrap();
        let dir = fs::open(
            tmp.path(),
            OFlags::RDONLY | OFlags::DIRECTORY,
            Mode::empty(),
        )
        .unwrap();
        let mut budget = Budget::new(4096);
        assert!(listed_name(&dir, "HttpServer.swift", &mut budget).unwrap());
        assert!(!listed_name(&dir, "HTTPServer.swift", &mut budget).unwrap());
        assert!(listed_name(&dir, "HttpServer.swift", &mut Budget::new(0)).is_err());
    }
}
