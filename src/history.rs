//! Read only the selected paths. Git receives fixed arguments and object
//! names. A missing path and a missing object in an incomplete clone differ.
use crate::storage::{Budget, MAX_FILE, normalize, validate_path};
use anyhow::{Context, Result, ensure};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{BufRead, BufReader, Read, Write},
    path::Path,
    process::{Child, Command, Stdio},
};

fn git(root: &Path) -> Command {
    let mut cmd = Command::new("git");
    cmd.current_dir(root)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env_remove("GIT_OBJECT_DIRECTORY")
        .env_remove("GIT_ALTERNATE_OBJECT_DIRECTORIES")
        .env_remove("GIT_COMMON_DIR")
        .env_remove("GIT_PREFIX")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_ALLOW_PROTOCOL", "")
        .args([
            "--no-pager",
            "--literal-pathspecs",
            "-c",
            "protocol.allow=never",
            "-c",
            "core.fsmonitor=false",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    cmd
}

// Close both pipe ends on errors as well as success, including oversized
// headers or blobs. The sole child belongs to this invocation.
struct Reader(Child);

impl Drop for Reader {
    fn drop(&mut self) {
        drop(self.0.stdin.take());
        drop(self.0.stdout.take());
        let _ = self.0.wait();
    }
}

fn output(cmd: &mut Command, limit: u64) -> Result<String> {
    let mut git = Reader(cmd.spawn().context("start Git")?);
    let mut body = String::new();
    git.0
        .stdout
        .take()
        .unwrap()
        .take(limit + 1)
        .read_to_string(&mut body)?;
    ensure!(
        body.len() as u64 <= limit,
        "Git output exceeds {limit} bytes"
    );
    ensure!(git.0.wait()?.success(), "Git command failed");
    Ok(body)
}

pub(crate) fn tracked(root: &Path) -> Result<String> {
    output(git(root).args(["ls-files", "-z"]), 32 << 20).context("list tracked documents")
}

fn oid(s: &str) -> bool {
    matches!(s.len(), 40 | 64) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn revision(root: &Path, reference: &str) -> Result<String> {
    ensure!(
        !reference.is_empty() && !reference.chars().any(char::is_control),
        "invalid revision"
    );
    let raw = output(
        git(root).args([
            "rev-parse",
            "--show-prefix",
            "--verify",
            "--end-of-options",
            &format!("{reference}^{{commit}}"),
        ]),
        8192,
    )
    .with_context(|| format!("resolve local revision {reference:?}"))?;
    let hash = raw
        .strip_prefix('\n')
        .context("run at the repository root")?
        .trim_end();
    ensure!(oid(hash), "expected one Git commit");
    Ok(hash.to_owned())
}

fn tree(
    root: &Path,
    hash: &str,
    names: &[&str],
    objects: &mut BTreeMap<String, String>,
) -> Result<()> {
    // On macOS Git can precompose even literal path arguments. Compare the
    // registry spelling with the tree bytes, including combining characters.
    let text = output(
        git(root)
            .args(["-c", "core.precomposeUnicode=false"])
            .args(["ls-tree", "-z", hash, "--"])
            .args(names),
        4 << 20,
    )
    .context("list source blobs")?;
    for entry in text.split_terminator('\0') {
        let (spec, name) = entry.split_once('\t').context("invalid tree entry")?;
        let fields: Vec<_> = spec.split(' ').collect();
        ensure!(
            matches!(fields.as_slice(), ["100644" | "100755", "blob", hash] if oid(hash)),
            "{name}: expected a regular file at the base revision"
        );
        ensure!(names.binary_search(&name).is_ok(), "unexpected tree path");
        objects.insert(name.to_owned(), fields[2].to_owned());
    }
    Ok(())
}

/// Read a set of regular UTF-8 source files at one local commit. Missing
/// paths are absent from the result. This never writes to the checkout.
pub fn read_revision(
    root: &Path,
    reference: &str,
    names: &[&str],
) -> Result<BTreeMap<String, String>> {
    let commit = revision(root, reference)?;
    let mut objects = BTreeMap::new();
    let mut chunk = Vec::new();
    let mut size = 0;
    for name in names.iter().copied().collect::<BTreeSet<_>>() {
        validate_path(name)?;
        if size + name.len() > 64 * 1024 {
            tree(root, &commit, &chunk, &mut objects)?;
            chunk.clear();
            size = 0;
        }
        chunk.push(name);
        size += name.len() + 16;
    }
    if !chunk.is_empty() {
        tree(root, &commit, &chunk, &mut objects)?;
    }
    let mut files = BTreeMap::new();
    if objects.is_empty() {
        return Ok(files);
    }
    let mut batch = Reader(
        git(root)
            .args(["cat-file", "--batch"])
            .stdin(Stdio::piped())
            .spawn()?,
    );
    let mut input = batch.0.stdin.take().unwrap();
    let mut output = BufReader::new(batch.0.stdout.take().unwrap());
    let mut budget = Budget::new(128 << 20);
    for (name, hash) in objects {
        writeln!(input, "{hash}")?;
        input.flush()?;
        let mut header = String::new();
        output.by_ref().take(256).read_line(&mut header)?;
        let size: u64 = header
            .strip_prefix(&format!("{hash} blob "))
            .and_then(|s| s.strip_suffix('\n'))
            .context("missing or invalid Git blob")?
            .parse()?;
        ensure!(size <= MAX_FILE, "{name}: base over 8 MiB");
        budget.charge(size as usize + 128, "base sources")?;
        let mut body = vec![0; size as usize + 1];
        output.read_exact(&mut body)?;
        ensure!(body.pop() == Some(b'\n'), "invalid Git blob boundary");
        files.insert(
            name.clone(),
            normalize(
                String::from_utf8(body).with_context(|| format!("{name}: base is not UTF-8"))?,
            ),
        );
    }
    drop(input);
    drop(output);
    ensure!(batch.0.wait()?.success(), "git cat-file failed");
    Ok(files)
}
