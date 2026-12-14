//! Read only the selected paths. Git receives fixed arguments and object
//! names. A missing path and a missing object in an incomplete clone differ.
use crate::{
    registry::Registry,
    storage::{Budget, MAX_FILE, Root, normalize, validate_path},
};
use anyhow::{Context, Result, ensure};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{BufRead, BufReader, Read, Write},
    path::Path,
    process::{Child, Command, Stdio},
};

mod exclusions;
pub(crate) use exclusions::exclusions;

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
    String::from_utf8(output_bytes(cmd, limit)?).context("Git output is not UTF-8")
}

fn output_bytes(cmd: &mut Command, limit: u64) -> Result<Vec<u8>> {
    let mut git = Reader(cmd.spawn().context("start Git")?);
    let mut body = Vec::new();
    git.0
        .stdout
        .take()
        .unwrap()
        .take(limit + 1)
        .read_to_end(&mut body)?;
    ensure!(
        body.len() as u64 <= limit,
        "Git output exceeds {limit} bytes"
    );
    ensure!(git.0.wait()?.success(), "Git command failed");
    Ok(body)
}

const MAX_TRACKED_BYTES: u64 = 32 << 20;

pub(crate) fn tracked(root: &Path) -> Result<String> {
    output(git(root).args(["ls-files", "-z"]), MAX_TRACKED_BYTES).context("list tracked documents")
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
    read_commit(root, &commit, &names.iter().copied().collect())
}

/// Resolve the reference once. Neither the current registry nor the index
/// determines which historical passages can lose coverage.
pub(crate) fn coverage_base(
    root: &Path,
    reference: &str,
) -> Result<(String, Registry, Root, BTreeSet<String>)> {
    ensure!(reference.len() <= 4096, "invalid revision");
    let commit = revision(root, reference)?;
    let registry = {
        let files = read_commit(root, &commit, &BTreeSet::from(["cumulus.json"]))?;
        let text = files
            .get("cumulus.json")
            .context("cumulus.json missing at the base revision")?;
        // Deserialization errors can include quote text from the registry.
        Registry::parse(text)
            .map_err(|_| anyhow::anyhow!("invalid cumulus.json at the base revision"))?
    };
    let names = Root::expand_documents(&registry.documents, || {
        output(
            git(root).args(["ls-tree", "-r", "-z", "--name-only", &commit]),
            MAX_TRACKED_BYTES,
        )
        .context("list tracked documents at the base revision")
    })?;
    let files = read_commit(root, &commit, &names)?;
    if let Some(missing) = names.iter().find(|name| !files.contains_key(*name)) {
        anyhow::bail!("{missing}: document missing at the base revision");
    }
    Ok((commit, registry, Root::Memory(files), names))
}

fn read_commit(
    root: &Path,
    commit: &str,
    names: &BTreeSet<impl AsRef<str>>,
) -> Result<BTreeMap<String, String>> {
    let mut objects = BTreeMap::new();
    let mut chunk = Vec::new();
    let mut size = 0;
    for name in names {
        let name = name.as_ref();
        validate_path(name)?;
        if size + name.len() > 64 * 1024 {
            tree(root, commit, &chunk, &mut objects)?;
            chunk.clear();
            size = 0;
        }
        chunk.push(name);
        size += name.len() + 16;
    }
    if !chunk.is_empty() {
        tree(root, commit, &chunk, &mut objects)?;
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
                String::from_utf8(body)
                    .map_err(|err| err.utf8_error())
                    .with_context(|| format!("{name}: base is not UTF-8"))?,
            ),
        );
    }
    drop(input);
    drop(output);
    ensure!(batch.0.wait()?.success(), "git cat-file failed");
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::symlink};

    fn fixture_git(root: &Path, args: &[&str]) -> String {
        output(
            git(root)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .args([
                    "-c",
                    "core.hooksPath=/dev/null",
                    "-c",
                    "commit.gpgSign=false",
                    "-c",
                    "user.name=Cumulus",
                    "-c",
                    "user.email=ci@example.org",
                ])
                .args(args),
            4096,
        )
        .unwrap()
    }

    fn commit(root: &Path, patterns: &[&str]) {
        let registry = serde_json::json!({"version":1,"documents":patterns,"claims":{
            "old":{"statement":"An example","review":"Read the source","sources":[{"path":"source"}]}
        }});
        fs::write(root.join("cumulus.json"), registry.to_string()).unwrap();
        fixture_git(root, &["add", "-A"]);
        fixture_git(root, &["commit", "-qm", "Save documents"]);
    }

    #[test]
    fn coverage_reads_only_documents_from_the_resolved_tree() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        fixture_git(root, &["init", "-q", "--template="]);
        fs::create_dir_all(root.join("docs/sub")).unwrap();
        fs::write(root.join("docs/sub/old file.md"), "first\r\nsecond\r").unwrap();
        fs::write(root.join("docs/other.md"), "other").unwrap();
        for path in ["docs/ignored.MD", "source", "cumulus.reviews.json"] {
            fs::write(root.join(path), [0xff]).unwrap();
        }
        commit(root, &["docs/*.md", "docs/other.md"]);
        let old = fixture_git(root, &["rev-parse", "HEAD"]);
        fs::rename(root.join("docs/sub/old file.md"), root.join("new.md")).unwrap();
        fs::write(root.join("docs/other.md"), "edited").unwrap();
        commit(root, &["new.md"]);
        fixture_git(root, &["replace", old.trim(), "HEAD"]);

        let (sha, registry, snapshot, names) = coverage_base(root, "HEAD^").unwrap();
        assert_eq!(sha, old.trim());
        assert_eq!(registry.documents, ["docs/*.md", "docs/other.md"]);
        let expected = BTreeMap::from([
            ("docs/other.md".to_owned(), "other".to_owned()),
            (
                "docs/sub/old file.md".to_owned(),
                "first\nsecond\n".to_owned(),
            ),
        ]);
        assert_eq!(names, expected.keys().cloned().collect());
        let Root::Memory(files) = snapshot else {
            panic!("expected a snapshot")
        };
        assert_eq!(files, expected);
    }

    #[test]
    fn coverage_requires_a_valid_registry_and_every_selected_file() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        fixture_git(root, &["init", "-q", "--template="]);
        let failure = || format!("{:#}", coverage_base(root, "HEAD").err().unwrap());
        fixture_git(root, &["commit", "--allow-empty", "-qm", "No registry"]);
        assert!(failure().contains("cumulus.json missing"));
        fs::write(
            root.join("cumulus.json"),
            r#"{"version":"PRIVATE","documents":[],"claims":{}}"#,
        )
        .unwrap();
        fixture_git(root, &["add", "cumulus.json"]);
        fixture_git(root, &["commit", "-qm", "Invalid registry"]);
        let message = failure();
        assert!(message.contains("invalid cumulus.json"));
        assert!(!message.contains("PRIVATE"));

        fs::write(root.join("guide.md"), "guide").unwrap();
        commit(root, &["Guide.md"]);
        assert!(failure().contains("Guide.md: document missing"));
        assert!(
            read_revision(root, "HEAD", &["Guide.md"])
                .unwrap()
                .is_empty()
        );
        commit(root, &["docs/*.md"]);
        assert!(failure().contains("no tracked documents"));
        fs::write(root.join("guide.md"), b"PRIVATE\xff").unwrap();
        commit(root, &["guide.md"]);
        let message = failure();
        assert!(message.contains("guide.md: base is not UTF-8"));
        assert!(!message.contains("PRIVATE"));
        symlink("guide.md", root.join("link.md")).unwrap();
        commit(root, &["*.md"]);
        assert!(failure().contains("link.md: expected a regular file"));
    }
}
