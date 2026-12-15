use serde_json::{Value, json};
use std::{
    fs,
    path::PathBuf,
    process::{Command, Output},
};

struct Example {
    _dir: tempfile::TempDir,
    root: PathBuf,
    state: PathBuf,
}

impl Example {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        let state = dir.path().join("state");
        fs::create_dir(&root).unwrap();
        let registry = json!({"version":1,"documents":["guide.md"],"claims":{
            "cli.platforms":{"statement":"The CLI ships for Linux.","review":"Inspect the downloads.",
            "sources":[{"path":"targets.json","pointer":"/os"}]}
        }});
        fs::write(root.join("cumulus.json"), registry.to_string()).unwrap();
        fs::write(
            root.join("guide.md"),
            "<!-- claim[cli.platforms] -->\nDownload Linux.",
        )
        .unwrap();
        fs::write(root.join("targets.json"), r#"{"os":["Linux","macOS"]}"#).unwrap();
        let example = Self {
            _dir: dir,
            root,
            state,
        };
        example.git(&["init", "-q"]);
        example.git(&["add", "."]);
        example.git(&["commit", "-qm", "Sample"]);
        example
    }

    fn git(&self, args: &[&str]) -> Vec<u8> {
        let out = Command::new("git")
            .current_dir(&self.root)
            .args([
                "-c",
                "user.name=Example",
                "-c",
                "user.email=example@example.invalid",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        out.stdout
    }

    fn cli(&self) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_cumulus"));
        cmd.current_dir(&self.root)
            .env("XDG_STATE_HOME", &self.state);
        cmd
    }

    fn run(&self, args: &[&str], expected: i32) -> Output {
        let out = self.cli().args(args).output().unwrap();
        assert_eq!(out.status.code(), Some(expected), "{args:?} {out:?}");
        out
    }

    fn metrics(&self) -> Value {
        serde_json::from_slice(&self.run(&["metrics", "--json"], 0).stdout).unwrap()
    }

    fn drop_linux(&self) {
        fs::write(self.root.join("targets.json"), r#"{"os":["macOS"]}"#).unwrap();
    }

    fn fix(&self) {
        fs::write(
            self.root.join("guide.md"),
            "<!-- claim[cli.platforms] -->\nDownload macOS.",
        )
        .unwrap();
        let path = self.root.join("cumulus.json");
        fs::write(
            &path,
            fs::read_to_string(&path)
                .unwrap()
                .replace("for Linux", "for macOS"),
        )
        .unwrap();
    }
}

#[test]
fn identical_final_evidence_does_not_imply_identical_review_outcomes() {
    let mut receipts = Vec::new();
    for prepared in [true, false] {
        let ex = Example::new();
        ex.run(&["metrics", "enable"], 0);
        ex.drop_linux();
        if prepared {
            ex.fix();
        }
        let report = ex.run(&["affected", "--since", "HEAD", "--by-source", "--json"], 0);
        assert_eq!(
            serde_json::from_slice::<Value>(&report.stdout).unwrap()["claims"][0]["occurrenceCount"],
            1
        );
        if !prepared {
            ex.fix();
        }
        let corrected = if prepared { "0" } else { "1" };
        ex.run(
            &[
                "metrics",
                "sample",
                "--minutes",
                "1.5",
                "--corrections",
                corrected,
                "--claim",
                "cli.platforms",
            ],
            0,
        );
        let receipt = ex.run(
            &[
                "record",
                "cli.platforms",
                "supported",
                "--evidence",
                "Release targets and guide agree on macOS.",
            ],
            0,
        );
        let mut saved: Value = serde_json::from_slice(&receipt.stdout).unwrap();
        // The two processes can run on opposite sides of midnight UTC.
        saved["cli.platforms"]
            .as_object_mut()
            .unwrap()
            .remove("date");
        receipts.push(saved);
        let metrics = ex.metrics();
        assert_eq!(metrics["samples"], 1);
        assert_eq!(metrics["activeMinutes"], 1.5);
        assert_eq!(
            metrics["minutesPerCorrection"],
            if prepared { Value::Null } else { json!(1.5) }
        );
        assert_eq!(metrics["zeroCorrectionSamples"], u8::from(prepared));
        assert_eq!(metrics["claims"]["cli.platforms"]["reports"], 1);
        assert_eq!(
            metrics["claims"]["cli.platforms"]["triggers"]["sourceChanged"],
            1
        );
        assert_eq!(
            metrics["claims"]["cli.platforms"]["corrections"],
            u8::from(!prepared)
        );
    }
    assert_eq!(receipts[0], receipts[1]);
}

#[test]
fn collection_is_optional_and_preserves_output_and_status() {
    let ex = Example::new();
    ex.drop_linux();
    let commands: &[(&[&str], i32)] = &[
        (&["affected", "--since", "HEAD", "--json"], 0),
        (&["check", "--since", "HEAD", "--selectors"], 1),
        (&["affected", "--since", "absent-revision"], 2),
    ];
    let old: Vec<_> = commands
        .iter()
        .map(|(args, code)| ex.run(args, *code))
        .collect();
    let files = ex.git(&["status", "--porcelain"]);
    assert_eq!(ex.metrics()["enabled"], false);
    assert!(!ex.state.exists());
    ex.run(&["metrics", "enable"], 0);
    for ((args, code), expected) in commands.iter().zip(old) {
        let new = ex.run(args, *code);
        assert_eq!(new.stdout, expected.stdout);
        assert_eq!(new.stderr, expected.stderr);
    }
    let stats = ex.metrics();
    assert_eq!(stats["commands"]["affected"]["runs"], 2);
    assert_eq!(stats["commands"]["affected"]["errors"], 1);
    assert!(
        stats["commands"]["affected"]["elapsedMicros"]
            .as_u64()
            .unwrap()
            > 0
    );
    assert_eq!(stats["commands"]["check"]["exit1"], 1);
    assert_eq!(stats["claims"]["cli.platforms"]["reports"], 2);
    assert_eq!(stats["samples"], 0);
    assert_eq!(stats["minutesPerCorrection"], Value::Null);
    assert_eq!(ex.git(&["status", "--porcelain"]), files);
    ex.run(&["metrics", "disable"], 0);
    ex.run(&["check", "--since", "HEAD"], 1);
    assert_eq!(ex.metrics()["commands"], stats["commands"]);
    ex.run(&["metrics", "clear"], 0);
    assert_eq!(ex.metrics()["commands"], json!({}));
    assert_eq!(ex.metrics()["enabled"], false);
}

#[test]
fn manual_samples_and_misses_are_independent_of_command_counts() {
    let ex = Example::new();
    ex.run(
        &["metrics", "sample", "--minutes", "1", "--corrections", "1"],
        2,
    );
    ex.run(&["metrics", "miss"], 2);
    ex.run(&["--json", "metrics", "enable"], 0);
    ex.run(
        &[
            "metrics",
            "sample",
            "--minutes",
            "2",
            "--corrections",
            "0",
            "--unnecessary",
            "--claim",
            "cli.platforms",
        ],
        0,
    );
    ex.run(
        &["metrics", "sample", "--minutes", "4", "--corrections", "0"],
        0,
    );
    ex.run(
        &[
            "metrics",
            "sample",
            "--minutes",
            "0.5",
            "--corrections",
            "2",
            "--claim",
            "cli.platforms",
        ],
        0,
    );
    ex.run(&["metrics", "miss"], 0);
    ex.run(&["metrics", "miss", "--claim", "cli.platforms"], 0);
    ex.run(&["metrics", "enable"], 0);
    let stats = ex.metrics();
    assert_eq!(stats["activeMinutes"], 6.5);
    assert_eq!(stats["samples"], 3);
    assert_eq!(stats["corrections"], 2);
    assert_eq!(stats["minutesPerCorrection"], 3.25);
    assert_eq!(stats["zeroCorrectionSamples"], 2);
    assert_eq!(stats["unnecessary"], 1);
    assert_eq!(stats["misses"], 2);
    assert_eq!(stats["claims"]["cli.platforms"]["misses"], 1);
    assert_eq!(
        stats["claims"]["cli.platforms"]["minutesPerCorrection"],
        1.25
    );
    assert_eq!(stats["reports"], 0);
    assert_eq!(stats["commands"], json!({}));
    let output = ex.run(&["metrics", "--days", "7"], 0);
    assert!(
        String::from_utf8(output.stdout)
            .unwrap()
            .contains("Minutes per correction 3.25")
    );
    // A sample must explicitly distinguish zero corrections from no observation.
    for args in [
        &["sample", "--minutes", "1"][..],
        &["sample", "--minutes", "0", "--corrections", "0"],
        &["sample", "--minutes", "NaN", "--corrections", "1"],
        &["sample", "--minutes", "1", "--corrections", "-1"],
        &[
            "sample",
            "--minutes",
            "1",
            "--corrections",
            "1",
            "--unnecessary",
        ],
        &["miss", "--claim", "../out"],
        &["--days", "0"],
        &["--days", "31"],
        &["--days", "4", "enable"],
    ] {
        let mut full = vec!["metrics"];
        full.extend_from_slice(args);
        ex.run(&full, 2);
    }
    assert_eq!(stats, ex.metrics());
}

#[test]
fn triggers_come_from_the_report_not_the_number_of_passages_or_selectors() {
    let ex = Example::new();
    let register = ex.root.join("cumulus.json");
    let registry = json!({"version":1,"documents":["guide.md"],"claims":{
        "download":{"statement":"A build","review":"Check the build","sources":[
            {"path":"targets.json","pointer":"/os"},
            {"path":"targets.json","pointer":"/os/0","equals":"Linux"}
        ]},
        "guide":{"statement":"Download it","review":"Read both steps","dependsOn":["download"]},
        "other":{"statement":"Read it","review":"Compare","sources":[{"path":"other"}],"maxAgeDays":10}
    }});
    fs::write(register, registry.to_string()).unwrap();
    fs::write(ex.root.join("guide.md"), "<!-- claim[guide] -->\nLinux.\n\n<!-- watch[guide] -->\nExample.\n\n<!-- claim[other] -->\nMore.\n").unwrap();
    fs::write(ex.root.join("other"), "other").unwrap();
    ex.git(&["add", "."]);
    ex.git(&["commit", "-qm", "More claims"]);
    ex.run(&["metrics", "enable"], 0);
    ex.drop_linux();
    ex.run(&["affected", "--since", "HEAD", "--changes-only"], 0);
    let stats = ex.metrics();
    assert_eq!(stats["reports"], 2);
    assert_eq!(
        stats["claims"]["download"]["triggers"],
        json!({"sourceChanged":1,"sourceProblem":1})
    );
    assert_eq!(
        stats["claims"]["guide"]["triggers"],
        json!({"dependency":1})
    );
    assert!(stats["claims"].get("other").is_none());
    ex.run(&["check"], 1);
    let stats = ex.metrics();
    assert_eq!(stats["reports"], 5);
    assert_eq!(
        stats["claims"]["other"]["triggers"],
        json!({"firstReview":1})
    );
    assert_eq!(stats["claims"]["guide"]["reports"], 2);
    assert_eq!(stats["samples"], 0);
}

#[test]
fn expired_unsupported_reworded_and_missing_are_distinct() {
    let ex = Example::new();
    let original = ex.run(
        &[
            "record",
            "cli.platforms",
            "contradicted",
            "--evidence",
            "Inspect the release.",
        ],
        0,
    );
    let mut reviews: Value = serde_json::from_slice(&original.stdout).unwrap();
    reviews["cli.platforms"]["date"] = "2000-01-01".into();
    fs::write(ex.root.join("cumulus.reviews.json"), reviews.to_string()).unwrap();
    ex.run(&["metrics", "enable"], 0);
    ex.run(&["check"], 1);
    fs::write(
        ex.root.join("guide.md"),
        "<!-- claim[cli.platforms] -->\nNew wording.",
    )
    .unwrap();
    ex.run(&["check"], 1);
    fs::write(ex.root.join("guide.md"), "No marker.").unwrap();
    ex.run(&["check"], 1);
    let stats = ex.metrics();
    assert_eq!(
        stats["claims"]["cli.platforms"]["triggers"],
        json!({"expired":1,"unsupported":1,"evidenceChanged":2,"missingPassage":1})
    );
    assert_eq!(stats["misses"], 0);
}

fn state_file(ex: &Example) -> PathBuf {
    let files: Vec<_> = fs::read_dir(ex.state.join("cumulus/metrics"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    assert_eq!(files.len(), 1);
    files.into_iter().next().unwrap()
}

#[test]
fn only_daily_totals_and_claim_ids_leave_the_command() {
    use std::os::unix::fs::MetadataExt;
    let ex = Example::new();
    ex.run(&["metrics", "enable"], 0);
    ex.drop_linux();
    ex.run(&["affected", "--since", "HEAD", "--json"], 0);
    ex.run(&["find", "not-in-metrics"], 0);
    let verdict = ex.run(
        &[
            "record",
            "cli.platforms",
            "supported",
            "--evidence",
            "private-test-receipt",
        ],
        0,
    );
    let review: Value = serde_json::from_slice(&verdict.stdout).unwrap();
    let path = state_file(&ex);
    assert_eq!(
        fs::metadata(path.parent().unwrap()).unwrap().mode() & 0o777,
        0o700
    );
    assert_eq!(fs::metadata(&path).unwrap().mode() & 0o777, 0o600);
    for text in [fs::read_to_string(&path).unwrap(), ex.metrics().to_string()] {
        assert!(text.contains("cli.platforms"));
        for omitted in [
            "not-in-metrics",
            "private-test-receipt",
            "Linux",
            "macOS",
            "guide.md",
            "targets.json",
            "HEAD",
            "/os",
            "Inspect the downloads",
            ex.root.to_str().unwrap(),
            review["cli.platforms"]["fingerprint"].as_str().unwrap(),
        ] {
            assert!(!text.contains(omitted), "{omitted}");
        }
    }
    // A sibling checkout with the same claim has no access through its report.
    let mut other = Example::new();
    other.state = ex.state.clone();
    assert_eq!(other.metrics()["enabled"], false);
    other.run(&["check"], 0);
    other.run(&["metrics", "clear"], 0);
    assert_eq!(ex.metrics()["reports"], 1);
    assert_eq!(ex.metrics()["samples"], 0);
    assert_eq!(ex.metrics()["commands"]["record"]["runs"], 1);
}

#[test]
fn interrupted_write_and_unreadable_metrics_preserve_the_review() {
    let ex = Example::new();
    ex.run(&["metrics", "enable"], 0);
    ex.run(&["metrics", "miss"], 0);
    let path = state_file(&ex);
    let stage = path.with_extension("json.next");
    fs::write(&stage, b"{").unwrap();
    assert_eq!(ex.metrics()["misses"], 1);
    ex.run(&["metrics", "miss"], 0);
    assert_eq!(ex.metrics()["misses"], 2);
    assert!(!stage.exists());

    ex.drop_linux();
    let check = ex.run(&["check", "--since", "HEAD", "--json"], 1);
    fs::write(&path, b"{").unwrap();
    let with_error = ex.run(&["check", "--since", "HEAD", "--json"], 1);
    assert_eq!(check.stdout, with_error.stdout);
    assert!(!with_error.stderr.is_empty());
    assert_eq!(ex.run(&["check"], 0).stdout, b"");
    ex.run(&["metrics", "miss"], 2);
    assert!(ex.run(&["metrics", "--json"], 2).stdout.is_empty());
    assert_eq!(fs::read(&path).unwrap(), b"{");
    let oversize = (4 << 20) + 1;
    fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_len(oversize)
        .unwrap();
    assert!(ex.run(&["metrics", "--json"], 2).stdout.is_empty());
    ex.run(&["check"], 0);
    assert_eq!(fs::metadata(&path).unwrap().len(), oversize);
    ex.run(&["metrics", "clear"], 0);
    assert!(!path.exists());
}

#[test]
fn state_rejects_links_and_a_directory_inside_the_project() {
    use std::os::unix::fs::symlink;
    let ex = Example::new();
    let inside = ex.root.join("state");
    assert_eq!(
        ex.cli()
            .env("XDG_STATE_HOME", &inside)
            .args(["metrics", "enable"])
            .output()
            .unwrap()
            .status
            .code(),
        Some(2)
    );
    assert!(!inside.exists());
    ex.run(&["metrics", "enable"], 0);
    let path = state_file(&ex);
    let original = fs::read(&path).unwrap();
    let other = ex.state.join("another");
    fs::rename(&path, &other).unwrap();
    symlink(&other, &path).unwrap();
    ex.run(&["metrics", "miss"], 2);
    ex.run(&["check"], 0);
    assert_eq!(fs::read(&other).unwrap(), original);
    ex.run(&["metrics", "clear"], 0);
    fs::hard_link(&other, &path).unwrap();
    ex.run(&["metrics", "enable"], 2);
    assert_eq!(fs::read(&other).unwrap(), original);
    ex.run(&["metrics", "clear"], 0);
    ex.run(&["metrics", "enable"], 0);
    symlink(&other, path.with_extension("json.next")).unwrap();
    ex.run(&["metrics", "miss"], 0);
    assert_eq!(ex.metrics()["misses"], 1);
    assert_eq!(fs::read(&other).unwrap(), original);
}

#[test]
fn concurrent_processes_keep_successful_updates() {
    use std::process::Stdio;
    let ex = Example::new();
    ex.run(&["metrics", "enable"], 0);
    let pending: Vec<_> = (0..8)
        .map(|_| {
            ex.cli()
                .args(["metrics", "miss"])
                .stderr(Stdio::piped())
                .stdout(Stdio::null())
                .spawn()
                .unwrap()
        })
        .collect();
    for child in pending {
        let result = child.wait_with_output().unwrap();
        assert!(result.status.success(), "{result:?}");
    }
    assert_eq!(ex.metrics()["misses"], 8);
    state_file(&ex);
}

#[test]
fn help_shows_how_to_count_a_review_with_no_corrections() {
    let ex = Example::new();
    let out = ex.run(&["metrics", "--help"], 0);
    let help = String::from_utf8(out.stdout).unwrap();
    assert!(help.contains("cumulus metrics enable"));
    assert!(help.contains("cumulus metrics sample --minutes 3 --corrections 0"));
    assert!(!ex.state.exists());
}

#[test]
fn collection_must_stay_enabled_until_output_finishes() {
    use std::{io::Read, process::Stdio};
    let ex = Example::new();
    // The result exceeds the pipe buffer. Read the first byte after dispatch
    // and leave the writer blocked while the setting changes.
    fs::write(
        ex.root.join("guide.md"),
        format!(
            "<!-- claim[cli.platforms] -->\n{}",
            "Linux ".repeat(100_000)
        ),
    )
    .unwrap();
    let check = || {
        let mut child = ex
            .cli()
            .args(["check", "--require-reviews", "--json"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdout.as_mut().unwrap().read_exact(&mut [0]).unwrap();
        assert!(child.try_wait().unwrap().is_none());
        child
    };
    let finish = |child: std::process::Child| {
        let out = child.wait_with_output().unwrap();
        assert_eq!(out.status.code(), Some(1));
        assert!(out.stderr.is_empty());
    };
    ex.run(&["metrics", "enable"], 0);
    ex.run(&["metrics", "disable"], 0);
    let first = check();
    ex.run(&["metrics", "enable"], 0);
    finish(first);
    assert_eq!(ex.metrics()["commands"], json!({}));
    for action in ["clear", "disable"] {
        let running = check();
        ex.run(&["metrics", action], 0);
        ex.run(&["metrics", "enable"], 0);
        finish(running);
        assert_eq!(ex.metrics()["reports"], 0);
    }
    let current = check();
    ex.run(&["metrics", "enable"], 0);
    ex.run(&["metrics", "miss"], 0);
    finish(current);
    assert_eq!(ex.metrics()["reports"], 1);
    assert_eq!(ex.metrics()["misses"], 1);
}

#[test]
fn unfinished_reports_count_only_the_timed_command() {
    use std::{os::fd::OwnedFd, os::unix::net::UnixStream, process::Stdio};
    let ex = Example::new();
    ex.run(&["metrics", "enable"], 0);
    for size in [1, 10_000] {
        fs::write(
            ex.root.join("guide.md"),
            format!("<!-- claim[cli.platforms] -->\n{}", "sample ".repeat(size)),
        )
        .unwrap();
        for (command, code) in [
            (["check", "--require-reviews", "--json"], 1),
            (["affected", "--since", "HEAD"], 2),
        ] {
            ex.drop_linux();
            let (reader, writer) = UnixStream::pair().unwrap();
            drop(reader);
            let out = ex
                .cli()
                .args(command)
                .stdout(Stdio::from(OwnedFd::from(writer)))
                .output()
                .unwrap();
            assert_eq!(out.status.code(), Some(code));
            assert!(!out.stderr.is_empty());
        }
    }
    let summary = ex.metrics();
    assert_eq!(summary["commands"]["check"]["exit1"], 2);
    assert_eq!(summary["commands"]["affected"]["errors"], 2);
    assert_eq!(summary["reports"], 0);
}

#[test]
fn metrics_accepts_json_in_all_positions_and_hides_unrelated_options() {
    let ex = Example::new();
    for args in [
        ["--json", "metrics", "enable"],
        ["metrics", "--json", "enable"],
        ["metrics", "enable", "--json"],
    ] {
        let raw = ex.run(&args, 0);
        assert_eq!(
            serde_json::from_slice::<Value>(&raw.stdout).unwrap()["enabled"],
            true
        );
    }
    assert!(
        !String::from_utf8(ex.run(&["metrics", "--help"], 0).stdout)
            .unwrap()
            .contains("--repo")
    );
}
