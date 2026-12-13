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

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(192))]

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
