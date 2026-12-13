use cumulus::{Project, ReferenceMode};
use proptest::prelude::*;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
    process::Command,
};

fn run(path: &Path, args: &[&str], code: i32) -> String {
    let output = Command::new(env!("CARGO_BIN_EXE_cumulus"))
        .current_dir(path)
        .arg("references")
        .args(args)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(code), "{output:?}");
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn a_notice_reaches_a_diamond_including_a_direct_descendant_once() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let url = "https://docs.example/plans?locale=en#pro";
    let other = "https://docs.example/plans?locale=en#free";
    let registry = json!({"version":1,"documents":["guide.md","film.json"],"claims":{
        "video":{"statement":"Watch the price","review":"Replay","dependsOn":["a","b"],
            "sources":[{"url":other,"path":"plans.json"}],
            "targets":[{"path":"film.json","pointer":"/line","scene":"closing","quote":"Narration"}]},
        "a":{"statement":"Annual price","review":"Compare","dependsOn":["terms"]},
        "b":{"statement":"Base price","review":"Read the table","dependsOn":["terms","terms"]},
        "terms":{"statement":"Terms","review":"Inspect the named plan","sources":[
            {"path":"unrelated"},
            {"repository":"private","url":url,"path":"snapshot","contains":"hidden selector"},
            {"repository":"private","url":url,"path":"snapshot","line":"hidden selector"}
        ]},
        "uncited":{"statement":url,"review":url,"maxAgeDays":2},
        "locale":{"statement":"Other locale","review":"Read","sources":[
            {"path":"plans.json","url":"https://docs.example/plans?locale=fr#pro"}]}
    }});
    fs::write(root.join("cumulus.json"), registry.to_string()).unwrap();
    // Inventory needs no build outputs. Even an invalid review file and an
    // unbound evidence checkout must not obstruct the triage command.
    fs::write(root.join("cumulus.reviews.json"), "invalid").unwrap();
    let inventory: Value = serde_json::from_str(&run(root, &["--json"], 0)).unwrap();
    assert_eq!(inventory.as_array().unwrap().len(), 3);
    let group = inventory
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == "terms")
        .unwrap();
    assert_eq!(
        group["direct"][0],
        json!({"index":1,"repository":"private","path":"snapshot","url":url})
    );
    assert_eq!(group["direct"][1]["index"], 2);
    assert!(!inventory.to_string().contains("hidden selector"));
    assert_eq!(run(root, &[url, "--json"], 2), "");
    assert_eq!(run(root, &["https://example.invalid", "--json"], 1), "[]\n");
    for args in [&["--summary"], &["--exact"], &[" "]] {
        assert!(run(root, args, 2).is_empty());
    }
    fs::write(
        root.join("guide.md"),
        format!("<!-- claim[a] -->\nAnnual quote\n\n<!-- claim[b] -->\nBase quote\n\n{url}"),
    )
    .unwrap();
    fs::write(
        root.join("film.json"),
        r#"{"line":"Narration for the close."}"#,
    )
    .unwrap();
    let query = |opts: &[&str]| serde_json::from_str::<Vec<Value>>(&run(root, opts, 0)).unwrap();
    let rows = query(&[url, "--json"]);
    let graph = query(&["--graph", "--json"]);
    let thin_graph = query(&["--graph", "--summary", "--json"]);
    assert_eq!(graph.len(), 5);
    assert_eq!(thin_graph.len(), graph.len());
    for (wide, thin) in graph.iter().zip(&thin_graph) {
        assert_eq!(wide["id"], thin["id"]);
        assert_eq!(wide["direct"], thin["direct"]);
        assert_eq!(wide["via"], thin["via"]);
        assert_eq!(
            wide["occurrences"].as_array().unwrap().len() as u64,
            thin["occurrenceCount"]
        );
        assert!(thin.get("statement").is_none());
    }
    assert!(graph.iter().all(|row| row["id"] != "uncited"));
    assert!(run(root, &["--graph", url], 2).is_empty());
    assert!(run(root, &["--graph", "--exact"], 2).is_empty());
    assert_eq!(
        rows.iter()
            .map(|r| r["id"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["terms", "a", "b", "video"]
    );
    assert_eq!(rows[0]["occurrences"], json!([]));
    assert_eq!(rows[1]["occurrences"][0]["line"], 2);
    assert_eq!(rows[2]["via"], json!(["terms"]));
    assert_eq!(rows[3]["via"], json!(["a", "b"]));
    assert_eq!(rows[3]["direct"][0]["url"], other);
    assert_eq!(rows[3]["occurrences"][0]["scene"], "closing");
    assert_eq!(rows[3]["review"], "Replay");
    let compact = query(&["--summary", url, "--json", "--exact"]);
    assert_eq!(
        compact[3],
        json!({"id":"video","direct":[],"via":["a","b"],"occurrenceCount":1})
    );
    assert_eq!(compact[0]["direct"], group["direct"]);
    assert_eq!(query(&[other, "--exact", "--json"]).len(), 1);
    let output = run(root, &[url], 0);
    for bit in [
        "sources[1]",
        "private:snapshot",
        "via a, b",
        "Inspect the named plan",
        "guide.md:2",
        r#"scene="closing"  pointer="/line""#,
        "Annual quote",
    ] {
        assert!(output.contains(bit), "{output}");
    }
    assert!(!output.contains("hidden selector"));
    let short = run(root, &[url, "--summary"], 0);
    assert!(!short.contains("Annual quote") && !short.contains("Inspect the named plan"));
}

#[test]
fn preserve_url_spelling_but_escape_terminal_controls_in_the_inventory() {
    let dir = tempfile::tempdir().unwrap();
    let url = "https://example.org/é?#x\nnext\t\u{1b}[31m\u{202e}";
    fs::write(
        dir.path().join("cumulus.json"),
        json!({"version":1,"documents":[],"claims":{
            "a":{"statement":"Price","review":"Compare","sources":[{"url":url,"path":"local"}]}
        }})
        .to_string(),
    )
    .unwrap();
    for args in [vec![], vec![url, "--summary"]] {
        let display = run(dir.path(), &args, 0);
        assert_eq!(display.lines().count(), 2);
        assert!(!display.contains(['\u{1b}', '\u{202e}', '\t']));
        assert!(display.contains("é?#x\\nnext"));
        let encoded: Value = serde_json::from_str(&run(dir.path(), &["--json"], 0)).unwrap();
        assert_eq!(encoded[0]["direct"][0]["url"], url);
    }
}

fn project(claims: Value) -> Project {
    Project::from_files(BTreeMap::from([(
        "cumulus.json".into(),
        json!({"version":1,"documents":[],"claims":claims}).to_string(),
    )]))
    .unwrap()
}

#[test]
fn only_a_literal_fragment_on_a_named_resource_can_be_ignored() {
    let base = "https://host/文?q=%23";
    let reg = project(json!({
        "a":{"statement":"Price","review":"Read","sources":[{"path":"a","url":format!("{base}#x#y")}]},
        "b":{"statement":"One anchor","review":"Read","sources":[{"path":"b","url":"#x"}]}
    }));
    for url in [base, &format!("{base}#"), &format!("{base}#v")] {
        assert_eq!(
            reg.referencing(url, ReferenceMode::Resource).unwrap().len(),
            1
        );
        assert!(
            reg.referencing(url, ReferenceMode::Exact)
                .unwrap()
                .is_empty()
        );
    }
    for url in [
        "https://HOST/文?q=%23",
        "https://host/文/?q=%23",
        "https://host/文?q=#",
        "#y",
        "#",
    ] {
        assert!(
            reg.referencing(url, ReferenceMode::Resource)
                .unwrap()
                .is_empty()
        );
    }
    assert_eq!(
        reg.referencing("#x", ReferenceMode::Resource).unwrap()[0].id,
        "b"
    );
    assert!(reg.referencing("", ReferenceMode::Resource).is_err());
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(192))]

    #[test]
    fn lookup_matches_a_repeated_independent_walk(
        nodes in prop::collection::vec((0u8..8, any::<u16>()), 1..17),
        exact in any::<bool>(),
    ) {
        let mut claims = json!({});
        let mut expected = BTreeSet::new();
        let mut parents = vec![Vec::new(); nodes.len()];
        let mut direct = vec![false; nodes.len()];
        let urls = [
            "https://example.org/p#free",
            "https://example.org/p#paid",
            "https://example.org/p?a",
            "https://example.org/P",
            "https://example.org/p%23paid",
        ];
        // Register children first, including nodes without any citation.
        for (i, &(which, bits)) in nodes.iter().enumerate().rev() {
            parents[i] = (0..i).filter(|p| bits & (1 << p) != 0).collect();
            let ids: Vec<_> = parents[i].iter().map(|p| format!("c{p}")).collect();
            let mut src = json!({"path": "e"});
            if let Some(url) = urls.get(usize::from(which)) {
                src["url"] = json!(url);
            }
            claims[format!("c{i}")] = json!({
                "statement": "s", "review": "r", "dependsOn": ids, "sources": [src]
            });
            direct[i] = which == 0 || (!exact && which == 1);
            if direct[i] {
                expected.insert(i);
            }
        }

        // Walk the edges repeatedly, without relying on the registry's order.
        loop {
            let before = expected.len();
            for (i, p) in parents.iter().enumerate().rev() {
                if p.iter().any(|id| expected.contains(id)) {
                    expected.insert(i);
                }
            }
            if expected.len() == before {
                break;
            }
        }

        let mode = if exact { ReferenceMode::Exact } else { ReferenceMode::Resource };
        let project = project(claims);
        let graph = project.reference_graph().unwrap();
        let mut filtered = BTreeSet::new();
        for row in graph {
            let matched = row.direct.iter()
                .any(|src| src.url == urls[0] || (!exact && src.url == urls[1]));
            if matched || row.via.iter().any(|parent| filtered.contains(parent)) {
                filtered.insert(row.id);
            }
        }
        let report = project.referencing(urls[0], mode).unwrap();
        prop_assert_eq!(filtered, report.iter().map(|row| row.id.clone()).collect());
        let mut visited = BTreeSet::new();
        for row in report {
            let i = row.id[1..].parse::<usize>().unwrap();
            prop_assert_eq!(row.direct.len(), usize::from(direct[i]));
            let via: Vec<_> = parents[i].iter()
                .filter(|p| expected.contains(p)).map(|p| format!("c{p}")).collect();
            prop_assert!(parents[i].iter().filter(|p| expected.contains(p)).all(|p| visited.contains(p)));
            prop_assert_eq!(row.via, via);
            prop_assert!(visited.insert(i));
        }
        prop_assert_eq!(visited, expected);
    }
}
