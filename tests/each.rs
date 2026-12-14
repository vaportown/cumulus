//! The words a viewer reads can change independently of caption timing.
use cumulus::{Project, Status};
use proptest::prelude::*;
use serde_json::{Value, json};
use std::collections::BTreeMap;

fn captions(source: Value, words: Value) -> Project {
    let config = json!({"version":1,"documents":["guide.md"],"claims":{
        "cue":{"statement":"The presenter counts up","review":"Read the words in order","sources":[source]},
        "lesson":{"statement":"Count up","review":"Play the clip","dependsOn":["cue"]}
    }});
    Project::from_files(BTreeMap::from([
        ("cumulus.json".into(), config.to_string()),
        (
            "guide.md".into(),
            "<!-- claim[cue] -->\nThe counter goes up.\n\n<!-- claim[lesson] -->\nWatch.".into(),
        ),
        ("cue.json".into(), words.to_string()),
    ]))
    .unwrap()
}

#[test]
fn catch_a_changed_or_appended_word_and_ignore_timing() {
    let words = json!({"words":[{"text":"it","start":0},{"text":"increments","start":0.2}]});
    let mut selector = json!({"path":"cue.json","pointer":"/words","each":"/text"});
    for assert_exact in [false, true] {
        if assert_exact {
            selector["equals"] = json!(["it", "increments"]);
        }
        let p = captions(selector.clone(), words.clone());
        let original = p.scan().unwrap();
        assert_eq!(original.row("cue").unwrap().status, Status::Ok);
        for (pointer, replacement, missing) in [
            ("/words/1/text", json!("decrements"), false),
            (
                "/words",
                json!([{"text":"increments"},{"text":"it"}]),
                false,
            ),
            (
                "/words",
                json!([{"text":"it"},{"text":"increments"},{"text":"twice"}]),
                false,
            ),
            ("/words", json!([{"text":"it"}]), false),
            ("/words", json!([]), false),
            ("/words/0", json!({"text":null}), false),
            ("/words/1", json!({"start":0.2}), true),
            ("/words/1", json!(null), true),
            ("/words", json!({"text":"x"}), true),
            ("", json!({}), true),
        ] {
            let row = p
                .probe_pointer("cue.json", pointer, &replacement.to_string(), None)
                .unwrap();
            assert_eq!(row.affected, ["cue", "lesson"]);
            assert_eq!(
                row.broken,
                if assert_exact || missing {
                    vec!["cue"]
                } else {
                    vec![]
                }
            );
            let mut changed = words.clone();
            *changed.pointer_mut(pointer).unwrap() = replacement;
            let scan = captions(selector.clone(), changed).scan().unwrap();
            let cue = scan.row("cue").unwrap();
            assert_ne!(cue.fingerprint, original.row("cue").unwrap().fingerprint);
            assert_eq!(cue.status == Status::Failed, assert_exact || missing);
        }
        assert!(
            p.probe_pointer("cue.json", "/words/1/start", "0.5", None)
                .unwrap()
                .affected
                .is_empty()
        );
    }
}

#[test]
fn select_one_pointer_per_item_without_flattening_or_skipping_values() {
    for (each, input, expected, ok) in [
        (
            "",
            json!([null, 1, "1", false, []]),
            json!([null, 1, "1", false, []]),
            true,
        ),
        ("/", json!([{"":null}]), json!([null]), true),
        (
            "/a~1b/~0",
            json!([{"a/b":{"~":[1,2]}},{"a/b":{"~":[]}}]),
            json!([[1, 2], []]),
            true,
        ),
        ("/0", json!([["A"], ["A"]]), json!(["A", "A"]), true),
        ("/text", json!([]), json!([]), true),
        ("/text", json!([{"text":null}]), json!([null]), true),
        ("/text", json!([{}]), json!([null]), false),
        ("/text", json!([{},{"text":"A"}]), json!(["A"]), false),
        ("/text", json!([{"text":1.0}]), json!([1]), false),
        ("/text", json!([{"text":true}]), json!(["true"]), false),
        ("/text", json!({"text":"A"}), json!(["A"]), false),
    ] {
        let p = captions(
            json!({"path":"cue.json","pointer":"","each":each,"equals":expected}),
            input,
        );
        assert_eq!(
            p.scan().unwrap().row("cue").unwrap().status == Status::Ok,
            ok
        );
    }
}

#[test]
fn each_needs_an_array_pointer_and_an_array_expectation_if_present() {
    for invalid in [
        json!({"each":"/text"}),
        json!({"line":"x","each":"/text"}),
        json!({"pointer":"","each":1}),
        json!({"pointer":"","each":null}),
        json!({"pointer":"","each":"text"}),
        json!({"pointer":"","each":"/~2"}),
        json!({"pointer":"","each":"/text","equals":"hello"}),
        json!({"pointer":"","each":"/text","equals":null}),
    ] {
        let mut source = invalid;
        source["path"] = json!("cue.json");
        assert!(
            captions(source.clone(), json!([])).scan().is_err(),
            "{source}"
        );
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(160))]
    #[test]
    fn selective_hash_agrees_with_mapping_the_original_array(
        key in prop_oneof![Just("a~/~0".to_owned()),".{0,12}"],
        data in prop::collection::vec((any::<i32>(), ".{0,12}", any::<u16>()),0..20),
        pivot in 0usize..20,
    ) {
        let escaped=key.replace('~',"~0").replace('/',"~1");
        let mut words=Vec::new();
        let mut expected=Vec::new();
        for (number,text,time) in data {
            let selected=json!({"n":number,"s":text});
            expected.push(selected.clone());
            words.push(json!({"w":{(key.clone()):selected},"time":time}));
        }
        let source=json!({"path":"cue.json","pointer":"","each":format!("/w/{escaped}"),"equals":expected});
        let scan=|words:&[Value]|captions(source.clone(),json!(words)).scan().unwrap();
        let original=scan(&words);
        let before=original.row("cue").unwrap();
        prop_assert_eq!(before.status,Status::Ok);
        for row in &mut words {row["time"]=json!(-1);}
        let timed=scan(&words);
        prop_assert_eq!(&timed.row("cue").unwrap().fingerprint,&before.fingerprint);
        if pivot<words.len() {
            words[pivot]["w"][&key]=json!(null);
        } else {
            words.push(json!({"w":{(key):null}}));
        }
        let modified=scan(&words);
        let after=modified.row("cue").unwrap();
        prop_assert_eq!(after.status,Status::Failed);
        prop_assert_ne!(&before.fingerprint,&after.fingerprint);
    }
}

#[test]
fn the_readme_caption_example_covers_the_player_input() {
    let examples: Vec<Value> = include_str!("../README.md")
        .split_once("## Cover scripts and retrieval")
        .unwrap()
        .1
        .split("```json\n")
        .skip(1)
        .map(|block| serde_json::from_str(block.split_once("```").unwrap().0).unwrap())
        .collect();
    let target = examples
        .iter()
        .find(|entry| entry.get("quote").is_some())
        .unwrap();
    let source = examples
        .iter()
        .find(|entry| entry.get("each").is_some())
        .unwrap();
    let cue = json!({"cues":[{
        "display":"Download the Linux build.", "speak":"Download the Linux build.",
        "words":[{"text":"Download","startSec":0},{"text":"the"},{"text":"Linux"},{"text":"build."}]
    }]});
    let registry = json!({"version":1,"documents":["episode.json"],"claims":{
        "caption":{"statement":"Download instructions","review":"Read the caption","sources":[source],"targets":[target]}
    }});
    let p = Project::from_files(BTreeMap::from([
        ("cumulus.json".into(), registry.to_string()),
        ("episode.json".into(), cue.to_string()),
    ]))
    .unwrap();
    // Replay the format and skill examples against the README's required
    // quote. Replacing the quote entirely invalidates the document.
    let example = include_str!("../FORMAT.md")
        .split('`')
        .find(|s| s.starts_with(r#"{"pointer":"/cues/0/speak","value":"#))
        .unwrap();
    let edit: Value = serde_json::from_str(example).unwrap();
    let pointer = edit["pointer"].as_str().unwrap();
    let value = edit["value"].to_string();
    let skill = include_str!("../skills/maintain-content/SKILL.md");
    assert!(skill.contains(&format!("--pointer {pointer} --value '{value}' --json")));
    let report = p
        .probe_pointer("episode.json", pointer, &value, None)
        .unwrap();
    assert_eq!(report.document.unwrap(), ["caption"]);
    assert!(report.source.unwrap().is_empty());
    assert!(
        p.probe_pointer("episode.json", pointer, r#""Remove everything.""#, None)
            .is_err()
    );
    assert!(
        p.probe_pointer("episode.json", "/cues/0/words/0/startSec", "1", None)
            .unwrap()
            .affected
            .is_empty()
    );
    assert_eq!(
        p.probe_pointer("episode.json", "/cues/0/words/2/text", r#""Android""#, None)
            .unwrap()
            .broken,
        ["caption"]
    );
}
