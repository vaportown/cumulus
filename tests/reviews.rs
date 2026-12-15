use cumulus::{Assessment, Comparison, Project};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Write,
    path::Path,
    process::{Command, Output, Stdio},
};
use time::macros::date;
const DAY: time::Date = date!(2026 - 12 - 13);

fn setup() -> BTreeMap<String, String> {
    BTreeMap::from([
        ("cumulus.json".into(),json!({
           "version":1, "documents":["guide.md"], "claims":{
              "leaf":{"statement":"Linux","review":"Check scope","dependsOn":["middle"]},
              "middle":{"statement":"Build","review":"Check CI","dependsOn":["root"]},
              "root":{"statement":"Release","review":"Check the platforms","sources":[{"path":"platforms","contains":"Linux"}]}
           }
        }).to_string()),
        ("guide.md".into(),"<!-- claim[leaf] -->\nRuns on Linux.".into()),
        ("platforms".into(),"Linux".into())
    ])
}
fn call(root: &Path, args: &[&str], stdin: &[u8]) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_cumulus"))
        .current_dir(root)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let written = child.stdin.take().unwrap().write_all(stdin);
    let output = child.wait_with_output().unwrap();
    if output.status.success() {
        written.unwrap();
    }
    output
}
fn temp() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for (path, body) in setup() {
        fs::write(dir.path().join(path), body).unwrap()
    }
    dir
}
#[test]
fn reviews_accept_only_string_verdicts_and_visible_evidence() {
    let mut files = setup();
    let first = Project::from_files(files.clone())
        .unwrap()
        .analyze(DAY, Comparison::Current)
        .unwrap();
    let approved = first
        .record("root", Assessment::Supported, "Release 4")
        .unwrap();
    let mut bad = serde_json::to_value(approved).unwrap();
    bad["root"]["assessment"] = json!({"supported":null});
    files.insert("cumulus.reviews.json".into(), bad.to_string());
    assert!(Project::from_files(files).unwrap().scan().is_err());
    for missing in [
        "\0",
        "\u{200b}",
        "\u{2800}",
        "\u{3164}",
        "\u{115f}",
        "\u{ffa0}\u{1160}\u{2800}",
        "\u{feff}\u{200c} ",
        " \n \t ",
        "build\0log",
    ] {
        assert!(
            first
                .record("root", Assessment::Supported, missing)
                .is_err()
        );
    }
    assert!(
        first
            .record("root", Assessment::Supported, "版本 4\nlinux ✓")
            .is_ok()
    );
}

#[test]
fn single_record_never_prints_a_file_it_cannot_read_back() {
    let dir = temp();
    let root = dir.path();
    let mut value = json!({"root":{"assessment":"supported","evidence":"","date":"2001-01-01","fingerprint":"a".repeat(64)}});
    let len = value.to_string().len();
    value["root"]["evidence"] = json!("x".repeat((8 << 20) - len));
    fs::write(root.join("cumulus.reviews.json"), value.to_string()).unwrap();
    let out = call(
        root,
        &[
            "record",
            "leaf",
            "inconclusive",
            "--evidence",
            "Further checks required",
        ],
        &[],
    );
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty());
    assert!(String::from_utf8_lossy(&out.stderr).contains("8 MiB"));
}

fn prepare(root: &Path, ids: &[&str]) -> Value {
    let mut args = vec!["prepare"];
    args.extend_from_slice(ids);
    let out = call(root, &args, &[]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let mut raw: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(raw["version"], 1);
    assert_eq!(raw["base"].as_str().unwrap().len(), 64);
    for (_, decision) in raw["decisions"].as_object_mut().unwrap() {
        assert_eq!(decision["assessment"], Value::Null);
        assert_eq!(decision["evidence"], "");
        decision["assessment"] = json!("supported");
        decision["evidence"] = json!("Release / build 41");
    }
    raw
}
fn batch(root: &Path, raw: &Value) -> Value {
    let out = call(root, &["record-batch"], &serde_json::to_vec(raw).unwrap());
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}
fn rejects(root: &Path, raw: &Value, msg: &str) {
    let out = call(root, &["record-batch"], &serde_json::to_vec(raw).unwrap());
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty());
    let error = String::from_utf8_lossy(&out.stderr);
    assert!(error.contains(msg), "expected {msg:?} in {error:?}");
}
#[test]
fn batch_recomputes_every_intermediate_and_preserves_unspecified_verdicts() {
    let dir = temp();
    let root = dir.path();
    let path = root.join("cumulus.reviews.json");
    let raw = prepare(root, &[]);
    assert_eq!(raw["decisions"].as_object().unwrap().len(), 3);
    let mut leaf = prepare(root, &["leaf"]);
    rejects(root, &leaf, "dependencies");
    for assessment in ["contradicted", "inconclusive"] {
        leaf["decisions"]["leaf"]["assessment"] = json!(assessment);
        assert_eq!(batch(root, &leaf)["leaf"]["assessment"], assessment);
    }
    // The ordering of keys in the input is the reverse of the dependency order.
    let full = batch(root, &raw);
    assert!(!path.exists());
    fs::write(&path, full.to_string()).unwrap();
    let out = call(root, &["check", "--require-reviews"], &[]);
    assert!(out.status.success());
    assert_eq!(prepare(root, &[])["decisions"], json!({}));
    rejects(root, &raw, "stored reviews changed");
    let mut adverse = prepare(root, &["root", "leaf"]);
    adverse["decisions"]["root"]["assessment"] = json!("contradicted");
    rejects(root, &adverse, "dependencies");
    adverse["decisions"].as_object_mut().unwrap().remove("leaf");
    let next = batch(root, &adverse);
    assert_eq!(next["leaf"], full["leaf"]);
    assert_eq!(next["middle"], full["middle"]);
    fs::write(&path, next.to_string()).unwrap();
    let restored = prepare(root, &["root", "leaf"]);
    assert_eq!(batch(root, &restored), full);
    let mut expired = next.clone();
    expired["middle"]["date"] = json!("2000-01-01");
    fs::write(&path, expired.to_string()).unwrap();
    rejects(root, &prepare(root, &["root", "leaf"]), "dependencies");
}

#[test]
fn a_stale_source_or_passage_rejects_every_verdict_without_output() {
    let dir = temp();
    let root = dir.path();
    let raw = prepare(root, &[]);
    fs::write(
        root.join("guide.md"),
        "<!-- claim[leaf] -->\nRuns on Linux. Only on ARM.",
    )
    .unwrap();
    for opinion in ["supported", "contradicted", "inconclusive"] {
        let mut copy = raw.clone();
        copy["decisions"]["leaf"]["assessment"] = json!(opinion);
        rejects(root, &copy, "evidence inputs changed");
    }
    let current = prepare(root, &[]);
    fs::write(root.join("platforms"), "macOS").unwrap();
    rejects(root, &current, "evidence inputs changed");
    let mut changed = prepare(root, &[]);
    rejects(root, &changed, "resolve failed checks");
    for entry in changed["decisions"].as_object_mut().unwrap().values_mut() {
        entry["assessment"] = json!("inconclusive");
    }
    assert_eq!(batch(root, &changed)["root"]["assessment"], "inconclusive");
    assert!(!root.join("cumulus.reviews.json").exists());
}

#[test]
fn batch_requires_explicit_strict_decisions_and_bounded_utf8() {
    use cumulus::ReviewBatch;
    let dir = temp();
    let root = dir.path();
    let good = prepare(root, &["root"]);
    let valid = good.to_string();
    let entry = &good["decisions"]["root"];
    let parse = |data: String| ReviewBatch::read(data.as_bytes());
    assert!(parse(valid.clone()).is_ok());
    for input in [
        valid.replace("\"root\":", &format!(r#""r\u006fot":{entry},"root":"#)),
        valid.replace("\"version\":1", "\"version\":1,\"version\":1"),
        valid.replace("\"assessment\":", "\"date\":\"2026-12-12\",\"assessment\":"),
        valid.replace("\"version\":1", "\"version\":2"),
        valid.replace("\"supported\"", "{\"supported\":null}"),
        valid.replace("\"supported\"", "null"),
        valid.replace("Release / build 41", "\u{200b}"),
        valid.replace("Release / build 41", "  "),
        valid.replace("\"decisions\":", "\"extra\":0,\"decisions\":"),
        valid.replace("\"root\":", "\"$serde_json::private::Number\":"),
        valid.replace(&entry.to_string(), "[]"),
        valid.clone() + "{}",
        "[".repeat(65) + &"]".repeat(65),
        valid.clone() + &" ".repeat(8 << 20),
    ] {
        assert!(parse(input).is_err());
    }
    assert!(ReviewBatch::read(&[0xff][..]).is_err());
    assert!(ReviewBatch::read(&b"{}"[..]).is_err());
    let mut unknown = good.clone();
    unknown["decisions"]["other"] = entry.clone();
    rejects(root, &unknown, "unknown claim");
    let duplicate = call(root, &["prepare", "leaf", "leaf"], &[]);
    assert_eq!(duplicate.status.code(), Some(2));
    assert!(duplicate.stdout.is_empty());
    let blank = call(root, &["prepare"], &[]);
    assert!(blank.status.success());
    rejects(
        root,
        &serde_json::from_slice(&blank.stdout).unwrap(),
        "assessment",
    );
}

#[test]
fn the_batch_in_the_readme_starts_from_the_platforms_example() {
    let guide = include_str!("../README.md");
    let blocks = |lang| {
        guide
            .split(&format!("```{lang}\n"))
            .skip(1)
            .map(|part| part.split_once("```").unwrap().0)
            .collect::<Vec<_>>()
    };
    let md = blocks("md");
    let data = blocks("json");
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for (name, value) in [
        ("README.md", md[0]),
        ("install.md", md[1]),
        ("platforms.json", data[0]),
        ("cumulus.json", data[1]),
    ] {
        fs::write(root.join(name), value).unwrap();
    }
    for command in [
        "cumulus prepare cli.platforms > decisions.json",
        "cumulus chunks cli.platforms",
        "cumulus record-batch < decisions.json > review.next.json",
        "cumulus chunks --require-reviews --jsonl",
    ] {
        assert!(guide.lines().any(|line| line == command));
    }
    let packet = prepare(root, &["cli.platforms"]);
    let strict = || {
        call(root, &["check", "--require-reviews"], &[])
            .status
            .code()
    };
    assert_eq!(strict(), Some(1));
    let chunks = call(root, &["chunks", "cli.platforms", "--json"], &[]);
    assert!(chunks.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&chunks.stdout)
            .unwrap()
            .as_array()
            .unwrap()
            .len(),
        2
    );
    let mut release: Value = serde_json::from_str(data[0]).unwrap();
    let original = release["color"].clone();
    release["color"] = json!("green");
    assert_ne!(original, release["color"]);
    let color = release.to_string();
    fs::write(root.join("platforms.json"), &color).unwrap();
    let proposed = batch(root, &packet);
    fs::write(
        root.join("cumulus.reviews.json"),
        serde_json::to_vec(&proposed).unwrap(),
    )
    .unwrap();
    assert_eq!(prepare(root, &[])["decisions"], json!({}));
    assert_eq!(strict(), Some(0));
    let exported = call(root, &["chunks", "--require-reviews", "--jsonl"], &[]);
    assert!(exported.status.success());
    let text = String::from_utf8(exported.stdout).unwrap();
    let locations: Vec<_> = text
        .lines()
        .map(|line| {
            let chunk: Value = serde_json::from_str(line).unwrap();
            assert_eq!(chunk["claim"], "cli.platforms");
            assert_eq!(chunk["status"], "ok");
            assert_eq!(chunk["assessment"], "supported");
            (
                chunk["path"].as_str().unwrap().to_owned(),
                chunk["line"].as_u64().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        locations,
        [("README.md".into(), 2), ("install.md".into(), 4)]
    );
    let named = prepare(root, &["cli.platforms"]);
    assert_eq!(packet["decisions"], named["decisions"]);
    fs::write(
        root.join("platforms.json"),
        color.replace("Linux", "FreeBSD"),
    )
    .unwrap();
    assert_eq!(strict(), Some(1));
    rejects(root, &named, "evidence inputs changed");
}

#[test]
fn a_saved_edit_combines_the_source_and_document_cases() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let registry = json!({"version": 1, "documents":["guide.md"], "claims":{
        "build":{"statement":"Bundled skill","review":"Check digest","sources":[{"path":"guide.md"}]},
        "guide":{"statement":"Platforms","review":"Test installation","maxAgeDays":30},
        "download":{"statement":"Download","review":"Check steps","dependsOn":["build","guide"]}
    }});
    fs::write(root.join("cumulus.json"), registry.to_string()).unwrap();
    let path = root.join("guide.md");
    let guide = "<!-- claim[guide] -->\nUse Linux.\n\n<!-- watch[download] -->\nDownload the CLI.";
    fs::write(&path, guide).unwrap();
    let reviews = batch(root, &prepare(root, &[]));
    fs::write(root.join("cumulus.reviews.json"), reviews.to_string()).unwrap();
    let check = || {
        call(
            root,
            &["check", "--require-reviews", "--summary", "--json"],
            &[],
        )
    };
    assert!(check().status.success());

    let mut source = json!({"path":"guide.md","before":"Linux.","after":"Linux on ARM64 only."});
    let mut document = source.clone();
    source["expect"] = json!(["build", "download"]);
    document["kind"] = json!("document");
    document["expect"] = json!(["guide", "download"]);
    let suite = json!({"version":1,"cases":{"file":source,"phrase":document}});
    fs::write(root.join("cumulus.tests.json"), suite.to_string()).unwrap();
    let results = Project::open(root).unwrap().test_cases().unwrap();
    assert_eq!(results.len(), 2);
    assert!(results.iter().all(|case| case.passed));
    let predicted: BTreeSet<_> = results
        .iter()
        .flat_map(|case| case.affected.iter().map(String::as_str))
        .collect();

    fs::write(path, guide.replace("Linux.", "Linux on ARM64 only.")).unwrap();
    let output = check();
    assert_eq!(output.status.code(), Some(1));
    let claims: Vec<Value> = serde_json::from_slice(&output.stdout).unwrap();
    let actual: BTreeSet<_> = claims
        .iter()
        .map(|row| row["id"].as_str().unwrap())
        .collect();
    assert_eq!(predicted, actual);
}

#[test]
fn json_is_optional_on_each_review_command() {
    let dir = temp();
    let root = dir.path();
    let packet = prepare(root, &["root"]);
    let data = serde_json::to_vec(&packet).unwrap();
    let commands: &[&[&str]] = &[
        &["prepare", "root"],
        &["record-batch"],
        &[
            "record",
            "root",
            "supported",
            "--evidence",
            "Release / build 41",
        ],
    ];
    for &args in commands {
        let input = if args[0] == "record-batch" {
            data.as_slice()
        } else {
            &[]
        };
        let plain = call(root, args, input);
        assert!(plain.status.success(), "{plain:?}");
        let _: Value = serde_json::from_slice(&plain.stdout).unwrap();
        for position in [0, 1, args.len()] {
            let mut explicit = args.to_vec();
            explicit.insert(position, "--json");
            let out = call(root, &explicit, input);
            assert!(
                out.status.success(),
                "{explicit:?}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            assert_eq!(out.stdout, plain.stdout);
            assert!(out.stderr.is_empty());
        }
    }
    for invalid in [b"{}".as_slice(), br#"{"decisions":null}"#] {
        let out = call(root, &["record-batch", "--json"], invalid);
        assert_eq!(out.status.code(), Some(2));
        assert!(out.stdout.is_empty());
    }
    assert!(!root.join("cumulus.reviews.json").exists());
}

#[test]
fn a_previous_check_cannot_authorize_a_different_export() {
    let dir = temp();
    let root = dir.path();
    let reviews = batch(root, &prepare(root, &[]));
    let file = root.join("cumulus.reviews.json");
    fs::write(&file, reviews.to_string()).unwrap();
    let check = call(root, &["check", "--require-reviews"], &[]);
    assert!(check.status.success(), "{check:?}");
    let strict = ["chunks", "--require-reviews", "leaf", "--json"];
    let ordinary = ["chunks", "leaf", "--json"];
    let approved = call(root, &strict, &[]);
    assert!(approved.status.success(), "{approved:?}");
    assert_eq!(approved.stdout, call(root, &ordinary, &[]).stdout);

    fs::write(
        root.join("guide.md"),
        "<!-- claim[leaf] -->\nEdited after the check.",
    )
    .unwrap();
    let repair = call(root, &ordinary, &[]);
    assert!(repair.status.success());
    let rows: Value = serde_json::from_slice(&repair.stdout).unwrap();
    assert_eq!(rows[0]["text"], "Edited after the check.");
    for args in [
        &strict[..],
        &["chunks", "--require-reviews", "--jsonl"],
        &["chunks", "--require-reviews"],
    ] {
        let out = call(root, args, &[]);
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        assert!(out.stdout.is_empty());
        let message = String::from_utf8(out.stderr).unwrap();
        assert!(message.contains("check --require-reviews"));
        assert!(!message.contains("Edited after"));
    }
    for args in [
        &["chunks", "missing", "--require-reviews"][..],
        &["chunks", "--require-reviews", "--json", "--jsonl"],
    ] {
        let bad = call(root, args, &[]);
        assert_eq!(bad.status.code(), Some(2));
        assert!(bad.stdout.is_empty());
    }
    fs::write(file, "{").unwrap();
    let bad = call(root, &strict, &[]);
    assert_eq!(bad.status.code(), Some(2));
    assert!(bad.stdout.is_empty());
}

#[test]
fn a_claim_without_passages_can_block_a_filtered_export() {
    let dir = temp();
    let root = dir.path();
    let registry = root.join("cumulus.json");
    let mut config: Value = serde_json::from_str(&fs::read_to_string(&registry).unwrap()).unwrap();
    config["claims"]["other"] = json!({"statement":"Version","review":"Compare versions",
        "sources":[{"path":"version","pointer":"/v"}]});
    config["claims"]["peer"] =
        json!({"statement":"Download","review":"Run installer","dependsOn":["other"]});
    fs::write(
        root.join("guide.md"),
        "<!-- claim[leaf] -->\nRuns on Linux.\n\n<!-- claim[peer] -->\nDownload the release.",
    )
    .unwrap();
    fs::write(&registry, config.to_string()).unwrap();
    let write_version = |value: Value| fs::write(root.join("version"), value.to_string()).unwrap();
    write_version(json!({"v":"1.0"}));
    let reviews = batch(root, &prepare(root, &[]));
    let save = |map: &Value| fs::write(root.join("cumulus.reviews.json"), map.to_string()).unwrap();
    let strict = ["chunks", "leaf", "--jsonl", "--require-reviews"];
    for fail in [
        "missing",
        "old",
        "changed",
        "failed",
        "contradicted",
        "inconclusive",
    ] {
        let mut map = reviews.clone();
        let mut version = json!({"v":"1.0"});
        match fail {
            "changed" => version["v"] = json!("1.0.1"),
            "failed" => version = json!({}),
            "missing" => {
                map.as_object_mut().unwrap().remove("other").unwrap();
            }
            "old" => map["other"]["date"] = json!("2000-01-01"),
            _ => map["other"]["assessment"] = json!(fail),
        }
        save(&map);
        write_version(version);
        let repair = call(root, &["chunks", "leaf"], &[]);
        assert!(repair.status.success(), "{repair:?}");
        let passage: Value = serde_json::from_slice(&repair.stdout).unwrap();
        assert_eq!(passage["status"], "ok");
        assert_eq!(passage["assessment"], "supported");
        let out = call(root, &strict, &[]);
        assert_eq!(out.status.code(), Some(1), "{fail} {out:?}");
        assert!(out.stdout.is_empty());
    }
    save(&reviews);
    let out = call(
        root,
        &["chunks", "other", "--require-reviews", "--json"],
        &[],
    );
    assert!(out.status.success(), "{out:?}");
    assert_eq!(out.stdout, b"[]\n");
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(48))]

    #[test]
    fn strict_export_matches_check_before_filtering(
        // Keep supported inputs in the sample alongside combinations of
        // changed text, failed sources, and missing or stale records.
        edits in proptest::prop_oneof![1 => proptest::strategy::Just(0u8), 3 => 0u8..64],
        claim in proptest::sample::select(vec!["leaf", "middle", "root"]),
        filter in proptest::bool::ANY,
        array in proptest::bool::ANY,
        padding in 0usize..12,
    ) {
        let dir = temp();
        let root = dir.path();
        let mut map = batch(root, &prepare(root, &[]));
        if edits & 1 != 0 {
            map.as_object_mut().unwrap().remove(claim).unwrap();
        } else if edits & 2 != 0 {
            map[claim]["date"] = json!("2000-01-01");
        } else if edits & 4 != 0 {
            map[claim]["assessment"] = json!("inconclusive");
        }
        fs::write(root.join("cumulus.reviews.json"), map.to_string()).unwrap();
        let original = fs::read_to_string(root.join("guide.md")).unwrap();
        let mut guide = "\n".repeat(padding) + &original;
        if edits & 8 != 0 {
            guide.push_str(" Also on ARM.");
        }
        if edits & 16 != 0 {
            guide.push_str("\n\n");
            guide.push_str(&original);
        }
        fs::write(root.join("guide.md"), guide).unwrap();
        if edits & 32 != 0 {
            fs::write(root.join("platforms"), "macOS").unwrap();
        }

        let check = call(root, &["check", "--require-reviews"], &[]);
        let mut args = vec!["chunks", if array { "--json" } else { "--jsonl" }];
        if filter {
            args.push(claim);
        }
        let repair = call(root, &args, &[]);
        assert!(repair.status.success(), "{repair:?}");
        args.push("--require-reviews");
        let export = call(root, &args, &[]);
        assert_eq!(check.status.code(), Some(i32::from(edits != 0)), "{check:?}");
        assert_eq!(export.status.code(), check.status.code(), "{export:?}");
        if check.status.success() {
            assert_eq!(export.stdout, repair.stdout);
        } else {
            assert!(export.stdout.is_empty());
        }
    }
}
