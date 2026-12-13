use cumulus::{Project, Status};
use proptest::prelude::*;
use serde_json::{Value, json};
use std::{collections::BTreeMap, fs, process::Command};

#[test]
fn cli_detects_an_appended_slot_and_ignores_reformatting() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let registry = json!({
        "version":1, "documents":["guide.md"], "claims":{
            "slots":{"statement":"Two slots","review":"Count the slots","sources":[
                {"path":"slots.json","pointer":""}
            ]},
            "first":{"statement":"First slot","review":"Inspect its ID","sources":[
                {"path":"slots.json","pointer":"/0/id","equals":1}
            ]},
            "bytes":{"statement":"Snapshot","review":"Compare the file","sources":[
                {"path":"slots.json"}
            ]}
        }
    });
    let slots = r#"[{"id":1,"color":"violet"},{"id":2}]"#;
    let edit = |before: &str, after: &str, expect: &[&str]| {
        json!({
            "path":"slots.json", "before":before, "after":after, "expect":expect
        })
    };
    let suite = json!({"version":1,"cases":{
        "append":edit("]", r#",{"id":3}]"#, &["slots","bytes"]),
        "spacing":edit("[", "[\n  ", &["bytes"]),
        "keys":edit(r#""id":1,"color":"violet""#, r#""color":"violet","id":1"#, &["bytes"]),
        "order":edit(slots, r#"[{"id":2},{"id":1,"color":"violet"}]"#, &["first","slots","bytes"])
    }});
    fs::write(root.join("cumulus.json"), registry.to_string()).unwrap();
    fs::write(root.join("cumulus.tests.json"), suite.to_string()).unwrap();
    fs::write(root.join("slots.json"), slots).unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_cumulus"))
        .current_dir(root)
        .args(["test", "--json"])
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let rows: Vec<Value> = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(rows.len(), 4);
    for row in rows {
        assert_eq!(row["affected"], row["expect"]);
    }
}

fn project(input: &str, expected: Value, cue: &str, pointer: Value) -> Project {
    let config = json!({"version":1,"documents":["cue.json"],"claims":{
        "title":{"statement":"Slot title","review":"Read the selected string",
            "sources":[{"path":"input.json","pointer":"","equals":expected}],
            "targets":[{"path":"cue.json","pointer":pointer,"quote":"Slot"}]}
    }});
    Project::from_files(BTreeMap::from([
        ("cumulus.json".into(), config.to_string()),
        ("input.json".into(), input.into()),
        ("cue.json".into(), cue.into()),
    ]))
    .unwrap()
}

#[test]
fn empty_pointer_selects_the_root_and_slash_selects_an_empty_member() {
    let cue = r#"{"":"Slot one"}"#;
    let status = |input, expected| {
        project(input, expected, cue, json!("/"))
            .scan()
            .unwrap()
            .row("title")
            .unwrap()
            .status
    };
    assert_eq!(status(cue, json!({"":"Slot one"})), Status::Ok);
    assert_eq!(status(cue, json!("Slot one")), Status::Failed);
    assert_eq!(status("null", Value::Null), Status::Ok);
    assert_eq!(status("false", Value::Null), Status::Failed);
    for input in ["", "null null", r#"{"a":1,"\u0061":1}"#] {
        assert!(project(input, Value::Null, cue, json!("/")).scan().is_err());
    }
    for (value, pointer) in [
        (cue, json!("")),
        ("null", json!("")),
        (r#""Slot one""#, json!("/")),
        (r#""Slot one""#, Value::Null),
        (r#""Slot Slot""#, json!("")),
    ] {
        assert!(project("null", Value::Null, value, pointer).scan().is_err());
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(192))]

    #[test]
    fn root_arrays_compare_decoded_members_and_length(
        entries in prop::collection::vec((any::<u64>(), ".{0,12}"), 0..12),
    ) {
        let expected = entries.iter().map(|(id, name)| json!({"id":id,"name":name}))
            .collect::<Vec<_>>();
        let mut actual = entries.iter().map(|(id, name)| json!({"name":name,"id":id}))
            .collect::<Vec<_>>();
        let scan = |items: &[Value]| {
            let input = serde_json::to_string_pretty(items).unwrap();
            project(&input, json!(expected), r#""Slot""#, json!("")).scan().unwrap()
        };
        let same = scan(&actual);
        prop_assert_eq!(same.row("title").unwrap().status, Status::Ok);
        actual.push(json!({"id":0,"name":""}));
        let appended = scan(&actual);
        prop_assert_eq!(appended.row("title").unwrap().status, Status::Failed);
        prop_assert_ne!(&same.row("title").unwrap().fingerprint,
                        &appended.row("title").unwrap().fingerprint);
    }

    #[test]
    fn root_strings_keep_the_decoded_passage_and_opening_line(
        tail in ".{0,48}", lines in 1usize..16,
    ) {
        let text = format!("Slot\n{tail}");
        prop_assume!(!tail.contains("Slot"));
        let encoded = json!(text).to_string();
        let padded = format!("{}\t{} \n", "\n".repeat(lines), encoded.replacen("S", r"\u0053", 1));
        let scan = |cue: &str| project("true", json!(true), cue, json!("")).scan().unwrap();
        let a = scan(&encoded);
        let b = scan(&padded);
        let chunks = b.chunks(None).unwrap();
        let item = &chunks[0];
        prop_assert_eq!(item.text, text);
        let line = lines + 1;
        prop_assert_eq!((item.line, item.start_line, item.end_line), (line, line, line));
        prop_assert_eq!(&item.key, &a.chunks(None).unwrap()[0].key);
        prop_assert_eq!(item.fingerprint, &a.row("title").unwrap().fingerprint);
        prop_assert_eq!(&serde_json::to_value(item).unwrap()["pointer"], "");
        let changed = scan(&json!(format!("Old {}", item.text)).to_string());
        prop_assert_ne!(item.fingerprint, &changed.row("title").unwrap().fingerprint);
    }
}
