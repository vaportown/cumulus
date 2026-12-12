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
        // Hold the directory open while resolving the next component. A
        // symlink swap between a path check and a later open cannot redirect us.
        let mut parent = None;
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
            let fd = match fs::openat(parent.as_ref().unwrap_or(dir), part, flags, Mode::empty()) {
                Ok(fd) => fd,
                Err(Errno::NOENT) => return Ok(None),
                Err(err) => {
                    return Err(err)
                        .with_context(|| format!("{name}: open regular files without symlinks"));
                }
            };
            parent = Some(fd);
        }
        let file = File::from(parent.context("empty path")?);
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

    pub fn documents(&self, patterns: &[String]) -> Result<BTreeSet<String>> {
        let mut names = BTreeSet::new();
        let mut tracked = None;
        let mut work = Budget::new(1 << 30);
        for pattern in patterns {
            if !pattern.contains('*') {
                names.insert(pattern.clone());
                continue;
            }
            if tracked.is_none() {
                tracked = Some(history::tracked(self.path()?)?);
            }
            let matcher = glob(pattern)?;
            let mut found = false;
            for name in tracked.as_ref().unwrap().split_terminator('\0') {
                work.charge(name.len() + 1, "document expansion")?;
                if matcher.is_match(name) {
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
