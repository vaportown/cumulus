//! One caption file can supply many independent word lists.
use cumulus::{Project, Status};
use proptest::prelude::*;
use serde_json::{Value, json};
use std::collections::BTreeMap;

#[test]
fn a_field_case_does_not_pay_for_every_unrelated_caption() {
    let path = "episode.json";
    // Charging 96 KiB per selector per edit would exceed the 2 GiB
    // limit. Each replacement can only touch the array at its own index.
    let mut claims = json!({});
    let mut cases = json!({});
    let mut phrases = vec![];
    for i in 0..192 {
        let id = format!("line.{i}");
        let words = format!("/phrases/{i}/words");
        claims[&id] = json!({
            "statement":id,"review":"Read the corresponding cue",
            "sources":[{"path":path,"pointer":words,"each":"/text","equals":["A"]}]
        });
        phrases.push(json!({"words":[{"text":"A","startSec":0}]}));
        if i < 64 {
            cases[&format!("time.{i}")] = json!({
                "path":path,"pointer":format!("{words}/0/startSec"),"value":1,
                "expect":[],"expectBroken":[]
            });
            cases[&format!("word.{i}")] = json!({
                "path":path,"pointer":format!("{words}/0/text"),"value":"B",
                "expect":[id],"expectBroken":[id]
            });
        }
    }
    let project = Project::from_files(BTreeMap::from([
        (
            path.into(),
            json!({"phrases":phrases,"notes":"a".repeat(96 * 1024)}).to_string(),
        ),
        (
            "cumulus.json".into(),
            json!({"version":1,"documents":[],"claims":claims}).to_string(),
        ),
        (
            "cumulus.tests.json".into(),
            json!({"version":1,"cases":cases}).to_string(),
        ),
    ]))
    .unwrap();
    let rows = project.test_cases().unwrap();
    assert_eq!(rows.len(), 128);
    assert!(rows.iter().all(|row| row.passed));
}

fn project(data: &Value, field: &str) -> Project {
    let list = format!("/matrix/{field}");
    let mut claims = json!({});
    for (name, selector) in [
        ("root", json!({"pointer":""})),
        (
            "array",
            json!({"pointer":list, "each":"/text", "equals":["OK","OK"]}),
        ),
        (
            "one",
            json!({"pointer":format!("{list}/0/text"),"equals":"OK"}),
        ),
        ("whole", json!({"pointer":format!("{list}/0")})),
        ("other", json!({"pointer":format!("{list}/1/text")})),
        ("near", json!({"pointer":format!("{list}0")})),
        ("literal", json!({"contains":"\"time\":0"})),
    ] {
        let mut source = selector;
        source["path"] = json!("input.json");
        claims[name] = json!({"statement":name,"review":"Read","sources":[source]});
    }
    claims["page"] = json!({"statement":"Guide","review":"Read","dependsOn":["array","other"]});
    let guide = claims
        .as_object()
        .unwrap()
        .keys()
        .map(|id| format!("<!-- claim[{id}] -->\nSee {id}.\n\n"))
        .collect::<String>();
    Project::from_files(BTreeMap::from([
        ("guide.md".into(), guide),
        (
            "cumulus.json".into(),
            json!({"version":1,"documents":["guide.md"],"claims":claims}).to_string(),
        ),
        ("input.json".into(), data.to_string()),
    ]))
    .unwrap()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    // Mutate the tree with serde_json, then independently scan both
    // snapshots. Neither full scan takes the edit shortcut.
    #[test]
    fn a_pointer_probe_agrees_with_full_rescans(
        name in prop_oneof![Just(String::new()), Just("~1/~0/☂".to_owned()), ".{1,40}"],
        index in 0usize..9,
        replacement in prop_oneof![Just(Value::Null), Just(json!([])), Just(json!({"text":"new"})),
                                    any::<u16>().prop_map(|x| json!(u32::from(x) + 1))],
    ) {
        let field = name.replace('~', "~0").replace('/', "~1");
        let list = format!("/matrix/{field}");
        let mut data = json!({"matrix":{}});
        data["matrix"][&name] = json!([{"text":"OK", "time":0}, {"text":"OK"}]);
        data["matrix"][format!("{name}0")] = json!(false);
        let pointer = &[
            String::new(), "/matrix".into(), list.clone(), format!("{list}/0"),
            format!("{list}/0/text"), format!("{list}/0/time"), format!("{list}/1"),
            format!("{list}/1/text"), format!("{list}0"),
        ][index];
        let original = project(&data, &field);
        let before = original.scan().unwrap();
        prop_assert!(before.rows().all(|row| row.status == Status::Ok));
        let probe = original.probe_pointer("input.json", pointer, &replacement.to_string(), None).unwrap();
        *data.pointer_mut(pointer).unwrap() = replacement;
        let after = project(&data, &field).scan().unwrap();
        let mut affected = vec![];
        let mut broken = vec![];
        for row in after.rows() {
            if before.row(&row.id).unwrap().fingerprint != row.fingerprint {
                affected.push(row.id.clone());
            }
            if row.status == Status::Failed {
                broken.push(row.id.clone());
            }
        }
        affected.sort();
        broken.sort();
        prop_assert_eq!(probe.affected, affected);
        prop_assert_eq!(probe.broken, broken);
    }
}
