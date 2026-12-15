use cumulus::{Assessment, Comparison, Project, Status};
use serde_json::{Value, json};
use std::{collections::BTreeMap, fs, path::Path, process::Command};

fn git(root: &Path, args: &[&str]) {
    let result = Command::new("git")
        .current_dir(root)
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "user.name=Cumulus",
            "-c",
            "user.email=ci@example.org",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{:?}",
        String::from_utf8_lossy(&result.stderr)
    );
}

#[test]
fn a_reviewed_source_cannot_mask_a_chain_of_unreviewed_claims() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::write(root.join("source"), "old").unwrap();
    git(root, &["init", "-q"]);
    git(root, &["add", "source"]);
    git(root, &["commit", "-qm", "initial source"]);
    fs::write(root.join("source"), "new").unwrap();
    fs::write(root.join("guide.md"), "// watch[end]\nTry it.").unwrap();
    fs::write(
        root.join("cumulus.json"),
        json!({
            "version":1, "documents":["guide.md"], "claims":{
                "end":{"statement":"end","review":"try","dependsOn":["middle"]},
                "middle":{"statement":"middle","review":"try","dependsOn":["start"]},
                "start":{"statement":"start","review":"try","sources":[{"path":"source"}]}
            }
        })
        .to_string(),
    )
    .unwrap();
    let project = Project::open(root).unwrap();
    let day = time::macros::date!(2026 - 12 - 12);
    let gate = Comparison::Check {
        since: "HEAD",
        repository: None,
    };
    let ids = ["start", "middle", "end"];
    for i in 0..=ids.len() {
        let report = project.analyze(day, gate).unwrap();
        assert_eq!(
            report.pending().map(|r| r.id.as_str()).collect::<Vec<_>>(),
            &ids[i..]
        );
        if let Some(id) = ids.get(i) {
            let records = report
                .record(id, Assessment::Supported, "Observed build 41")
                .unwrap();
            fs::write(
                root.join("cumulus.reviews.json"),
                serde_json::to_vec(&records).unwrap(),
            )
            .unwrap();
        }
    }
    let report = project
        .analyze(
            day,
            Comparison::Affected {
                since: "HEAD",
                repository: None,
            },
        )
        .unwrap();
    assert_eq!(report.pending().count(), 3);
}

fn fixture(source: Value, body: &str) -> Project {
    let config = json!({
        "version": 1, "documents": ["guide.md"], "claims": {
            "a": {"statement": "version", "review":"read", "sources":[source]}
        }
    });
    Project::from_files(BTreeMap::from([
        ("cumulus.json".into(), config.to_string()),
        ("guide.md".into(), "<!-- claim[a] -->\nInstall.".into()),
        ("release.json".into(), body.into()),
    ]))
    .unwrap()
}

#[test]
fn expected_json_is_typed_and_distinguishes_missing_from_null() {
    let status = |expected, text| {
        fixture(
            json!({"path":"release.json","pointer":"/v","equals":expected}),
            text,
        )
        .scan()
        .unwrap()
        .row("a")
        .unwrap()
        .status
    };
    for (expected, text, wanted) in [
        (Value::Null, r#"{"v":null}"#, Status::Ok),
        (Value::Null, "{}", Status::Failed),
        (json!(true), r#"{"v":1}"#, Status::Failed),
        (json!(1), r#"{"v":1.0}"#, Status::Failed),
        (json!("true"), r#"{"v":true}"#, Status::Failed),
        (
            json!({"a":0,"b":[2]}),
            r#"{"v":{"b":[2],"a":0}}"#,
            Status::Ok,
        ),
        (json!([1, 2]), r#"{"v":[2,1]}"#, Status::Failed),
    ] {
        assert_eq!(status(expected, text), wanted);
    }
    for source in [
        json!({"path":"release.json","equals":false}),
        json!({"path":"release.json","contains":"true","equals":null}),
        json!({"path":"release.json","pointer":null}),
    ] {
        assert!(fixture(source, "{}").scan().is_err());
    }
}

fn scene(text: &str, quote: &str) -> Project {
    let config = json!({
        "version": 1, "documents":["clip.json"], "claims":{
            "a":{"statement":"The caption and speech state the correct platforms.",
                 "review":"Compare both with the manifest.",
                 "sources":[{"path":"clip.json","pointer":"/scene","equals":"install"}],
                 "targets":[
                     {"path":"clip.json","pointer":"/cue/0/display","quote":quote,"scene":"install"},
                     {"path":"clip.json","pointer":"/cue/0/speak","quote":quote,"scene":"install"}
                 ]}
        }
    });
    Project::from_files(BTreeMap::from([
        ("cumulus.json".into(), config.to_string()),
        ("clip.json".into(), text.into()),
    ]))
    .unwrap()
}

#[test]
fn same_caption_and_speech_are_distinct_and_timing_does_not_invalidate_them() {
    let text = r#"{
      "cue":[{"display":"Linux\u0020build",
         "speak":"Linux build",
         "seconds": 4
      }],"scene":"install"
    }"#;
    let a = scene(text, "Linux").scan().unwrap();
    let chunks = a.chunks(Some("a")).unwrap();
    assert_eq!(chunks.len(), 2);
    assert_eq!(chunks[0].text, "Linux build");
    assert_eq!(chunks[0].text, chunks[1].text);
    assert_eq!((chunks[0].line, chunks[1].line), (2, 3));
    assert_ne!(chunks[0].key, chunks[1].key);
    assert_eq!(
        serde_json::to_value(&chunks[1]).unwrap()["pointer"],
        "/cue/0/speak"
    );

    let b = scene(&text.replace('4', "9").replace('\n', ""), "Linux")
        .scan()
        .unwrap();
    assert_eq!(
        a.row("a").unwrap().fingerprint,
        b.row("a").unwrap().fingerprint
    );
    let updated = b.chunks(None).unwrap();
    assert_eq!(chunks[1].key, updated[1].key);
    assert_eq!((updated[1].start_line, updated[1].end_line), (1, 1));

    let c = scene(&text.replace("Linux build", "No Linux build"), "Linux")
        .scan()
        .unwrap();
    let changed = c.chunks(None).unwrap();
    assert_ne!(chunks[1].fingerprint, changed[1].fingerprint);
    assert_eq!(chunks[0].key, changed[0].key);
    assert_ne!(chunks[1].key, changed[1].key);
    for wrong in [
        text.replace("speak", "other"),
        text.replace("Linux build", "unavailable"),
        text.replace("Linux build", "Linux Linux"),
        text.replace("\"Linux build\"", "false"),
        text.replace("\"speak\":", "\"speak\":null,\"speak\":"),
    ] {
        assert!(scene(&wrong, "Linux").scan().is_err(), "{wrong}");
    }
    assert_eq!(
        scene(&text.replace("install", "closing"), "Linux")
            .scan()
            .unwrap()
            .row("a")
            .unwrap()
            .status,
        Status::Failed
    );
}

#[test]
fn repeated_mentions_reuse_the_context_key_and_keep_locations() {
    let config = json!({
        "version":1, "documents":["guide.md"], "claims":{
            "a":{"statement":"safe", "mentions":["Linux"], "review":"read",
                 "sources":[{"path":"value"}]}
        }
    });
    let read = |text: &str, data: &str| {
        Project::from_files(BTreeMap::from([
            ("cumulus.json".into(), config.to_string()),
            ("guide.md".into(), text.to_string()),
            ("value".into(), data.to_string()),
        ]))
        .unwrap()
        .scan()
        .unwrap()
    };
    let first = read("Linux\nLinux\n\nOther", "one");
    let second = read("Other\n\nLinux\nLinux", "one");
    let changed = read("Linux\nLinux", "two");
    let chunks = first.chunks(None).unwrap();
    assert_eq!(chunks.len(), 2);
    assert_eq!(chunks[0].key, chunks[1].key);
    assert_eq!(chunks[0].line, 1);
    assert_eq!(chunks[1].line, 2);
    assert_eq!(chunks[0].text, "Linux\nLinux");
    assert_eq!(chunks[0].key, second.chunks(None).unwrap()[0].key);
    assert_eq!(chunks[0].key, changed.chunks(None).unwrap()[0].key);
    assert_eq!(
        chunks[0].fingerprint,
        second.chunks(None).unwrap()[0].fingerprint
    );
    assert_ne!(
        chunks[0].fingerprint,
        changed.chunks(None).unwrap()[0].fingerprint
    );
    assert!(first.chunks(Some("absent")).is_err());
}

#[test]
fn malicious_or_malformed_registries_do_not_reach_the_filesystem() {
    let inputs = [
        r#"{"version":1.0,"documents":[],"claims":{"a":{"statement":"x","review":"x","maxAgeDays":2}}}"#,
        r#"{"version":1,"documents":[],"claims":{"a":{"statement":"x","review":"x","maxAgeDays":null}}}"#,
        r#"{"version":1,"documents":[],"claims":{"a":{"statement":"x","review":"x","maxAgeDays":2,"targets":[["file","quote"]]}}}"#,
        r#"{"version":1,"documents":[],"claims":{"a":{"statement":"x","review":"x","maxAgeDays":2,"sources":[{"path":"file","pointer":"/f","equals":{"$serde_json::private::Number":"1e789"}}]}}}"#,
        r#"{"version":1,"documents":[".GiT/config"],"claims":{"a":{"statement":"x","review":"x","maxAgeDays":2}}}"#,
    ];
    for s in inputs {
        let project =
            Project::from_files(BTreeMap::from([("cumulus.json".into(), s.into())])).unwrap();
        assert!(project.scan().is_err(), "{s}");
    }
}

#[test]
fn huge_integers_and_user_keys_remain_distinct() {
    let fingerprint = |s: &str| {
        fixture(json!({"path":"release.json","pointer":"/x"}), s)
            .scan()
            .unwrap()
            .row("a")
            .unwrap()
            .fingerprint
            .clone()
    };
    assert_ne!(
        fingerprint(r#"{"x":1234567891234567891234567890}"#),
        fingerprint(r#"{"x":1234567891234567891234567891}"#)
    );
    assert_ne!(
        fingerprint(r#"{"x":{"$serde_json::private::Number":"5"}}"#),
        fingerprint(r#"{"x":5}"#)
    );
}

#[test]
fn source_names_match_git_even_on_a_case_insensitive_checkout() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let exact = "Sources/HttpServer.swift";
    let other = "Sources/HTTPServer.swift";
    fs::create_dir(root.join("Sources")).unwrap();
    fs::write(root.join(exact), "let version = 7").unwrap();
    fs::write(root.join("guide.md"), "<!-- claim[api] -->\nAPI 7.").unwrap();
    git(root, &["init", "-q"]);
    git(root, &["add", exact]);
    git(root, &["commit", "-qm", "Save the source"]);
    let day = time::macros::date!(2026 - 12 - 13);
    let project = Project::open(root).unwrap().require_reviews(true);
    let comparison = Comparison::Affected {
        since: "HEAD",
        repository: None,
    };
    for path in [exact, other, "sources/HttpServer.swift"] {
        let registry = json!({"version":1,"documents":["guide.md"],"claims":{
            "api":{"statement":"API version","review":"Inspect","sources":[{"path":path}]}
        }});
        let suite = json!({"version":1,"cases":{
            "raise":{"path":path,"before":"7","after":"8","expect":["api"]}
        }});
        fs::write(root.join("cumulus.json"), registry.to_string()).unwrap();
        fs::write(root.join("cumulus.tests.json"), suite.to_string()).unwrap();
        let report = project.analyze(day, comparison).unwrap();
        assert_eq!(report.changes().count(), 0, "{path}");
        let records = report.record("api", Assessment::Supported, "Saw 7");
        if path != exact {
            assert_eq!(report.row("api").unwrap().status, Status::Failed);
            assert!(records.is_err());
            assert!(project.test_sources().is_err());
            continue;
        }

        assert!(project.test_sources().unwrap()[0].passed);
        let saved = serde_json::to_vec(&records.unwrap()).unwrap();
        fs::write(root.join("cumulus.reviews.json"), saved).unwrap();
        let current = || project.analyze(day, Comparison::Current).unwrap();
        assert_eq!(current().pending().count(), 0);
        fs::rename(root.join(exact), root.join(other)).unwrap();
        assert_eq!(current().row("api").unwrap().status, Status::Failed);
        fs::rename(root.join(other), root.join(exact)).unwrap();
    }
}

#[test]
fn literal_source_names_retain_their_unicode_spelling_in_git() {
    let (nfc, nfd) = ("café.md", "cafe\u{301}.md");
    for (exact, alias) in [(nfc, nfd), (nfd, nfc)] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        git(root, &["init", "-q"]);
        git(root, &["config", "core.precomposeUnicode", "false"]);
        fs::write(root.join(exact), "body").unwrap();
        git(root, &["add", "--", exact]);
        git(root, &["commit", "-qm", "Store the given spelling"]);
        git(root, &["config", "core.precomposeUnicode", "true"]);
        let lookup = |name: &str| cumulus::read_revision(root, "HEAD", &[name]).unwrap();
        assert_eq!(lookup(exact)[exact], "body");
        assert!(lookup(alias).is_empty());
    }
}

#[test]
fn descriptor_traversal_refuses_directory_links_and_oversized_files() {
    let project = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("cumulus.json"), r#"{"version":1}"#).unwrap();
    std::os::unix::fs::symlink(outside.path(), project.path().join("link")).unwrap();
    let manifest = project.path().join("cumulus.json");
    let registry = json!({"version":1,"documents":["link/cumulus.json"],"claims":{
        "a":{"statement":"x","review":"x","maxAgeDays":1}
    }});
    fs::write(&manifest, registry.to_string()).unwrap();
    let error = Project::open(project.path()).unwrap().scan().err().unwrap();
    assert!(error.to_string().contains("symlink"));
    fs::File::create(&manifest)
        .unwrap()
        .set_len(8_388_609)
        .unwrap();
    let error = Project::open(project.path()).unwrap().scan().err().unwrap();
    assert!(error.to_string().contains("8 MiB"));
}

#[test]
fn overlapping_quotes_and_repeated_context_have_explicit_limits() {
    assert!(
        scene(
            r#"{"scene":"install","cue":[{"speak":"ééé","display":"éé"}]}"#,
            "éé"
        )
        .scan()
        .is_err()
    );
    let config = json!({"version":1,"documents":["words.md"],"claims":{
        "a":{"statement":"x","review":"x","mentions":["match"],"sources":[{"path":"words.md"}]}
    }});
    let words = format!("{}{}", "x".repeat(1 << 20), "\nmatch".repeat(140));
    let project = Project::from_files(BTreeMap::from([
        ("cumulus.json".into(), config.to_string()),
        ("words.md".into(), words),
    ]))
    .unwrap();
    let error = project.scan().err().unwrap();
    assert!(error.to_string().contains("budget"));
}

#[test]
fn trimmed_lines_ignore_layout_and_reject_a_commented_out_rule() {
    let selector = json!({"path":"release.json","line":"value = 1"});
    for body in ["value = 1", "x\n  value = 1\t\r\n", "  value = 1   \rnext"] {
        let report = fixture(selector.clone(), body).scan().unwrap();
        assert_eq!(report.row("a").unwrap().status, Status::Ok);
    }
    for body in [
        "// value = 1",
        "value = 10",
        "value = 2\n# value = 1",
        "value = 1;",
    ] {
        let report = fixture(selector.clone(), body).scan().unwrap();
        assert_eq!(report.row("a").unwrap().status, Status::Failed);
    }
    for bad in [
        json!({"path":"release.json","line":" "}),
        json!({"path":"release.json","line":"nested\nrow"}),
        json!({"path":"release.json","line":" value = 1"}),
        json!({"path":"release.json","line":"one","pointer":"/value"}),
        json!({"path":"release.json","line":"one","contains":"one"}),
    ] {
        assert!(fixture(bad, "one").scan().is_err());
    }
}

#[test]
fn saved_reviews_cross_leap_day_and_expire_at_the_utc_boundary() {
    let source = json!({"path":"release.json","pointer":"/v"});
    let p = fixture(source.clone(), r#"{"v":1}"#);
    let initial = time::macros::date!(2024 - 02 - 29);
    let report = p.analyze(initial, Comparison::Current).unwrap();
    let optional = &report.chunks(None).unwrap()[0];
    assert_eq!((optional.status, optional.assessment), (Status::Ok, None));
    let records = report
        .record("a", Assessment::Supported, "build 1")
        .unwrap();
    assert_eq!(records["a"].date, "2024-02-29");
    let project = Project::from_files(BTreeMap::from([
        (
            "cumulus.json".into(),
            json!({"version":1, "documents":["guide.md"], "claims":{
                "a":{"statement":"version","review":"read","sources":[source]}
            }})
            .to_string(),
        ),
        ("guide.md".into(), "<!-- claim[a] -->\nInstall.".into()),
        ("release.json".into(), r#"{"v":1}"#.into()),
        (
            "cumulus.reviews.json".into(),
            serde_json::to_string(&records).unwrap(),
        ),
    ]))
    .unwrap();
    let result = |when| project.analyze(when, Comparison::Current);
    assert!(result(time::macros::date!(2024 - 02 - 28)).is_err());
    let fresh = result(time::macros::date!(2024 - 03 - 29)).unwrap();
    let expired = result(time::macros::date!(2024 - 03 - 30)).unwrap();
    assert_eq!(fresh.pending().count(), 0);
    assert_eq!(expired.row("a").unwrap().reasons, ["review due"]);
    for (analysis, expected) in [(&fresh, Status::Ok), (&expired, Status::Review)] {
        let current = &analysis.chunks(None).unwrap()[0];
        assert_eq!(current.key, optional.key);
        assert_eq!(current.fingerprint, optional.fingerprint);
        assert_eq!(current.assessment, Some(Assessment::Supported));
        assert_eq!(current.status, expected);
    }
}

#[test]
fn compare_repository_with_local_files_never_loses_the_baseline() {
    let text = r#"{"v":null}"#;
    let report = fixture(
        json!({"path":"release.json","pointer":"/v","equals":null}),
        text,
    )
    .affected_by_files(
        time::macros::date!(2026 - 12 - 12),
        BTreeMap::from([("release.json".into(), "{}".into())]),
    )
    .unwrap();
    let row = report.row("a").unwrap();
    assert_eq!(row.status, Status::Review);
    assert_eq!(row.reasons, ["release.json#/v changed"]);
}

#[test]
fn a_closed_output_cannot_change_the_check_to_success() {
    use std::{
        os::{fd::OwnedFd, unix::net::UnixStream},
        process::Stdio,
    };
    let tmp = tempfile::tempdir().unwrap();
    fs::write(
        tmp.path().join("cumulus.json"),
        json!({"version":1, "documents":["words.txt"],
            "claims":{"a":{"statement":"price","review":"read","mentions":["USD"],"maxAgeDays":5}}
        })
        .to_string(),
    )
    .unwrap();
    for count in [1, 3000] {
        fs::write(tmp.path().join("words.txt"), "USD 10\n\n".repeat(count)).unwrap();
        for args in [
            vec!["check"],
            vec!["check", "--json"],
            vec!["check", "--summary"],
        ] {
            let (sink, peer) = UnixStream::pair().unwrap();
            drop(peer);
            let result = Command::new(env!("CARGO_BIN_EXE_cumulus"))
                .current_dir(tmp.path())
                .args(&args)
                .stdout(Stdio::from(OwnedFd::from(sink)))
                .stderr(Stdio::null())
                .status()
                .unwrap();
            assert_eq!(result.code(), Some(1), "{args:?}");
        }
    }
}

#[test]
fn loss_of_a_null_value_invalidates_the_whole_evidence_chain() {
    let config = json!({"version":1,"documents":["doc.txt"],"claims":{
        "a":{"statement":"flag","review":"inspect","sources":[{"path":"input.json","pointer":"/flag","equals":null}]},
        "b":{"statement":"download","review":"verify","dependsOn":["a"]}
    }});
    let mut files = BTreeMap::from([
        ("cumulus.json".into(), config.to_string()),
        (
            "doc.txt".into(),
            "# claim[a,b]\nThe setting is unset.".into(),
        ),
        ("input.json".into(), r#"{"flag":null}"#.into()),
    ]);
    for key in ["a", "b"] {
        let report = Project::from_files(files.clone()).unwrap().scan().unwrap();
        let records = report
            .record(key, Assessment::Supported, "build 42")
            .unwrap();
        files.insert(
            "cumulus.reviews.json".into(),
            serde_json::to_string(&records).unwrap(),
        );
    }
    let valid = Project::from_files(files.clone()).unwrap().scan().unwrap();
    assert_eq!(valid.pending().count(), 0);
    files.insert("input.json".into(), "{}".into());
    let lost_key = Project::from_files(files.clone()).unwrap().scan().unwrap();
    files.remove("input.json");
    let lost_file = Project::from_files(files).unwrap().scan().unwrap();
    for invalid in [&lost_key, &lost_file] {
        assert_eq!(invalid.row("a").unwrap().status, Status::Failed);
        assert_eq!(invalid.row("b").unwrap().status, Status::Review);
        for chunk in invalid.chunks(None).unwrap() {
            assert_eq!(chunk.assessment, None);
            assert_ne!(
                chunk.fingerprint,
                valid.row(chunk.claim).unwrap().fingerprint
            );
        }
    }
    assert_ne!(
        lost_key.row("a").unwrap().fingerprint,
        lost_file.row("a").unwrap().fingerprint
    );
}

#[test]
fn a_table_watch_ignores_a_helper_change_and_requires_unique_boundaries() {
    let source = json!({"path":"release.json","range":{"start":"BEGIN","end":"END"}});
    let before = "header\n  BEGIN\nlinux = true\nEND\nhelper";
    let compare = |text: &str| {
        fixture(source.clone(), text)
            .affected_by_files(
                time::macros::date!(2026 - 12 - 12),
                BTreeMap::from([("release.json".into(), before.into())]),
            )
            .unwrap()
    };
    assert_eq!(
        compare(&before.replace("helper", "different"))
            .pending()
            .count(),
        0
    );
    assert_eq!(compare(&before.replace('\n', "\r\n")).pending().count(), 0);
    assert_eq!(
        compare(&before.replace("true", "false"))
            .row("a")
            .unwrap()
            .status,
        Status::Review
    );
    for broken in [
        "END\nBEGIN",
        "BEGIN\nEND\nEND",
        "BEGIN\nBEGIN\nEND",
        "// BEGIN\nEND",
        "BEGIN",
    ] {
        assert_eq!(compare(broken).row("a").unwrap().status, Status::Failed);
    }
    for bad in [
        json!({"path":"release.json","range":["BEGIN","END"]}),
        json!({"path":"release.json","range":{"start":"END","end":"END"}}),
        json!({"path":"release.json","range":{"start":"BEGIN","end":"END"},"contains":"x"}),
        json!({"path":"release.json","range":{"start":"BEGIN\nX","end":"END"}}),
    ] {
        assert!(fixture(bad, before).scan().is_err());
    }
}

#[test]
fn copy_readme_project_and_check_a_shallow_pull_request() {
    // Read the published blocks as data. Never execute a shell command from a document.
    let guide = include_str!("../README.md");
    let blocks = |language: &str| {
        guide
            .split(&format!("```{language}\n"))
            .skip(1)
            .map(|rest| rest.split_once("```").unwrap().0)
            .collect::<Vec<_>>()
    };
    let output_after = |heading: &str| {
        guide
            .split_once(heading)
            .unwrap()
            .1
            .split_once("```text\n")
            .unwrap()
            .1
            .split_once("```")
            .unwrap()
            .0
    };
    let workflow = blocks("yaml")[0];
    let uses: Vec<_> = workflow
        .lines()
        .filter_map(|line| line.trim().strip_prefix("- uses: "))
        .collect();
    assert_eq!(uses.len(), 2);
    for (reference, action) in uses.iter().zip(["actions/checkout", "vaportown/cumulus"]) {
        let (name, hash) = reference.split_once('@').unwrap();
        assert_eq!(name, action);
        assert_eq!(
            hash.len(),
            40,
            "Pin the published workflow to a reviewed commit"
        );
        assert!(hash.bytes().all(|b| b.is_ascii_hexdigit()));
    }
    assert!(workflow.contains("fetch-depth: 2"));
    assert!(workflow.contains("persist-credentials: false"));
    let commands: Vec<_> = workflow
        .lines()
        .filter_map(|line| line.trim().strip_prefix("run: "))
        .collect();
    assert_eq!(commands, ["cumulus affected --since \"$BASE\" --by-source"]);
    assert!(guide.contains("run: cumulus check --since \"$BASE\" --summary"));
    assert!(guide.contains("run: cumulus test"));
    let tagged = guide
        .lines()
        .find_map(|line| {
            line.strip_prefix(
                "cargo install --locked --git https://github.com/vaportown/cumulus --tag v",
            )
        })
        .unwrap();
    // The starter workflow groups findings by source.
    let parts: Vec<u64> = tagged.split('.').map(|v| v.parse().unwrap()).collect();
    assert_eq!(parts.len(), 3);
    assert!(parts.as_slice() >= [0, 17, 0].as_slice());
    assert!(guide.contains(&format!("for Cumulus {tagged}.")));
    let installer = blocks("sh")
        .into_iter()
        .find(|block| block.contains("gh release download"))
        .unwrap();
    for (machine, asset) in [
        ("Darwin-arm64", "cumulus-aarch64-apple-darwin"),
        ("Linux-aarch64", "cumulus-aarch64-unknown-linux-musl"),
        ("Linux-x86_64", "cumulus-x86_64-unknown-linux-musl"),
    ] {
        assert!(installer.contains(&format!("{machine}) asset={asset} ;;")));
        assert!(
            include_str!("../packaging/release-digests.txt")
                .lines()
                .any(|line| line.split_whitespace().next() == Some(asset))
        );
    }
    assert!(installer.contains(&format!(
        r#"gh release download v{tagged} --repo vaportown/cumulus --pattern "$asset" &&
  gh release verify-asset v{tagged} "$asset" --repo vaportown/cumulus &&
  mkdir -p "$HOME/.local/bin" &&
  install -m 755 "$asset" "$HOME/.local/bin/cumulus" &&
  "$HOME/.local/bin/cumulus" demo"#
    )));

    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let markdown = blocks("md");
    let examples = blocks("json");
    fs::write(root.join("README.md"), markdown[0]).unwrap();
    fs::write(root.join("install.md"), markdown[1]).unwrap();
    fs::write(root.join("platforms.json"), examples[0]).unwrap();
    fs::write(root.join("cumulus.json"), examples[1]).unwrap();
    git(root, &["init", "-q", "-b", "main"]);
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "Sample release"]);
    git(root, &["checkout", "-qb", "change"]);

    let cli = |dir: &Path, args: &[&str], code| {
        let output = Command::new(env!("CARGO_BIN_EXE_cumulus"))
            .current_dir(dir)
            .args(args)
            .output()
            .unwrap();
        assert_eq!(
            output.status.code(),
            Some(code),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    };
    let extra = format!("{}\nBuild from source on Ubuntu.\n", markdown[1]);
    fs::write(root.join("install.md"), extra).unwrap();
    assert_eq!(
        cli(root, &["candidates", "--uncovered"], 0),
        output_after("### Find related wording without requiring review")
    );
    assert!(cli(root, &["affected", "--since", "HEAD"], 0).is_empty());
    fs::write(root.join("install.md"), markdown[1]).unwrap();
    let probes: Vec<_> = blocks("sh")
        .into_iter()
        .filter(|block| block.starts_with("cumulus probe "))
        .collect();
    // The last probe needs the revised heading. The coverage walkthrough
    // runs it after adding a marker and checking the candidate disappears.
    assert_eq!(probes.len(), 4);
    assert!(probes[3].contains("# Install on Linux"));
    for (block, code, expected) in [
        (probes[0], 0, "document  cli.platforms"),
        (probes[1], 1, "No claim would reopen for this edit."),
    ] {
        let (before, after) = block
            .trim()
            .strip_prefix("cumulus probe install.md --before '")
            .unwrap()
            .strip_suffix('\'')
            .unwrap()
            .split_once("' --after '")
            .unwrap();
        let args = ["probe", "install.md", "--before", before, "--after", after];
        assert_eq!(cli(root, &args, code).trim(), expected);
        assert_eq!(
            fs::read_to_string(root.join("install.md")).unwrap(),
            markdown[1]
        );
    }
    let fields: Vec<_> = probes[2].lines().collect();
    assert_eq!(fields.len(), 2);
    for (line, code, expected) in [
        (fields[0], 0, "source  cli.platforms"),
        (fields[1], 1, "No claim would reopen for this edit."),
    ] {
        let (pointer, value) = line
            .strip_prefix("cumulus probe platforms.json --pointer ")
            .unwrap()
            .strip_suffix('\'')
            .unwrap()
            .split_once(" --value '")
            .unwrap();
        let args = [
            "probe",
            "platforms.json",
            "--pointer",
            pointer,
            "--value",
            value,
        ];
        assert_eq!(cli(root, &args, code).trim(), expected);
        assert_eq!(
            fs::read_to_string(root.join("platforms.json")).unwrap(),
            examples[0]
        );
    }
    fs::write(root.join("cumulus.tests.json"), examples[2]).unwrap();
    assert_eq!(cli(root, &["test"], 0).trim(), "2 of 2 cases passed");
    let mut suite: Value = serde_json::from_str(examples[2]).unwrap();
    let passages: Value = serde_json::from_str(examples[3]).unwrap();
    suite["cases"]
        .as_object_mut()
        .unwrap()
        .extend(passages.as_object().unwrap().clone());
    fs::write(root.join("cumulus.tests.json"), suite.to_string()).unwrap();
    assert_eq!(cli(root, &["test"], 0).trim(), "4 of 4 cases passed");
    let guide_without_marker = markdown[1].replace("<!-- claim[cli.platforms] -->", "");
    fs::write(root.join("install.md"), guide_without_marker).unwrap();
    let misses = cli(root, &["test"], 1);
    assert!(misses.contains("restrict-download") && misses.contains("missed cli.platforms"));
    assert!(misses.contains("3 of 4 cases passed"));
    fs::write(root.join("install.md"), markdown[1]).unwrap();

    let mut registry: Value = serde_json::from_str(examples[1]).unwrap();
    let mut external = registry.clone();
    external["claims"]["cli.platforms"]["sources"][0]["repository"] = json!("cli");
    let plan = tempfile::tempdir().unwrap();
    fs::write(plan.path().join("cumulus.json"), external.to_string()).unwrap();
    assert_eq!(
        cli(
            plan.path(),
            &["references", "--in", "cli", "--registry-only"],
            0
        ),
        output_after("## Follow a source across repositories")
    );
    let mut cited = registry.clone();
    cited["claims"]["cli.platforms"]["sources"][0] = serde_json::from_str(examples[4]).unwrap();
    fs::write(root.join("cumulus.json"), cited.to_string()).unwrap();
    let page = "https://example.org/downloads";
    let summary = cli(root, &["references", page, "--summary"], 0);
    assert_eq!(summary, output_after("### Start with a release notice"));
    assert!(cli(root, &["references", page, "--exact", "--json"], 1).trim() == "[]");
    assert_eq!(
        cli(root, &["references", "--graph", "--summary"], 0),
        summary
    );
    let before_build = tempfile::tempdir().unwrap();
    let plan_root = before_build.path();
    fs::write(plan_root.join("cumulus.json"), cited.to_string()).unwrap();
    assert_eq!(
        cli(plan_root, &["references", page, "--registry-only"], 0),
        output_after("### Trace a notice before the build")
    );
    assert!(cli(plan_root, &["references", page], 2).is_empty());
    fs::write(root.join("cumulus.json"), examples[1]).unwrap();
    let rule = r#"{"path":"platforms.json","pointer":"/os/1","equals":"Linux"}"#;
    assert!(guide.contains(rule));
    let mut guarded = registry.clone();
    guarded["claims"]["cli.platforms"]["sources"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::from_str(rule).unwrap());
    fs::write(root.join("cumulus.json"), guarded.to_string()).unwrap();
    suite["cases"]["drop-linux"]["expectBroken"] = json!(["cli.platforms"]);
    fs::write(root.join("cumulus.tests.json"), suite.to_string()).unwrap();
    assert_eq!(cli(root, &["test"], 0).trim(), "4 of 4 cases passed");
    fs::write(root.join("cumulus.json"), examples[1]).unwrap();
    let miss = cli(root, &["test"], 1);
    assert!(miss.contains("expected failure for cli.platforms"));
    assert!(miss.contains("3 of 4 cases passed"));
    suite["cases"]["drop-linux"]
        .as_object_mut()
        .unwrap()
        .remove("expectBroken");
    fs::write(root.join("cumulus.tests.json"), suite.to_string()).unwrap();
    let source = &mut registry["claims"]["cli.platforms"]["sources"][0];
    source.as_object_mut().unwrap().remove("pointer");
    fs::write(root.join("cumulus.json"), registry.to_string()).unwrap();
    let output = cli(root, &["test"], 1);
    assert!(output.contains("unexpected cli.platforms") && !output.contains("missed"));
    registry["claims"]["cli.platforms"]["sources"][0]["pointer"] = json!("/color");
    fs::write(root.join("cumulus.json"), registry.to_string()).unwrap();
    let output = cli(root, &["test"], 1);
    assert!(output.contains("unexpected cli.platforms") && output.contains("missed cli.platforms"));
    fs::write(root.join("cumulus.json"), examples[1]).unwrap();
    // Exercise the published workflow with both roles in the merge checkout.
    git(root, &["add", "cumulus.tests.json"]);
    let mut release: Value = serde_json::from_str(examples[0]).unwrap();
    release["color"] = json!("green");
    fs::write(root.join("platforms.json"), release.to_string()).unwrap();
    assert!(cli(root, &["affected", "--since", "HEAD"], 0).is_empty());
    let grouped = [
        "affected",
        "--since",
        "HEAD",
        "--changes-only",
        "--by-source",
    ];
    assert!(cli(root, &grouped, 0).is_empty());
    release["os"] = json!(["macOS"]);
    fs::write(root.join("platforms.json"), release.to_string()).unwrap();
    assert_eq!(
        cli(root, &["affected", "--since", "HEAD"], 0),
        output_after("# Cumulus")
    );
    assert_eq!(
        cli(
            root,
            &[
                "affected",
                "--since",
                "HEAD",
                "--changes-only",
                "--selectors"
            ],
            0
        ),
        output_after("### Find the selector that changed")
    );
    assert_eq!(
        cli(root, &grouped, 0),
        output_after("If two claims use the same release list")
    );
    git(root, &["commit", "-qam", "Remove Linux"]);
    git(root, &["checkout", "-q", "main"]);
    git(root, &["merge", "--no-ff", "-qm", "Test merge", "change"]);

    let checkout = tempfile::tempdir().unwrap();
    let dir = checkout.path();
    git(
        dir,
        &[
            "-c",
            "protocol.allow=never",
            "-c",
            "protocol.file.allow=user",
            "clone",
            "--no-local",
            "--depth=2",
            "--quiet",
            root.to_str().unwrap(),
            ".",
        ],
    );
    assert!(dir.join(".git/shallow").is_file());
    // The starter workflow reports both passages even without a review file.
    assert_eq!(
        cli(dir, &["affected", "--since", "HEAD^1", "--by-source"], 0),
        output_after("If two claims use the same release list")
    );
    assert!(!dir.join("cumulus.reviews.json").exists());
    cli(dir, &["affected", "--since", "missing", "--by-source"], 2);
    // The release changed. The old examples must ask for an updated edit.
    assert_eq!(
        fs::read_to_string(dir.join("cumulus.tests.json")).unwrap(),
        suite.to_string()
    );
    cli(dir, &["test"], 2);
    let summary = cli(dir, &["check", "--since", "HEAD^1", "--summary"], 1);
    assert!(summary.contains("cli.platforms") && summary.contains("occurrences=2"));
    assert!(!summary.contains("Download the Linux build."));
}

fn quoted_row(
    quote: &str,
    doc: &str,
    options: Value,
    reviews: &str,
) -> anyhow::Result<cumulus::Analysis> {
    let mut target = json!({"path":"README.md","quote":quote});
    target
        .as_object_mut()
        .unwrap()
        .extend(options.as_object().unwrap().clone());
    Project::from_files(BTreeMap::from([
        (
            "cumulus.json".into(),
            json!({"version":1, "documents":["README.md"], "claims":{
                "row":{"statement":"Forge support","review":"Count the forges.","maxAgeDays":30,
                       "targets":[target]}
            }})
            .to_string(),
        ),
        ("README.md".into(), doc.into()),
        ("cumulus.reviews.json".into(), reviews.into()),
    ]))?
    .require_reviews(true)
    .analyze(time::macros::date!(2026 - 12 - 12), Comparison::Current)
}

#[test]
fn copy_the_readme_row_into_a_list() {
    let guide = include_str!("../README.md");
    let target: Value = guide
        .split("```json\n")
        .skip(1)
        .map(|rest| serde_json::from_str::<Value>(rest.split_once("```").unwrap().0).unwrap())
        .find(|target| target.get("context").is_some())
        .unwrap();
    assert_eq!(target["path"], "README.md");
    let quote = target["quote"].as_str().unwrap();
    let row = "- **Shepherds pull requests across 10 Git forge families.**";
    let watch = |doc: &str, reviews: &str| quoted_row(quote, doc, target.clone(), reviews).unwrap();
    let first = watch(&format!("- Rotation\n{row}"), "{}");
    let reviews = serde_json::to_string(
        &first
            .record("row", Assessment::Supported, "Counted the families.")
            .unwrap(),
    )
    .unwrap();
    let unrelated = watch(&format!("- Pause rotation\n{row}"), &reviews);
    let chunks = unrelated.chunks(None).unwrap();
    assert_eq!(chunks.len(), 1);
    assert_eq!(chunks[0].text, row);
    assert_eq!(chunks[0].status, Status::Ok);
    let qualified = watch(&format!("- Pause rotation\n{row} On Linux only."), &reviews);
    assert_eq!(qualified.chunks(None).unwrap()[0].status, Status::Review);
}

#[test]
fn line_context_ignores_other_bullets_but_keeps_the_entire_qualifier() {
    let quote = "10 forge families";
    let old = "- Account rotation\r\n- Supports 10 forge families on macOS.\r\n- Privacy";
    let next =
        "## Changes\n\n- Rotation can pause\n- Supports 10 forge families on macOS.\n- Price";
    let line = json!({"context":"line"});
    for (scope, expected) in [(json!({}), Status::Review), (line.clone(), Status::Ok)] {
        let first = quoted_row(quote, old, scope.clone(), "{}").unwrap();
        let records = first
            .record("row", Assessment::Supported, "Counted in the CLI.")
            .unwrap();
        let reviews = serde_json::to_string(&records).unwrap();
        let moved = quoted_row(quote, next, scope.clone(), &reviews).unwrap();
        let chunks = moved.chunks(None).unwrap();
        let row = &chunks[0];
        assert_eq!(row.line, 4);
        assert_eq!(row.status, expected);
        assert_eq!(
            row.key == first.chunks(None).unwrap()[0].key,
            expected == Status::Ok
        );
        let output = serde_json::to_value(row).unwrap();
        if expected == Status::Ok {
            assert_eq!(output["context"], "line");
            assert_eq!(row.text, "- Supports 10 forge families on macOS.");
            assert_eq!((row.start_line, row.end_line), (4, 4));
        } else {
            assert!(output.get("context").is_none());
            assert_eq!((row.start_line, row.end_line), (3, 5));
        }
        let edit = next.replace("on macOS", "on Linux only");
        let changed = quoted_row(quote, &edit, scope, &reviews).unwrap();
        let changed = changed.chunks(None).unwrap();
        assert_eq!(changed[0].status, Status::Review);
        assert_ne!(row.key, changed[0].key);
        assert_ne!(row.fingerprint, changed[0].fingerprint);
    }
    let table = "| Feature | OS |\u{2028}| accès | Linux |\u{85}| 日 | macOS |";
    let analysis = quoted_row("accès", table, line.clone(), "{}").unwrap();
    let chunk = &analysis.chunks(None).unwrap()[0];
    assert_eq!(chunk.text, "| accès | Linux |");
    assert_eq!(chunk.line, 2);
    let old = quoted_row("accès", chunk.text, json!({}), "{}").unwrap();
    let reviews = old
        .record("row", Assessment::Supported, "Read table.")
        .unwrap();
    let new = quoted_row(
        "accès",
        chunk.text,
        line,
        &serde_json::to_string(&reviews).unwrap(),
    )
    .unwrap();
    assert_eq!(new.row("row").unwrap().status, Status::Review);
    assert_ne!(
        new.chunks(None).unwrap()[0].key,
        old.chunks(None).unwrap()[0].key
    );
}

#[test]
fn line_context_requires_a_unique_single_line_quote_outside_json_pointers() {
    for bad in [
        json!(null),
        json!("row"),
        json!(""),
        json!({"line":null}),
        json!(true),
    ] {
        assert!(quoted_row("x", "x", json!({"context":bad}), "{}").is_err());
    }
    let invalid = json!({"context":"line","pointer":"/cue"});
    assert!(quoted_row("x", r#"{"cue":"x"}"#, invalid, "{}").is_err());
    let line = json!({"context":"line"});
    for separator in [
        '\n', '\r', '\x0b', '\x0c', '\x1c', '\x1d', '\x1e', '\u{85}', '\u{2028}', '\u{2029}',
    ] {
        let quote = format!("x{separator}y");
        let err = quoted_row(&quote, &quote, line.clone(), "{}")
            .err()
            .unwrap();
        assert!(format!("{err:#}").contains("single line"), "{err:#}");
    }
    for text in ["missing", "xxx", "xx\nxx"] {
        let err = quoted_row("xx", text, line.clone(), "{}").err().unwrap();
        assert!(format!("{err:#}").contains("missing or ambiguous"));
    }
}

#[test]
fn term_search_can_skip_entire_passages_without_hiding_siblings() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    fs::write(
        dir.join("docs.md"),
        "playback.load()\nplayback.play()\nplayback.extend()\n\nplayback.extra()",
    )
    .unwrap();
    fs::write(
        dir.join("scene.json"),
        r#"{"voice":"playback.load", "caption":"playback.extra"}"#,
    )
    .unwrap();
    let claim = |target: Value| {
        json!({
            "statement":"API","maxAgeDays":30,"terms":["PLAYBACK."],"review":"Compare with source","targets":[target]
        })
    };
    fs::write(dir.join("cumulus.json"),json!({
        "version":1,"documents":["docs.md","scene.json"],
        "claims":{
            "all":claim(json!({"path":"docs.md","quote":"playback.extend()"})),
            "row":claim(json!({"path":"docs.md","quote":"playback.play()","context":"line"})),
            "voice":claim(json!({"path":"scene.json","pointer":"/voice","quote":"playback.load"}))
        }
    }).to_string()).unwrap();
    let matches = |args: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_cumulus"))
            .current_dir(dir)
            .args(["candidates", "--json"])
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let hits: Vec<Value> = serde_json::from_slice(&output.stdout).unwrap();
        hits.into_iter()
            .map(|h| {
                (
                    h["path"].as_str().unwrap().to_owned(),
                    h["line"].as_u64().unwrap(),
                    h["matches"].clone(),
                )
            })
            .collect::<Vec<_>>()
    };
    let prior = matches(&[]);
    assert_eq!(prior[0].2, json!(["all", "row", "voice"]));
    assert_eq!(prior.last().unwrap().2, json!(["all", "row"]));
    assert_eq!(
        matches(&["--uncovered"]),
        vec![
            ("docs.md".into(), 1, json!(["row", "voice"])),
            ("docs.md".into(), 2, json!(["voice"])),
            ("docs.md".into(), 3, json!(["row", "voice"])),
            ("docs.md".into(), 5, json!(["all", "row", "voice"])),
            ("scene.json".into(), 1, json!(["all", "row", "voice"]))
        ]
    );
}

#[test]
fn one_index_serves_more_than_two_gib_of_individual_literal_searches() {
    // Adding quiet material must not turn a grouped scan into a budget error.
    // Include a shared term, a match past the old 512-term boundary, and a
    // Unicode fold in a separate paragraph outside the watch.
    let mut claims = serde_json::Map::new();
    for i in 0..70 {
        let mut terms: Vec<_> = (0..16).map(|n| format!("term-{i}-{n}.")).collect();
        if i == 0 || i == 69 {
            terms.push("straße".to_owned());
        }
        claims.insert(
            format!("entry{i}"),
            json!({
                "statement":"A value.", "review":"Inspect it.", "maxAgeDays": 30,
                "mentions": terms, "terms": terms
            }),
        );
    }
    let file = format!(
        "straße term-69-15.\n\n{}\n\nSTRASSE TERM-69-15.\n",
        ".".repeat(2 << 20)
    );
    let config = json!({"version":1,"documents":["guide.md"],"claims":claims});
    let project = Project::from_files(BTreeMap::from([
        ("cumulus.json".into(), config.to_string()),
        ("guide.md".into(), file),
    ]))
    .unwrap();
    let analysis = project.scan().unwrap();
    for id in ["entry0", "entry69"] {
        let occurrences = &analysis.row(id).unwrap().occurrences;
        assert_eq!(occurrences.len(), 1);
        assert_eq!(occurrences[0].line, 1);
    }
    for hits in [
        analysis.candidates().unwrap(),
        analysis.uncovered_candidates().unwrap(),
    ] {
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].line, 5);
        assert_eq!(hits[0].matches, ["entry0", "entry69"]);
    }
}

#[test]
fn selected_changes_keep_breakage_and_drop_unrelated_review_debt() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let sources = root.join("cli");
    fs::create_dir(&sources).unwrap();
    git(&sources, &["init", "-q"]);
    let write = |name: &str, text: &str| fs::write(sources.join(name), text).unwrap();
    write(
        "config.json",
        r#"{"size":1,"pin":2,"removed":null,"other":1}"#,
    );
    write("usage", "wait\n");
    write("gone", "");
    git(&sources, &["add", "."]);
    git(&sources, &["commit", "-qm", "base"]);
    fs::write(root.join("guide.md"), "install").unwrap();
    fs::write(root.join("local"), "local").unwrap();
    let mut claims = serde_json::Map::new();
    for (id, selector) in [
        ("debt", json!({"path":"config.json","pointer":"/size"})),
        (
            "pin",
            json!({"path":"config.json","pointer":"/pin","equals":2}),
        ),
        (
            "removed",
            json!({"path":"config.json","pointer":"/removed"}),
        ),
        ("stale", json!({"path":"config.json","pointer":"/never"})),
        ("gone", json!({"path":"gone"})),
        ("absent", json!({"path":"absent"})),
        ("cli", json!({"path":"usage","line":"wait"})),
    ] {
        let mut source = selector;
        source["repository"] = json!("cli");
        claims.insert(
            id.into(),
            json!({"statement":id,"review":"read","maxAgeDays":1,
                       "sources":[source],"mentions":["install"]}),
        );
    }
    claims.insert(
        "shared".into(),
        json!({"statement":"both","review":"read","dependsOn":["debt","removed"]}),
    );
    claims.insert(
        "guide".into(),
        json!({"statement":"guide","review":"read","dependsOn":["shared"],"mentions":["install"]}),
    );
    claims.insert(
        "local".into(),
        json!({"statement":"local","review":"read","maxAgeDays":1,
                       "sources":[{"path":"local"}],"mentions":["install"]}),
    );
    let registry = json!({"version":1,"documents":["guide.md"],"claims":claims});
    fs::write(root.join("cumulus.json"), registry.to_string()).unwrap();
    let run = |cmd: &str, flags: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_cumulus"))
            .current_dir(root)
            .args([
                cmd, "--repo", "cli=cli", "--in", "cli", "--since", "HEAD", "--json",
            ])
            .args(flags)
            .output()
            .unwrap()
    };
    let rows = |flags: &[&str]| {
        let result = run("affected", flags);
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        serde_json::from_slice::<Vec<Value>>(&result.stdout).unwrap()
    };
    assert_eq!(rows(&[]).len(), 10);
    assert!(rows(&["--changes-only"]).is_empty());
    write(
        "config.json",
        r#"{"size":1,"pin":2,"removed":null,"other":2}"#,
    );
    assert!(rows(&["--changes-only", "--summary"]).is_empty());
    write("config.json", r#"{"size":1,"pin":3,"other":2}"#);
    write("usage", "navigate\n");
    fs::remove_file(sources.join("gone")).unwrap();
    let changed = rows(&["--changes-only", "--summary"]);
    let ids: Vec<_> = changed
        .iter()
        .map(|item| item["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["pin", "removed", "gone", "cli", "shared", "guide"]);
    assert!(changed[..4].iter().all(|v| v["status"] == "failed"));
    assert_eq!(changed[5]["occurrenceCount"], 1);
    assert_eq!(
        rows(&["--changes-only"])[5]["occurrences"][0]["path"],
        "guide.md"
    );
    assert_eq!(run("check", &[]).status.code(), Some(1));
    assert_eq!(run("check", &["--changes-only"]).status.code(), Some(2));
    write("config.json", "{");
    let invalid = run("affected", &["--changes-only"]);
    assert_eq!(invalid.status.code(), Some(2));
    assert!(invalid.stdout.is_empty());
}
