use cumulus::{Comparison, Project};
use serde_json::{Value, json};
use std::{fs, path::Path, process::Command};

fn run(path: &Path, args: &[&str], status: i32) -> String {
    let output = Command::new(env!("CARGO_BIN_EXE_cumulus"))
        .current_dir(path)
        .args(args)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(status), "{output:?}");
    String::from_utf8(output.stdout).unwrap()
}

fn git(root: &Path, args: &[&str]) {
    assert!(
        Command::new("git")
            .current_dir(root)
            .args([
                "-c",
                "user.name=Checks",
                "-c",
                "user.email=checks@example.invalid",
                "-c",
                "commit.gpgSign=false"
            ])
            .args(args)
            .status()
            .unwrap()
            .success()
    );
}

#[test]
fn repeated_paths_retain_selector_identity_without_publishing_values() {
    let repo = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    let local = repo.path();
    let remote = other.path();
    let reg = json!({"version":1,"documents":["guide.md"],"claims":{
        "config":{"statement":"Profile","review":"Inspect","sources":[
            {"path":"config","pointer":"/os"},
            {"path":"config","repository":"tool","pointer":"/os"},
            {"path":"config","repository":"tool","pointer":"/build"},
            {"path":"config","repository":"tool","pointer":"/kept"},
            {"path":"config","repository":"tool","pointer":"/gone"},
            {"path":"config","repository":"tool","pointer":"/gone"},
            {"path":"config","repository":"tool","pointer":"/bad","equals":1}
        ]},
        "leaf":{"statement":"Downloads","review":"Read","dependsOn":["config"]}
    }});
    fs::write(local.join("cumulus.json"), reg.to_string()).unwrap();
    fs::write(local.join("guide.md"), "<!-- claim[leaf] -->\nCaption only").unwrap();
    let old = r#"{"os":"Linux","build":1,"kept":1,"gone":true,"bad":9}"#;
    let new = r#"{"os":"Sensitive value","build":2,"kept":1,"bad":9}"#;
    fs::write(local.join("config"), old).unwrap();
    fs::write(remote.join("config"), old).unwrap();
    git(remote, &["init", "-q"]);
    git(remote, &["add", "config"]);
    git(remote, &["commit", "-qm", "Baseline"]);
    fs::write(remote.join("config"), new).unwrap();
    let bind = format!("tool={}", remote.display());
    let base = [
        "affected",
        "--since",
        "HEAD",
        "--in",
        "tool",
        "--repo",
        &bind,
        "--changes-only",
    ];
    let report = |flags: &[&str]| run(local, &[&base[..], flags].concat(), 0);
    let summary = report(&["--summary"]);
    assert_eq!(summary.matches("config changed").count(), 1, "{summary}");
    assert!(summary.contains("config changed ×2"), "{summary}");
    let full = report(&[]);
    assert_eq!(full.matches("config changed").count(), 2);
    let normal: Value = serde_json::from_str(&report(&["--json", "--summary"])).unwrap();
    let expanded: Value = serde_json::from_str(&report(&["--selectors", "--json"])).unwrap();
    let mut prior = expanded.clone();
    for row in prior.as_array_mut().unwrap() {
        row.as_object_mut().unwrap().remove("sourceFindings");
    }
    assert_eq!(prior, normal);
    assert_eq!(
        expanded[0]["sourceFindings"],
        json!([
            {"index":1,"repository":"tool","path":"config","kind":"pointer","changed":true},
            {"index":2,"repository":"tool","path":"config","kind":"pointer","changed":true},
            {"index":4,"repository":"tool","path":"config","kind":"pointer","changed":true,"problem":"pointer missing"},
            {"index":5,"repository":"tool","path":"config","kind":"pointer","changed":true,"problem":"pointer missing"},
            {"index":6,"repository":"tool","path":"config","kind":"pointer","changed":false,"problem":"unexpected JSON value"}
        ])
    );
    assert_eq!(expanded[1]["sourceFindings"], json!([]));
    assert_eq!(expanded[1]["occurrenceCount"], 1);
    let verbose = report(&["--summary", "--selectors"]);
    assert!(verbose.contains("sources[1]") && verbose.contains("tool:config"));
    for text in [verbose, expanded.to_string()] {
        for secret in [
            "Caption only",
            "Sensitive value",
            &remote.display().to_string(),
        ] {
            assert!(!text.contains(secret), "{text}");
        }
    }
    let mut project = Project::open(local).unwrap();
    project.bind("tool", remote).unwrap();
    let analysis = project
        .analyze(
            time::macros::date!(2026 - 12 - 13),
            Comparison::Affected {
                since: "HEAD",
                repository: Some("tool"),
            },
        )
        .unwrap();
    let row = analysis.row("config").unwrap();
    assert_eq!(
        serde_json::to_value(&row.source_findings).unwrap(),
        expanded[0]["sourceFindings"]
    );
    assert_eq!(row.fingerprint, normal[0]["fingerprint"]);
    let groups = cumulus::group_sources(&analysis.changes().collect::<Vec<_>>()).unwrap();
    assert_eq!(groups.len(), 4);
    assert_eq!(groups[2].uses["config"], [4, 5]);
    assert!(groups.iter().all(|s| s.repository == Some("tool")));
    assert!(!groups[3].changed);
    assert_eq!(groups[3].problem, Some("unexpected JSON value"));
}

#[test]
fn broken_current_selections_include_each_kind_and_stay_pending() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let reg = json!({"version":1,"documents":["readme"],"claims":{
        "install":{"statement":"Setup","review":"Read","sources":[
            {"path":"missing"},
            {"path":"cfg","line":"needle"},
            {"path":"cfg","contains":"sensitive snippet"},
            {"path":"cfg","range":{"start":"BEGIN","end":"END"}},
            {"path":"cfg","contains":"valid"}
        ]}
    }});
    fs::write(root.join("cumulus.json"), reg.to_string()).unwrap();
    fs::write(root.join("readme"), "// watch[install]\nGet it").unwrap();
    fs::write(root.join("cfg"), "valid").unwrap();
    for (cmd, code) in [("check", 1), ("scan", 0)] {
        let body = run(root, &[cmd, "--selectors", "--json"], code);
        assert!(!body.contains("sensitive snippet"));
        let rows: Value = serde_json::from_str(&body).unwrap();
        let hits = rows[0]["sourceFindings"].as_array().unwrap();
        assert_eq!(hits.len(), 4);
        for (i, kind) in ["file", "line", "contains", "range"].iter().enumerate() {
            assert_eq!(hits[i]["index"], i);
            assert_eq!(hits[i]["kind"], *kind);
            assert_eq!(hits[i]["changed"], false);
            assert!(hits[i]["problem"].is_string());
            assert!(hits[i].get("repository").is_none());
        }
    }
}

#[test]
fn shared_fact_keeps_every_owner_and_separate_verdict() {
    let repo = tempfile::tempdir().unwrap();
    let dir = repo.path();
    let source = json!({"path":"settings","pointer":"/os","equals":"Linux"});
    let other = json!({"path":"settings","pointer":"/guest"});
    let reg = json!({"version":1,"documents":["guide"],"claims":{
        "install": {"statement":"Setup","review":"Check", "sources":[source,source]},
        "forum": {"statement":"Answer","review":"Try", "sources":[other,
            {"equals":"Linux","pointer":"/os","path":"settings"}]},
        "reader":{"statement":"Open","review":"Read","dependsOn":["forum","install"]},
        "due":{"statement":"Fees","review":"Check","maxAgeDays":30}
    }});
    fs::write(dir.join("cumulus.json"), reg.to_string()).unwrap();
    fs::write(
        dir.join("guide"),
        "# claim[reader]\nA private sentence\n\n# watch[due]\nFees",
    )
    .unwrap();
    fs::write(dir.join("settings"), r#"{"os":"Linux","guest":true}"#).unwrap();
    git(dir, &["init", "-q"]);
    git(dir, &["add", "settings"]);
    git(dir, &["commit", "-qm", "Base"]);
    fs::write(
        dir.join("settings"),
        r#"{"os":"Sensitive value","guest":false}"#,
    )
    .unwrap();
    let delta = ["affected", "--since", "HEAD", "--changes-only"];
    let read = |args: &[&str], code| -> Value {
        serde_json::from_str(&run(dir, &[args, &["--json"]].concat(), code)).unwrap()
    };
    let grouped = read(&[&delta[..], &["--by-source"]].concat(), 0);
    let summary = read(&[&delta[..], &["--summary"]].concat(), 0);
    assert_eq!(grouped["claims"], summary);
    assert_eq!(
        grouped["sources"],
        json!([
            {"path":"settings","kind":"pointer","changed":true,"problem":"unexpected JSON value",
                "uses":{"install":[0,1],"forum":[1]}},
            {"path":"settings","kind":"pointer","changed":true,"uses":{"forum":[0]}}
        ])
    );
    assert_eq!(summary[2]["id"], "reader");
    assert_eq!(summary.as_array().unwrap().len(), 3);
    let body = run(dir, &[&delta[..], &["--by-source"]].concat(), 0);
    assert_eq!(body.matches("unexpected JSON value").count(), 1, "{body}");
    assert!(
        body.contains("install[0,1]") && body.contains("forum[1]"),
        "{body}"
    );
    assert!(
        body.contains("review  reader") && !body.contains("due"),
        "{body}"
    );
    for output in [body, grouped.to_string()] {
        for private in ["A private sentence", "Sensitive value", "Linux", "/guest"] {
            assert!(!output.contains(private), "{output}");
        }
    }
    let check = ["check", "--since", "HEAD", "--require-reviews"];
    let failed = read(&[&check[..], &["--by-source"]].concat(), 1);
    assert_eq!(
        failed["claims"],
        read(&[&check[..], &["--summary"]].concat(), 1)
    );
    assert!(
        failed["claims"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["id"] == "due")
    );
    assert_eq!(run(dir, &["scan", "--by-source", "--selectors"], 2), "");

    // Watch the platform without a fixed expectation so it can be reviewed.
    // Approving one owner must leave the other in the gate report.
    let mut watch = reg;
    for id in ["install", "forum"] {
        for item in watch["claims"][id]["sources"].as_array_mut().unwrap() {
            item.as_object_mut().unwrap().remove("equals");
        }
    }
    fs::write(dir.join("cumulus.json"), watch.to_string()).unwrap();
    let record = run(
        dir,
        &[
            "record",
            "install",
            "supported",
            "--evidence",
            "Checked the install guide",
        ],
        0,
    );
    fs::write(dir.join("cumulus.reviews.json"), record).unwrap();
    let pending = read(&[&check[..], &["--by-source"]].concat(), 1);
    assert!(
        pending["claims"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["id"] != "install")
    );
    assert_eq!(pending["sources"][0]["uses"], json!({"forum":[0]}));
    assert_eq!(pending["sources"][1]["uses"], json!({"forum":[1]}));
    let history = read(&[&delta[..], &["--by-source"]].concat(), 0);
    assert_eq!(
        history["sources"][0]["uses"],
        json!({"install":[0,1],"forum":[1]})
    );
    fs::write(dir.join("settings"), "{").unwrap();
    assert_eq!(run(dir, &["check", "--by-source", "--json"], 2), "");
}

#[test]
fn one_missing_file_keeps_distinct_selectors_and_other_failures() {
    let repo = tempfile::tempdir().unwrap();
    let root = repo.path();
    let reg = json!({"version":1,"documents":[],"claims":{
        "meters":{"statement":"Rates","review":"Read","sources":[
            {"path":"rates","line":"Fast"},
            {"path":"rates","line":"Slow"},
            {"path":"rates","line":"Fast"},
            {"path":"rates","contains":"Fast"},
            {"path":"settings","pointer":"/units"}
        ]}
    }});
    fs::write(root.join("cumulus.json"), reg.to_string()).unwrap();
    fs::write(root.join("settings"), r#"{"units":"m"}"#).unwrap();
    git(root, &["init", "-q"]);
    git(root, &["add", "settings"]);
    git(root, &["commit", "-qm", "Base"]);
    fs::write(root.join("settings"), r#"{"units":"ft"}"#).unwrap();
    let args = [
        "check",
        "--since",
        "HEAD",
        "--require-reviews",
        "--by-source",
    ];
    let text = run(root, &args, 1);
    assert_eq!(text.matches("rates  line  missing").count(), 1, "{text}");
    assert!(
        text.contains("meters[0,1,2]") && text.contains("contains  missing  meters[3]"),
        "{text}"
    );
    assert!(text.contains("changed  meters[4]"), "{text}");
    assert!(
        text.contains("failed  meters  no occurrences  first review due"),
        "{text}"
    );
    let grouped: Value =
        serde_json::from_str(&run(root, &[&args[..], &["--json"]].concat(), 1)).unwrap();
    assert_eq!(grouped["sources"].as_array().unwrap().len(), 4);
    assert_eq!(grouped["sources"][0]["uses"], json!({"meters":[0,2]}));
    assert_eq!(grouped["sources"][1]["uses"], json!({"meters":[1]}));
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(192))]

    #[test]
    fn grouping_preserves_every_index_and_never_combines_different_rules(
        choices in proptest::collection::vec(proptest::collection::vec(0usize..7,1..10),1..7),
    ) {
        use std::collections::BTreeMap;
        // All selectors fail on the same value, often with the same reason.
        let rules = [
            json!({"path":"data","pointer":"/a","equals":1}),
            json!({"path":"data","pointer":"/a","equals":2}),
            json!({"path":"data","pointer":"/b","equals":1}),
            json!({"path":"data","pointer":"/a","equals":1,"url":"https://example.org"}),
            json!({"path":"data","pointer":"/a","each":"/name"}),
            json!({"path":"data","pointer":"/a","each":"/id"}),
            json!({"path":"other","pointer":"/a","equals":1}),
        ];
        let mut config = json!({"version":1,"documents":[],"claims":{}});
        let mut expected = indexmap::IndexMap::new();
        for (i, picks) in choices.iter().enumerate() {
            let id = format!("c{i}");
            let sources = picks.iter().enumerate().map(|(index,&pick)| {
                expected.entry(pick).or_insert_with(BTreeMap::new)
                    .entry(id.clone()).or_insert_with(Vec::new).push(index);
                &rules[pick]
            }).collect::<Vec<_>>();
            config["claims"][&id] = json!({"statement":"Choose","review":"Inspect","sources":sources});
        }
        let data = r#"{"a":0,"b":0}"#;
        let project=Project::from_files(BTreeMap::from([
            ("cumulus.json".into(),config.to_string()),("data".into(),data.into()),("other".into(),data.into())
        ])).unwrap();
        let report=project.scan().unwrap();
        let rows=report.rows().collect::<Vec<_>>();
        let groups=cumulus::group_sources(&rows).unwrap();
        proptest::prop_assert_eq!(groups.len(),expected.len());
        for (group, (kind, uses)) in groups.iter().zip(expected) {
            proptest::prop_assert_eq!(group.path,rules[kind]["path"].as_str().unwrap());
            proptest::prop_assert_eq!(json!(group.uses),json!(uses));
        }
    }

    // Model missing, null, supported, and contradicted values separately.
    // Multiple selectors can share one key or one projection cache entry.
    #[test]
    fn findings_agree_with_optional_values_at_each_index(
        before in proptest::array::uniform8(0u8..5),
        after in proptest::array::uniform8(0u8..5),
        watched in proptest::collection::vec((0usize..8, proptest::bool::ANY),1..=24)
    ) {
        let object=|slots:&[u8]| {
            let mut obj=json!({});
            for (key,slot) in slots.iter().enumerate(){
                if *slot!=0 {
                    obj[key.to_string()]=if *slot==1 {Value::Null} else {json!(slot)};
                }
            }
            obj.to_string()
        };
        let mut expected=vec![];
        let mut sources=vec![];
        for (index,&(key,guard)) in watched.iter().enumerate(){
            let mut source=json!({"path":"data","pointer":format!("/{key}")});
            if guard {source["equals"]=json!(3);}
            sources.push(source);
            let problem=match after[key] {
                0=>Some("pointer missing"),
                v if guard && v!=3=>Some("unexpected JSON value"),
                _=>None,
            };
            let changed=before[key]!=after[key];
            if changed || problem.is_some() { expected.push((index,changed,problem)); }
        }
        let config=json!({"version":1,"documents":["guide"],"claims":{"setup":{
            "statement":"Setup","review":"Read","sources":sources
        }}});
        let project=Project::from_files(std::collections::BTreeMap::from([
            ("cumulus.json".into(), config.to_string()), ("data".into(),object(&after)), ("guide".into(),"# watch[setup]\nSetup".into())
        ])).unwrap();
        let analysis=project.affected_by_files(time::macros::date!(2026-12-13),
            std::collections::BTreeMap::from([("data".into(),object(&before))])).unwrap();
        let row=analysis.row("setup").unwrap();
        let actual=row.source_findings.iter().map(|f|(f.index,f.changed,f.problem)).collect::<Vec<_>>();
        proptest::prop_assert_eq!(analysis.changes().count(),usize::from(expected.iter().any(|e|e.1)));
        proptest::prop_assert_eq!(actual,expected);
    }
}
