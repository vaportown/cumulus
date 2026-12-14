//! Repeated values in release receipts and in the two tracks of a script.
use cumulus::Project;
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    path::Path,
    process::{Command, Stdio},
};

fn project() -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    let claim = |field: &str| {
        json!({
            "statement":field, "review":"Replay the cue", "sources":[
                {"path":"cue.json","pointer":format!("/0/{field}"),"equals":"Install here"}
            ],
            "targets":[{"path":"cue.json","pointer":format!("/0/{field}"),"quote":"Install"}]
        })
    };
    let registry = json!({
        "version":1, "documents":["cue.json"], "claims":{
            "voice":claim("voice"), "title":claim("title"),
            "clip":{"statement":"The clip","review":"Play both","dependsOn":["title","voice"]},
            "shape":{"statement":"Keep formatting","review":"Read the line","sources":[
                {"path":"cue.json","line":r#""title" : "Install here","#}
            ]}
        }
    });
    fs::write(root.path().join("cumulus.json"), registry.to_string()).unwrap();
    fs::write(
        root.path().join("cue.json"),
        "[{\n  \"title\" : \"Install here\",\n  \"voice\":\"Install here\", \"other\": null\n}]\n",
    )
    .unwrap();
    root
}

fn probe(dir: &Path, args: &[&str], input: &str, code: i32) -> Value {
    let mut child = Command::new(env!("CARGO_BIN_EXE_cumulus"))
        .current_dir(dir)
        .args(["probe", "cue.json", "--json"])
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(code), "{out:?}");
    assert!(!String::from_utf8_lossy(&out.stderr).contains("sensitive"));
    if code == 2 {
        assert!(out.stdout.is_empty());
        return Value::Null;
    }
    assert!(out.stderr.is_empty());
    serde_json::from_slice(&out.stdout).unwrap()
}

#[test]
fn one_pointer_selects_a_repeated_caption_without_changing_other_bytes() {
    let dir = project();
    let root = dir.path();
    let input = fs::read(root.join("cue.json")).unwrap();
    let result = probe(
        root,
        &["--pointer", "/0/voice", "--value", r#""Install there""#],
        "",
        0,
    );
    assert_eq!(result["source"], json!(["clip", "voice"]));
    assert_eq!(result["document"], json!(["clip", "voice"]));
    assert_eq!(result["broken"], json!(["voice"]));
    assert_eq!(
        result,
        probe(
            root,
            &["--stdin"],
            r#"{"pointer":"/0/voice","value":"Install there"}"#,
            0
        )
    );
    let quiet = probe(
        root,
        &["--stdin"],
        r#"{"pointer":"/0/other","value":{"nested":[true,null]}}"#,
        1,
    );
    assert_eq!(quiet["affected"], json!([]));
    assert_eq!(fs::read(root.join("cue.json")).unwrap(), input);
}

#[test]
fn cases_share_the_probe_semantics_and_keep_their_independent_baseline() {
    let dir = project();
    let root = dir.path();
    let suite = json!({"version":1,"cases":{
        "read":{"path":"cue.json","pointer":"/0/title","value":null,
                "expect":["clip","title","shape"],"expectBroken":["title","shape"]},
        "edit":{"path":"cue.json","kind":"document","pointer":"/0/title",
                "value":"Install twice","expect":["clip","title"]},
        "other":{"path":"cue.json","pointer":"/0/other","value":false,"expect":[]},
        "literal":{"path":"cue.json","before":"null","after":"18","expect":[]}
    }});
    fs::write(root.join("cumulus.tests.json"), suite.to_string()).unwrap();
    let rows = Project::open(root).unwrap().test_cases().unwrap();
    assert_eq!(rows.len(), 4);
    assert!(rows.iter().all(|row| row.passed), "{rows:?}");
}

#[test]
fn a_dual_role_probe_uses_one_parse_per_snapshot_at_the_value_limit() {
    let dir = project();
    let path = dir.path().join("cue.json");
    let p = Project::open(dir.path()).unwrap();
    // Array, object, two strings, and 499,996 numbers.
    let cue = r#"[{
  "title" : "Install here",
  "voice":"Install here"}"#;
    fs::write(&path, format!("{cue}{}]", ",0".repeat(499_996))).unwrap();
    let row = p
        .probe_pointer("cue.json", "/0/voice", r#""Install later""#, None)
        .unwrap();
    assert_eq!(row.source.unwrap(), ["clip", "voice"]);
    assert_eq!(row.document.unwrap(), ["clip", "voice"]);
    // One new entry, or one extra element in the existing array.
    assert!(p.probe_pointer("cue.json", "/1", "[0]", None).is_err());
    fs::write(&path, format!("{cue}{}]", ",0".repeat(499_997))).unwrap();
    assert!(p.probe_pointer("cue.json", "/1", "1", None).is_err());
}

#[test]
fn validate_the_complete_edit_and_keep_private_values_out_of_errors() {
    let dir = project();
    let root = dir.path();
    let input = fs::read(root.join("cue.json")).unwrap();
    for invalid in [
        r#"{"pointer":"/0/voice"}"#,
        r#"{"value":"sensitive"}"#,
        r#"{"pointer":null,"value":null}"#,
        r#"{"pointer":"/0/voice","value":1,"after":"sensitive"}"#,
        r#"{"pointer":"/0/voice","value":"sensitive","other":1}"#,
        r#"{"pointer":"/0/title","pointer":"/0/voice","value":"sensitive"}"#,
        r#"{"pointer":"/0/voice","value":null,"value":"sensitive"}"#,
        r#"{"pointer":"/0/voice","value":{"sensitive":1,"\u0073ensitive":2}}"#,
        r#"{"pointer":"/0/voice","value":{"$serde_json::private::Number":"1"}}"#,
        r#"{"pointer":"/0/voice","value":"sensitive"}{}"#,
        r#"{"pointer":"/0/voice","value":"sensitive"}"#, // removes the required quote
        r#"{"pointer":"/0/other","value":null}"#,        // same value
        r#"{"pointer":"/0/other","value":1e400}"#,
        r#"["/0/voice","sensitive"]"#,
    ] {
        probe(root, &["--stdin"], invalid, 2);
    }
    for args in [
        vec!["--pointer", "/0/voice"],
        vec!["--value", "1"],
        vec!["--pointer", "/0/other", "--value", "sensitive"],
        vec!["--stdin", "--value", "1", "--pointer", "/0/voice"],
        vec![
            "--before",
            "1",
            "--after",
            "2",
            "--value",
            "1",
            "--pointer",
            "/0/voice",
        ],
    ] {
        probe(root, &args, "", 2);
    }
    for number in ["-1", "-1.5e-100", "-1E-3", "-0e+1"] {
        let flags = probe(root, &["--pointer", "/0/other", "--value", number], "", 1);
        let input = format!(r#"{{"pointer":"/0/other","value":{number}}}"#);
        assert_eq!(flags, probe(root, &["--stdin"], &input, 1));
    }
    for invalid in ["--json", "-1.5e-", "-1E999", "--sensitive"] {
        probe(root, &["--pointer", "/0/other", "--value", invalid], "", 2);
    }
    assert_eq!(fs::read(root.join("cue.json")).unwrap(), input);
}

#[test]
fn field_cases_fail_closed_on_partial_mixed_or_unusable_edits() {
    let dir = project();
    let root = dir.path();
    let p = Project::open(root).unwrap();
    for invalid in [
        json!({"pointer":"/0/title"}),
        json!({"value":null}),
        json!({"pointer":null,"value":null}),
        json!({"pointer":"/0/other","value":1,"after":null}),
        json!({"pointer":"/0/other","value":1,"before":"null","after":"1"}),
        json!({"pointer":"/0/other","value":1,"unknown":true}),
        json!({"pointer":"/0/other","value":null}),
        json!({"pointer":"/0/voice","value":"Install here"}),
        json!({"before":null,"after":"1"}),
        json!({"before":"null","after":"1","pointer":null}),
        json!({"before":"null","after":"1","value":null}),
    ] {
        let mut case = json!({"path":"cue.json","expect":[]});
        case.as_object_mut()
            .unwrap()
            .extend(invalid.as_object().unwrap().clone());
        let suite = json!({"version":1,"cases":{"bad":case}});
        fs::write(root.join("cumulus.tests.json"), suite.to_string()).unwrap();
        assert!(p.test_cases().is_err(), "{suite}");
    }
}

#[test]
fn pointers_must_resolve_and_change_the_canonical_value() {
    let dir = project();
    let p = Project::open(dir.path()).unwrap();
    for pointer in [
        "/+0/voice",
        "/00/voice",
        "/-/voice",
        "/1",
        "/0/~2",
        "/0/~",
        "/0/title/0",
        "0/voice",
        "#/0/voice",
        "/0/missing",
        "/9999999999999999999999999999999",
    ] {
        assert!(
            p.probe_pointer("cue.json", pointer, "true", None).is_err(),
            "{pointer}"
        );
    }
    let same = r#"[{"other":null,"voice":"Install h\u0065re","title":"Install here"}]"#;
    let err = p.probe_pointer("cue.json", "", same, None).unwrap_err();
    assert!(err.to_string().contains("no effect"), "{err:#}");
    let next = same.replacen("Install h", "Install th", 1);
    let report = p.probe_pointer("cue.json", "", &next, None).unwrap();
    assert_eq!(report.source.unwrap(), ["clip", "shape", "voice"]);
    assert_eq!(report.document.unwrap(), ["clip", "voice"]);
    // Two extra levels (/0/other) make 62 layers the available depth.
    let nested = |n| format!("{}false{}", "[".repeat(n), "]".repeat(n));
    assert!(
        p.probe_pointer("cue.json", "/0/other", &nested(62), None)
            .is_ok()
    );
    assert!(
        p.probe_pointer("cue.json", "/0/other", &nested(63), None)
            .is_err()
    );
    assert!(
        p.probe_pointer("cue.json", "/0/other", &"9".repeat(4300), None)
            .is_ok()
    );
    assert!(
        p.probe_pointer("cue.json", "/0/other", &"9".repeat(4301), None)
            .is_err()
    );
    for invalid in [r#"[{"sensitive":1,"sensitive":2}]"#, r#"[{"sensitive":}]"#] {
        fs::write(dir.path().join("cue.json"), invalid).unwrap();
        let err = p.probe_pointer("cue.json", "/0", "1", None).unwrap_err();
        assert!(!format!("{err:#}").contains("sensitive"));
    }
}

#[test]
fn a_review_in_a_bound_repository_reopens_only_its_consumer() {
    let dir = tempfile::tempdir().unwrap();
    let upstream = tempfile::tempdir().unwrap();
    let path = "cumulus.reviews.json";
    let receipt =
        json!({"fingerprint": "a".repeat(64),"assessment":"supported","date":"2026-01-02"});
    let receipts = json!({"audio.buses":receipt,"score.duration":receipt}).to_string();
    fs::write(upstream.path().join(path), &receipts).unwrap();
    let consumer = |id: &str| {
        json!({"statement":id,"review":"Check the producer and play the example","sources":[
            {"repository":"music","path":path,"pointer":format!("/{id}/fingerprint")},
            {"repository":"music","path":path,"pointer":format!("/{id}/assessment"),"equals":"supported"}
        ]})
    };
    let config = json!({"version":1,"documents":[],"claims":{
        "buses":consumer("audio.buses"),"timing":consumer("score.duration")
    }});
    let suite = json!({"version":1,"cases":{
        "update":{"repository":"music","path":path,"pointer":"/audio.buses/fingerprint","value":"b".repeat(64),"expect":["buses"],"expectBroken":[]},
        "retract":{"repository":"music","path":path,"pointer":"/audio.buses/assessment","value":"inconclusive","expect":["buses"],"expectBroken":["buses"]},
        "date":{"repository":"music","path":path,"pointer":"/audio.buses/date","value":"2026-02-03","expect":[]}
    }});
    fs::write(dir.path().join("cumulus.json"), config.to_string()).unwrap();
    fs::write(dir.path().join("cumulus.tests.json"), suite.to_string()).unwrap();
    // A malformed local review file must never shadow the upstream source.
    fs::write(dir.path().join(path), "invalid").unwrap();
    let mut p = Project::open(dir.path()).unwrap();
    assert!(p.test_cases().is_err());
    p.bind("music", upstream.path()).unwrap();
    assert!(p.test_cases().unwrap().iter().all(|row| row.passed));
    let report = p
        .probe_pointer(
            path,
            "/score.duration/assessment",
            r#""contradicted""#,
            Some("music"),
        )
        .unwrap();
    assert_eq!(report.source.unwrap(), ["timing"]);
    assert_eq!(report.broken, ["timing"]);
    assert!(report.document.is_none());
    assert_eq!(
        fs::read_to_string(upstream.path().join(path)).unwrap(),
        receipts
    );
}
