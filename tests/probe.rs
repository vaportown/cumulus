use cumulus::{Probe, Project};
use proptest::prelude::*;
use serde_json::{Value, json};
use std::{collections::BTreeMap, fs, os::unix::fs::symlink, process::Command};

fn project(registry: &Value, path: &str, body: &str) -> Project {
    Project::from_files(BTreeMap::from([
        ("cumulus.json".into(), registry.to_string()),
        (path.into(), body.into()),
    ]))
    .unwrap()
}

#[test]
fn the_same_command_can_be_watched_as_text_and_evidence() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let config = json!({"version":1, "documents":["AGENTS.md"],"claims":{
        "guide":{"statement":"Guide","review":"Read","dependsOn":["text","command"]},
        "command":{"statement":"Run the tests","review":"Try it",
            "sources":[{"path":"AGENTS.md","line":"cumulus test"}]},
        "text":{"statement":"Review the block","review":"Read","maxAgeDays":30}
    }});
    let block = "<!-- watch[text] -->\r\n```sh\r\ncumulus affected\r\ncumulus test\r\ncumulus check\r\n```\r\n\r\nEnd";
    fs::write(root.join("cumulus.json"), config.to_string()).unwrap();
    fs::write(root.join("AGENTS.md"), block).unwrap();
    for input in ["cumulus.reviews.json", "cumulus.tests.json"] {
        fs::write(root.join(input), "malformed").unwrap();
    }
    let p = Project::open(root).unwrap().require_reviews(true);
    let report: Probe = p
        .probe("AGENTS.md", "cumulus test\r", "cumulus train\r\n", None)
        .unwrap();
    assert_eq!(
        serde_json::to_value(&report).unwrap(),
        json!({
            "path":"AGENTS.md","repository":null,"source":["command","guide"],
            "document":["guide","text"],"broken":["command"],"affected":["command","guide","text"]
        })
    );
    let wording = p
        .probe("AGENTS.md", "check", "check --summary", None)
        .unwrap();
    assert!(wording.source.unwrap().is_empty());
    assert_eq!(wording.affected, ["guide", "text"]);
    let outside = p.probe("AGENTS.md", "End", "", None).unwrap();
    assert!(outside.source.unwrap().is_empty());
    assert!(outside.document.unwrap().is_empty());
    assert!(outside.affected.is_empty());
    assert_eq!(fs::read_to_string(root.join("AGENTS.md")).unwrap(), block);

    let suite = json!({"version":1, "cases":{
        "source":{"path":"AGENTS.md","before":"cumulus test\r","after":"cumulus train\r\n",
                  "expect":["command","guide"],"expectBroken":["command"]},
        "text":{"kind":"document","path":"AGENTS.md","before":"cumulus test\r","after":"cumulus train\r\n",
                "expect":["guide","text"]}
    }});
    fs::write(root.join("cumulus.tests.json"), suite.to_string()).unwrap();
    let rows = p.test_cases().unwrap();
    assert!(rows.iter().all(|row| row.passed));
    assert_eq!(rows[0].affected, report.source.unwrap());
    assert_eq!(rows[0].broken.as_ref(), Some(&report.broken));
    assert_eq!(rows[1].affected, report.document.unwrap());
}

#[test]
fn unregistered_paths_are_refused_before_file_access() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(
        root.join("cumulus.json"),
        json!({"version":1,"documents":["guide.md"],"claims":{
            "step":{"statement":"Run","review":"Read","maxAgeDays":1}
        }})
        .to_string(),
    )
    .unwrap();
    symlink("missing", root.join("link")).unwrap();
    symlink("missing", root.join("guide.md")).unwrap();
    let p = Project::open(root).unwrap();
    for path in [
        "missing",
        "link",
        "../guide.md",
        "./guide.md",
        "GUIDE.md",
        "/guide.md",
    ] {
        let err = p.probe(path, "old", "new", None).unwrap_err();
        assert!(format!("{err:#}").contains("unregistered"));
    }
    let err = p.probe("guide.md", "old", "new", None).unwrap_err();
    assert!(format!("{err:#}").contains("symlink"));
}

#[test]
fn source_lookups_skip_unrelated_document_patterns_and_bindings() {
    let config = json!({"version":1,"documents":["docs/*.md"],"claims":{
        "local":{"statement":"Local","review":"Read","sources":[{"path":"manifest"}]},
        "remote":{"statement":"Remote","review":"Read","sources":[{"repository":"app","path":"manifest","contains":"on"}]},
        "remote.note":{"statement":"Note","review":"Read","dependsOn":["remote"]}
    }});
    let mut p = project(&config, "manifest", "local");
    let probe = p.probe("manifest", "local", "other", None).unwrap();
    assert_eq!(probe.source.unwrap(), ["local"]);
    assert!(probe.document.is_none());
    assert!(p.probe("manifest", "on", "off", Some("app")).is_err());
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("manifest"), "on").unwrap();
    p.bind("app", dir.path()).unwrap();
    let remote = p.probe("manifest", "on", "off", Some("app")).unwrap();
    assert_eq!(remote.repository.as_deref(), Some("app"));
    assert!(remote.document.is_none());
    assert_eq!(remote.affected, ["remote", "remote.note"]);
    assert_eq!(remote.broken, ["remote"]);
    assert_eq!(
        fs::read_to_string(dir.path().join("manifest")).unwrap(),
        "on"
    );
    assert!(p.probe("manifest", "on", "off", Some("other")).is_err());
}

#[test]
fn only_tracked_files_match_a_document_glob() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let config = json!({"version":1,"documents":["*.md"],"claims":{
        "guide":{"statement":"Command","review":"Read","maxAgeDays":1,"mentions":["Run"]}
    }});
    fs::write(root.join("cumulus.json"), config.to_string()).unwrap();
    for path in ["guide.md", "scratch.md"] {
        fs::write(root.join(path), "Run once").unwrap();
    }
    for args in [&["init", "-q", "--template="][..], &["add", "guide.md"]] {
        assert!(
            Command::new("git")
                .current_dir(root)
                .env_clear()
                .env("PATH", std::env::var_os("PATH").unwrap())
                .env("HOME", root)
                .env("TMPDIR", root)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .args(args)
                .status()
                .unwrap()
                .success()
        );
    }
    let p = Project::open(root).unwrap();
    let row = p.probe("guide.md", "once", "twice", None).unwrap();
    assert_eq!(
        serde_json::to_value(&row).unwrap(),
        json!({
            "path":"guide.md","repository":null,"source":null,"document":["guide"],
            "broken":[],"affected":["guide"]
        })
    );
    assert!(
        p.probe("scratch.md", "once", "twice", None)
            .unwrap_err()
            .to_string()
            .contains("unregistered")
    );
}

#[test]
fn edit_errors_distinguish_missing_and_overlapping_literals() {
    let config = json!({"version":1,"documents":[],"claims":{
        "mode":{"statement":"Read","review":"Check","sources":[{"path":"script"}]}
    }});
    let p = project(&config, "script", "☁☁☁\r\n");
    for (before, after, reason) in [
        ("", "private", "before must be nonempty"),
        ("\r\n", "\n", "replacement has no effect"),
        ("private", "public", "probe: script: before is absent"),
        (
            "☁☁",
            "private",
            "probe: script: before matches more than once",
        ),
    ] {
        let err = p.probe("script", before, after, None).unwrap_err();
        assert_eq!(format!("{err:#}"), reason);
    }
}

#[test]
fn a_lost_or_duplicated_quote_names_the_registered_claim_without_exposing_the_edit() {
    let config = json!({"version":1,"documents":["guide.md"],"claims":{
        "guide.check":{"statement":"Check","review":"Read","maxAgeDays":1,
            "targets":[{"path":"guide.md","quote":"cumulus check"}]}
    }});
    let p = project(&config, "guide.md", "Run cumulus check here.\n");
    for (before, after) in [("check", "private"), ("here", "and cumulus check private")] {
        let err = p.probe("guide.md", before, after, None).unwrap_err();
        assert_eq!(
            format!("{err:#}"),
            "probe: edited document: guide.md: guide.check quote missing or ambiguous"
        );
    }
    let p = project(&config, "guide.md", "Run something else.\n");
    let err = p.probe("guide.md", "else", "private", None).unwrap_err();
    assert_eq!(
        format!("{err:#}"),
        "probe: baseline document: guide.md: guide.check quote missing or ambiguous"
    );
}

#[test]
fn invalid_edits_never_supply_a_partial_role_or_expose_replacement_text() {
    let config = json!({"version":1,"documents":["note"],"claims":{
        "a":{"statement":"Command","review":"Read","sources":[{"path":"note"}],
             "targets":[{"path":"note","quote":"Run"}]}
    }});
    let p = project(&config, "note", "Run aaa\n");
    for (before, after) in [
        ("", "secret"),
        ("aa", "secret"),
        ("absent", "secret"),
        ("\r\n", "\n"),
        ("Run", "secret"),
        ("aaa", "Run secret"),
        ("aaa", "\n# watch[secret]\nextra"),
    ] {
        let err = p.probe("note", before, after, None).unwrap_err();
        assert!(!format!("{err:#}").contains("secret"));
    }
    let config = json!({"version":1,"documents":[],"claims":{
        "a":{"statement":"Mode","review":"Read","sources":[{"path":"config","pointer":"/secret"}]}
    }});
    let p = project(&config, "config", r#"{"secret":true}"#);
    let err = p
        .probe("config", "true", r#"true,"secret":0"#, None)
        .unwrap_err();
    assert!(!format!("{err:#}").contains("secret"));
}

#[test]
fn reject_broken_baselines_and_oversized_edits() {
    let config = json!({"version":1,"documents":[],"claims":{
        "a":{"statement":"Mode","review":"Read","sources":[{"path":"config","line":"enabled"}]}
    }});
    let bad = project(&config, "config", "disabled");
    assert!(bad.probe("config", "disabled", "enabled", None).is_err());
    let p = project(&config, "config", "enabled\nx");
    let large = "x".repeat(8 * 1024 * 1024);
    assert!(
        p.probe("config", "x", &large, None)
            .unwrap_err()
            .to_string()
            .contains("edited file over 8 MiB")
    );
    assert!(
        p.probe("config", "x", &(large + "y"), None)
            .unwrap_err()
            .to_string()
            .contains("each probe string")
    );
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(192))]
    #[test]
    fn probe_matches_changed_fingerprints_after_a_script_edit(
        label in "[a-zA-Z0-9]{1,12}", change in 0..4_u8, more in 0..6_usize,
    ) {
        let mut config = json!({"version":1,"documents":["episode.json"],"claims":{
            "identity":{"statement":"Scene","review":"Play","sources":[{"path":"episode.json","pointer":"/id","equals":"scene"}]},
            "speech":{"statement":"Read","review":"Play","maxAgeDays":1,"targets":[{"path":"episode.json","pointer":"/speak","quote":"Linux"}]},
            "video":{"statement":"Both","review":"Play","dependsOn":["identity","speech"]}
        }});
        let mut parent = "video".to_owned();
        for i in 0..more {
            let next = format!("frame{i}");
            config["claims"][&next] = json!({"statement":"Frame","review":"Play","dependsOn":[parent]});
            parent = next;
        }
        let script = r#"{"id":"scene","speak":"Linux only","color":"amber"}"#;
        let before = ["scene", "only", "amber", "\"id\""][change as usize];
        let after = format!("new-{label}");
        let after = if change == 3 { format!("\"{after}\"") } else { after };
        let baseline = project(&config, "episode.json", script);
        let probe = baseline.probe("episode.json", before, &after, None).unwrap();
        let edited = project(&config, "episode.json", &script.replace(before, &after)).scan().unwrap();
        let original = baseline.scan().unwrap();
        let mut changes: Vec<_> = edited.rows()
            .filter(|r| r.fingerprint != original.row(&r.id).unwrap().fingerprint)
            .map(|r| r.id.clone()).collect();
        changes.sort();
        prop_assert_eq!(probe.affected, changes);
        prop_assert_eq!(probe.source.unwrap().is_empty(), !matches!(change, 0 | 3));
        prop_assert_eq!(probe.document.unwrap().is_empty(), change != 1);
        prop_assert_eq!(probe.broken, if matches!(change, 0 | 3) { vec!["identity"] } else { vec![] });
    }
}
