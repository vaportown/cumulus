use serde_json::{Value, json};
use std::{collections::BTreeMap, ffi::OsString, fs, path::Path, process::Command};

const SUITE: &str = "cumulus.tests.json";
const SOURCE: &str = "BEGIN\r\ncafé\rEND\r\noutside\n";

fn project() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let registry = json!({
        "version": 1, "documents": ["missing.md"], "claims": {
            "guide": {"statement":"Setup","review":"Read","dependsOn":["panel","settings"]},
            "panel": {"statement":"App","review":"Read","dependsOn":["settings"]},
            "settings": {"statement":"Config","review":"Read","sources":[
                {"path":"config","range":{"start":"BEGIN","end":"END"}},
                {"path":"config","line":"café"}
            ]},
            "host": {"statement":"Remote","review":"Read","sources":[
                {"repository":"server","path":"config","contains":"café"}
            ]},
            "channel": {"statement":"Release","review":"Read","sources":[
                {"path":"release.json","pointer":"/tag","equals":null}
            ]}
        }
    });
    fs::write(root.join("cumulus.json"), registry.to_string()).unwrap();
    // Source cases should not inspect passages, reviews, or unrelated checkouts.
    fs::write(root.join("cumulus.reviews.json"), "untouched").unwrap();
    fs::write(root.join("config"), SOURCE).unwrap();
    fs::write(root.join("release.json"), r#"{"tag":null,"color":"blue"}"#).unwrap();
    dir
}

fn run(root: &Path, args: &[&str], code: i32) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_cumulus"))
        .current_dir(root)
        .arg("test")
        .args(args)
        .output()
        .unwrap();
    let err = String::from_utf8(out.stderr).unwrap();
    assert_eq!(out.status.code(), Some(code), "{err}");
    if code == 2 {
        assert!(out.stdout.is_empty(), "partial results on invalid input");
        assert!(!err.is_empty());
    }
    String::from_utf8(out.stdout).unwrap()
}

fn suite(root: &Path, cases: Value) {
    fs::write(
        root.join(SUITE),
        json!({"version":1, "cases":cases}).to_string(),
    )
    .unwrap();
}

fn edit(before: &str, after: &str, expect: &[&str]) -> Value {
    json!({"path":"config", "before":before, "after":after, "expect":expect})
}

fn snapshot(root: &Path) -> BTreeMap<OsString, Vec<u8>> {
    fs::read_dir(root)
        .unwrap()
        .map(|entry| {
            let file = entry.unwrap();
            (file.file_name(), fs::read(file.path()).unwrap())
        })
        .collect()
}

#[test]
fn edits_are_independent_sorted_and_read_only() {
    let dir = project();
    let root = dir.path();
    let remote = tempfile::tempdir().unwrap();
    fs::write(remote.path().join("config"), "serve café").unwrap();
    let binding = format!("server={}", remote.path().display());
    let affected = ["guide", "panel", "settings"];
    suite(
        root,
        json!({
            "remote": {"repository":"server","path":"config","before":"serve café","after":"serve tea","expect":["host"]},
            "local.control": edit("outside", "unrelated", &[]),
            "local.line": edit("café", "", &["settings","guide","panel"]),
            "local.boundary": edit("café\r\nEND", "café\rgone", &affected)
        }),
    );
    let before = (snapshot(root), snapshot(remote.path()));
    run(root, &["--json"], 2);
    let report = run(root, &["--repo", &binding, "--json"], 0);
    let rows: Vec<Value> = serde_json::from_str(&report).unwrap();
    assert_eq!(rows.len(), 4);
    for (row, (id, repo, expected)) in rows.iter().zip([
        ("local.boundary", None, affected.as_slice()),
        ("local.control", None, &[]),
        ("local.line", None, affected.as_slice()),
        ("remote", Some("server"), &["host"]),
    ]) {
        assert_eq!(row["id"], id);
        assert_eq!(row["path"], "config");
        assert_eq!(row["repository"], json!(repo));
        assert_eq!(row["expect"], json!(expected));
        assert_eq!(row["affected"], json!(expected));
        assert_eq!(row["passed"], true);
    }
    assert!(!report.contains("café"));
    assert!(!report.contains("serve tea"));
    assert!(!report.contains(&remote.path().display().to_string()));
    assert_eq!(before, (snapshot(root), snapshot(remote.path())));
}

#[test]
fn mismatches_report_both_missed_claims_and_unwanted_alerts() {
    let dir = project();
    let root = dir.path();
    suite(
        root,
        json!({
            "control":edit("outside", "other", &[]),
            "missed":edit("outside", "other", &["settings"]),
            "substitution":{"path":"release.json","before":"null","after":"42","expect":["settings"]},
            "unexpected":edit("BEGIN","start",&[])
        }),
    );
    let rows: Vec<Value> = serde_json::from_str(&run(root, &["--json"], 1)).unwrap();
    assert_eq!(rows.len(), 4);
    assert_eq!(rows[0]["passed"], true);
    assert_eq!(rows[1]["passed"], false);
    assert_eq!(rows[1]["expect"], json!(["settings"]));
    assert_eq!(rows[1]["affected"], json!([]));
    assert_eq!(rows[2]["passed"], false);
    assert_eq!(rows[2]["expect"], json!(["settings"]));
    assert_eq!(rows[2]["affected"], json!(["channel"]));
    assert_eq!(rows[3]["passed"], false);
    assert_eq!(rows[3]["expect"], json!([]));
    assert_eq!(rows[3]["affected"], json!(["guide", "panel", "settings"]));
    let text = run(root, &[], 1);
    for word in ["missed", "unexpected", "settings", "guide"] {
        assert!(text.contains(word), "{text}");
    }
}

#[test]
fn json_cases_distinguish_missing_null_and_invalid_values() {
    let dir = project();
    let root = dir.path();
    let case = |before: &str, after: &str, expect: &[&str]| {
        let mut item = edit(before, after, expect);
        item["path"] = json!("release.json");
        item
    };
    suite(
        root,
        json!({
            "remove": case("tag","renamed",&["channel"]),
            "change": case("null","42",&["channel"]),
            "control": case("blue","green",&[])
        }),
    );
    run(root, &["--json"], 0);
    for invalid in [case("tag", "color", &[]), case("null", "{", &["channel"])] {
        // A malformed case after a mismatch takes precedence over status 1.
        suite(
            root,
            json!({"first":edit("BEGIN","start",&[]), "last":invalid}),
        );
        run(root, &["--json"], 2);
    }
    fs::write(root.join("release.json"), r#"{"tag":42}"#).unwrap();
    suite(root, json!({"repair":case("42","null",&["channel"])}));
    run(root, &["--json"], 2);
}

#[test]
fn invalid_case_shapes_and_names_never_become_passing_controls() {
    let dir = project();
    let root = dir.path();
    run(root, &["--json"], 2);
    let good = edit("outside", "other", &[]);
    suite(root, json!({"trial":good}));
    run(root, &["--json"], 0);
    for cases in [
        json!({}),
        json!([]),
        json!({"bad..id":good}),
        json!({"wrong":["config","outside","other",[]]}),
        json!({"wrong":["server","config","outside","other",[]]}),
        json!({"missing":{"path":"config","before":"outside","after":"other"}}),
    ] {
        suite(root, cases);
        run(root, &["--repo", "server=.", "--json"], 2);
    }
    for (key, value) in [
        ("repository", json!(null)),
        ("repository", json!("")),
        ("unknown", json!(true)),
        ("expect", json!("settings")),
        ("expect", json!(["unknown"])),
        ("expect", json!(["settings", "settings"])),
        ("after", json!(null)),
        ("before", json!("")),
        ("before", json!("absent")),
        ("after", json!("outside")),
        ("path", json!("../config")),
        ("path", json!("unregistered")),
    ] {
        let mut case = good.clone();
        case[key] = value;
        suite(root, json!({"trial":case}));
        run(root, &["--json"], 2);
    }
    for raw in [
        format!(r#"[1,{{"a":{good}}}]"#),
        format!(r#"{{"version":2,"cases":{{"a":{good}}}}}"#),
        format!(r#"{{"version":1,"extra":0,"cases":{{"a":{good}}}}}"#),
        format!(r#"{{"version":1,"cases":{{"a":{good},"\u0061":{good}}}}}"#),
        format!(r#"{{"version":1,"cases":{{"a":{good}}}}}"#)
            .replace(r#""expect":"#, r#""expect":[],"expect":"#),
    ] {
        fs::write(root.join(SUITE), raw).unwrap();
        run(root, &["--json"], 2);
    }
}

#[test]
fn uniqueness_and_no_op_checks_apply_to_normalized_text() {
    let dir = project();
    let root = dir.path();
    for text in ["\n", "\r\n", "\r"] {
        suite(
            root,
            json!({"same":edit("BEGIN\n",&format!("BEGIN{text}"),&[])}),
        );
        run(root, &["--json"], 2);
    }
    fs::write(root.join("config"), format!("{SOURCE}🍂🍂🍂")).unwrap();
    suite(root, json!({"overlap":edit("🍂🍂","",&[])}));
    run(root, &["--json"], 2);
}

#[test]
fn require_registered_regular_files_and_bound_the_result_size() {
    let dir = project();
    let root = dir.path();
    fs::rename(root.join("config"), root.join("copy")).unwrap();
    suite(root, json!({"missing":edit("outside","other",&[])}));
    run(root, &["--json"], 2);
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("copy", root.join("config")).unwrap();
        run(root, &["--json"], 2);
        fs::remove_file(root.join("config")).unwrap();
    }
    let mut unregistered = edit("outside", "other", &[]);
    unregistered["path"] = json!("copy");
    suite(root, json!({"bad":unregistered}));
    run(root, &["--json"], 2);
    let mut body = SOURCE.replace("\r\n", "\n").replace('\r', "\n");
    body.push_str(&"a".repeat(8 * 1024 * 1024 - body.len()));
    fs::write(root.join("config"), body).unwrap();
    suite(root, json!({"exact":edit("outside","replace",&[])}));
    run(root, &["--json"], 0);
    suite(root, json!({"over":edit("outside","replaced",&[])}));
    run(root, &["--json"], 2);
}

#[test]
fn broken_expectations_detect_the_loss_of_an_identity_guard() {
    let dir = project();
    let root = dir.path();
    let registry = |guard: bool| {
        let mut sources = vec![json!({"path":"slots","pointer":""})];
        if guard {
            sources.push(json!({"path":"slots","pointer":"/0","equals":"reserved"}));
            // An ordinary change in a later selector must preserve the failure.
            sources.push(json!({"path":"slots","pointer":"/0"}));
        }
        fs::write(
            root.join("cumulus.json"),
            json!({
                "version":1, "documents":[], "claims":{
                    "slots":{"statement":"Order","review":"Read","sources":sources},
                    "guide":{"statement":"Colors","review":"Read","dependsOn":["slots"]}
                }
            })
            .to_string(),
        )
        .unwrap();
    };
    registry(true);
    fs::write(root.join("slots"), r#"["reserved","other"]"#).unwrap();
    let mut cases = json!({
        "move":{"path":"slots","before":r#""reserved","other""#,"after":r#""other","reserved""#,
            "expect":["slots","guide"],"expectBroken":["slots"]},
        "append":{"path":"slots","before":"]","after":r#","new"]"#,
            "expect":["slots","guide"],"expectBroken":[]},
        "indent":{"path":"slots","before":"[","after":"[ ","expect":[],"expectBroken":[]}
    });
    suite(root, cases.clone());
    let rows: Value = serde_json::from_str(&run(root, &["--json"], 0)).unwrap();
    assert_eq!(rows[0]["broken"], json!([]));
    assert_eq!(rows[1]["broken"], json!([]));
    assert_eq!(rows[2]["broken"], json!(["slots"]));
    assert_eq!(rows[2]["expectBroken"], json!(["slots"]));
    assert_eq!(rows[2]["affected"], json!(["guide", "slots"]));
    registry(false);
    let weakened: Value = serde_json::from_str(&run(root, &["--json"], 1)).unwrap();
    assert_eq!(weakened[2]["affected"], rows[2]["affected"]);
    assert_eq!(weakened[2]["broken"], json!([]));
    assert_eq!(weakened[2]["passed"], false);
    assert!(run(root, &[], 1).contains("expected failure for slots"));
    registry(true);
    cases["move"]["expectBroken"] = json!([]);
    suite(root, cases.clone());
    assert!(run(root, &[], 1).contains("unexpected failure for slots"));
    cases["move"]
        .as_object_mut()
        .unwrap()
        .remove("expectBroken");
    suite(root, cases);
    let original: Value = serde_json::from_str(&run(root, &["--json"], 0)).unwrap();
    assert!(original[2].get("expectBroken").is_none() && original[2].get("broken").is_none());
}

#[test]
fn broken_lists_are_distinct_subsets_on_source_cases_only() {
    let dir = project();
    let root = dir.path();
    let mut case = edit("café", "tea", &["settings", "guide", "panel"]);
    for invalid in [
        json!(null),
        json!(false),
        json!("settings"),
        json!({}),
        json!([42]),
        json!(["settings", "settings"]),
        json!(["host"]),
        json!(["unknown"]),
    ] {
        case["expectBroken"] = invalid;
        suite(root, json!({"a":edit("outside","other",&[]),"z":case}));
        run(root, &["--json"], 2);
    }
    case["expectBroken"] = json!(["settings"]);
    suite(root, json!({"drop":case}));
    run(root, &[], 0);
    fs::write(root.join("missing.md"), "café").unwrap();
    case = json!({"kind":"document","path":"missing.md","before":"café","after":"tea","expect":[],"expectBroken":[]});
    suite(root, json!({"document":case}));
    run(root, &["--json"], 2);
}

#[test]
fn independent_lines_and_ranges_share_a_pass_per_revision() {
    // 64 different checks over the baseline and its 64 edits used to
    // charge more than 2 GiB, even for the first few lines of a 512 KiB file.
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let (mut claims, mut cases) = (json!({}), json!({}));
    let mut text = String::new();
    for n in 0..32 {
        let (start, value, end) = (
            format!("start {n}."),
            format!("value {n}."),
            format!("end {n}."),
        );
        let (line, range) = (format!("line{n}"), format!("range{n}"));
        text.push_str(&format!("  {start}\r\n{value}\n{end}\t\n"));
        claims[&line] = json!({
            "statement":"Line", "review":"Read",
            "sources":[{"path":"config","line":start}]
        });
        claims[&range] = json!({
            "statement":"Block", "review":"Read",
            "sources":[{"path":"config","range":{"start":start,"end":end}}]
        });
        // The exact line remains present when duplicated. Both copies
        // disqualify the range, even when one is outside its original span.
        cases[&line] = json!({
            "path":"config","before":end,"after":format!("{end}\n{start}"),
            "expect":[range],"expectBroken":[range]
        });
        cases[&range] = json!({
            "path":"config","before":value,"after":"new value",
            "expect":[range],"expectBroken":[]
        });
    }
    text.push_str(&"p".repeat(512 * 1024));
    fs::write(root.join("config"), text).unwrap();
    fs::write(
        root.join("cumulus.json"),
        json!({"version":1,"documents":["guide.md"],"claims":claims}).to_string(),
    )
    .unwrap();
    suite(root, cases);
    let rows: Vec<Value> = serde_json::from_str(&run(root, &["--json"], 0)).unwrap();
    assert_eq!(rows.len(), 64);
    assert!(rows.iter().all(|r| r["passed"] == true));
}
