use cumulus::{Project, ReferenceMode};
use proptest::prelude::*;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
    process::Command,
};

#[test]
fn url_report_literals_infer_strings_and_empty_locations() {
    use cumulus::{Citation, ReferenceImpact};
    let citation = Citation {
        index: 0,
        url: "https://example.org".into(),
        repository: None,
        path: "targets.json".into(),
    };
    let row = ReferenceImpact {
        id: "cli".into(),
        direct: vec![citation],
        via: vec![],
        statement: "Install".into(),
        review: "Compare".into(),
        occurrences: vec![],
    };
    assert_eq!(row.direct[0].url, "https://example.org");
    assert!(row.occurrences.is_empty());
}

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
        let unscanned = |rows: &[cumulus::ReferenceImpact]| {
            let mut data = serde_json::to_value(rows).unwrap();
            for row in data.as_array_mut().unwrap() {
                row["occurrences"] = Value::Null;
            }
            data
        };
        prop_assert_eq!(unscanned(&graph),
            serde_json::to_value(project.registry_references(None).unwrap()).unwrap());
        let mut filtered = BTreeSet::new();
        for row in graph {
            let matched = row.direct.iter()
                .any(|src| src.url == urls[0] || (!exact && src.url == urls[1]));
            if matched || row.via.iter().any(|parent| filtered.contains(parent)) {
                filtered.insert(row.id);
            }
        }
        let report = project.referencing(urls[0], mode).unwrap();
        prop_assert_eq!(unscanned(&report),
            serde_json::to_value(project.registry_references(Some((urls[0], mode))).unwrap()).unwrap());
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

#[test]
fn registry_only_traces_claims_without_presenting_missing_passages_as_zero() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let url = "https://vendor.example/platforms";
    let registry = json!({"version":1, "documents":["guide.md","version.rs"], "claims":{
        "install":{"statement":"Install the CLI","review":"Run the command","dependsOn":["os"]},
        "os":{"statement":"Linux","review":"Read the release","sources":[
            {"path":"platforms.json","repository":"release","url":format!("{url}#linux")}]},
        "version":{"statement":"Build","review":"Read the version","maxAgeDays":30,
            "targets":[{"path":"version.rs","quote":"const VERSION"}]}
    }});
    fs::write(root.join("cumulus.json"), registry.to_string()).unwrap();
    fs::write(root.join("cumulus.reviews.json"), "invalid").unwrap();
    let query = |args: &[&str]| serde_json::from_str::<Vec<Value>>(&run(root, args, 0)).unwrap();
    let plan = query(&[url, "--registry-only", "--json"]);
    assert_eq!(plan.len(), 2);
    assert_eq!(plan[0]["id"], "os");
    assert_eq!(plan[0]["direct"][0]["index"], 0);
    assert_eq!(plan[1]["via"], json!(["os"]));
    assert_eq!(plan[1]["review"], "Run the command");
    for row in &plan {
        assert_eq!(row.get("occurrences"), Some(&Value::Null));
        for k in ["occurrenceCount", "status", "assessment", "fingerprint"] {
            assert!(row.get(k).is_none());
        }
    }
    assert_eq!(query(&["--graph", "--registry-only", "--json"]), plan);
    let summary = run(root, &[url, "--registry-only"], 0);
    assert!(summary.contains("install  passages=unscanned  via os"));
    assert!(!summary.contains("occurrences=0"));
    assert_eq!(
        run(root, &[url, "--registry-only", "--exact", "--json"], 1),
        "[]\n"
    );
    assert_eq!(run(root, &[url, "--registry-only", "--summary"], 2), "");
    assert_eq!(run(root, &["--registry-only", "--json"], 2), "");
    assert_eq!(run(root, &[url, "--json"], 2), "");
    fs::write(root.join("guide.md"), "<!-- claim[install] -->\nDownload.").unwrap();
    fs::write(root.join("version.rs"), "const BUILD: u8 = 1;").unwrap();
    assert_eq!(run(root, &[url, "--json"], 2), "");
    assert_eq!(query(&[url, "--registry-only", "--json"]), plan);
    fs::write(root.join("version.rs"), "const VERSION: u8 = 1;").unwrap();
    let mut traced = query(&[url, "--json"]);
    assert_eq!(traced[0]["occurrences"], json!([]));
    assert_eq!(traced[1]["occurrences"].as_array().unwrap().len(), 1);
    for row in &mut traced {
        row["occurrences"] = Value::Null;
    }
    assert_eq!(traced, plan);
    for invalid in [
        registry
            .to_string()
            .replacen("\"version\":1", "\"version\":1,\"version\":1", 1),
        registry.to_string().replace("[\"os\"]", "[\"missing\"]"),
        registry.to_string().replace("[\"os\"]", "[\"install\"]"),
    ] {
        assert_ne!(invalid, registry.to_string());
        fs::write(root.join("cumulus.json"), invalid).unwrap();
        assert_eq!(run(root, &[url, "--registry-only", "--json"], 2), "");
    }
}

#[test]
fn reference_commands_validate_bindings_without_opening_the_paths() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let url = "https://vendor.example/release";
    let registry = json!({"version":1,"documents":["README.md"],"claims":{"os":{
        "statement":"Linux","review":"Read","sources":[{"repository":"cli","path":"a","url":url}]
    }}});
    fs::write(root.join("cumulus.json"), registry.to_string()).unwrap();
    fs::write(root.join("README.md"), "<!-- claim[os] -->\nInstall.").unwrap();
    for args in [
        vec![],
        vec![url],
        vec!["--graph"],
        vec![url, "--registry-only"],
        vec!["--graph", "--registry-only"],
    ] {
        let with =
            |extra: &[&str], code| run(root, &[args.as_slice(), extra, &["--json"]].concat(), code);
        let expected = with(&[], 0);
        for name in ["cli=missing", "cli=README.md", "cli=.", "cli=a=b"] {
            assert_eq!(with(&["--repo", name], 0), expected);
        }
        for name in ["", "cli", "=missing", "cli=", "bad name=x"] {
            assert_eq!(with(&["--repo", name], 2), "");
        }
        assert_eq!(with(&["--repo", "cli=one", "--repo", "cli=two"], 2), "");
    }
    assert_eq!(
        run(
            root,
            &["--repo", "cli=missing", "https://example.invalid", "--json"],
            1
        ),
        "[]\n"
    );
    for cmd in ["check", "scan", "test"] {
        let out = Command::new(env!("CARGO_BIN_EXE_cumulus"))
            .current_dir(root)
            .args([cmd, "--repo", "cli=missing", "--json"])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2));
        assert!(out.stdout.is_empty());
    }
}

#[test]
fn untrusted_text_cannot_insert_a_second_claim_in_a_terminal_report() {
    let dir = tempfile::tempdir().unwrap();
    let fragment =
        "Plan's \"base\"\nother  passages=unscanned\t\u{2028}\u{2029}\u{0085}\r\u{202e}\u{1b}";
    fs::write(
        dir.path().join("cumulus.json"),
        json!({
            "version":1,"documents":["guide.json"], "claims":{
                "price":{"statement":fragment, "review":fragment,
                    "sources":[{"path":"tariff", "url":"https://example.test/price"}],
                    "targets":[{"path":"guide.json","pointer":"/text","quote":"base"}]
                }
            }
        })
        .to_string(),
    )
    .unwrap();
    fs::write(
        dir.path().join("guide.json"),
        json!({"text":fragment}).to_string(),
    )
    .unwrap();
    for args in [&["--graph", "--registry-only"][..], &["--graph"]] {
        let output = run(dir.path(), args, 0);
        assert!(
            output.lines().skip(1).all(|line| line.starts_with("  ")),
            "{output:?}"
        );
        assert!(!output.contains([
            '\t', '\r', '\u{2028}', '\u{2029}', '\u{0085}', '\u{202e}', '\u{1b}'
        ]));
        assert!(output.contains("Plan's \"base\"\\nother"));
        let mut opts = args.to_vec();
        opts.push("--json");
        let rows: Value = serde_json::from_str(&run(dir.path(), &opts, 0)).unwrap();
        assert_eq!(rows.as_array().unwrap().len(), 1);
        assert_eq!(rows[0]["review"], fragment);
        assert_eq!(rows[0]["statement"], fragment);
    }
}

#[test]
fn bindings_on_both_sides_of_a_subcommand_never_shadow_each_other() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fs::write(
        root.join("cumulus.json"),
        json!({
            "version":1, "documents":["guide.md"], "claims":{"fees":{
                "statement":"Free plan", "review":"Read the price", "sources":[
                    {"repository":"price","path":"tariff","line":"free","url":"--repo=as-data"},
                    {"repository":"copy","path":"version","line":"current"}]
            }}
        })
        .to_string(),
    )
    .unwrap();
    for (dir, value) in [("new", "paid"), ("old", "free")] {
        fs::create_dir(root.join(dir)).unwrap();
        fs::write(root.join(dir).join("tariff"), value).unwrap();
    }
    fs::write(root.join("version"), "current").unwrap();
    fs::write(root.join("guide.md"), "<!-- claim[fees] -->\nFree plan").unwrap();
    let cli = |args: &[&str], code| {
        let out = Command::new(env!("CARGO_BIN_EXE_cumulus"))
            .current_dir(root)
            .arg("--json")
            .args(args)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(code), "{args:?} {out:?}");
        if code == 2 {
            assert!(out.stdout.is_empty());
            assert!(String::from_utf8_lossy(&out.stderr).contains("--repo"));
        }
    };
    cli(&["--repo=price=old", "check", "--repo", "copy=."], 0);
    cli(&["--repo", "copy=.", "check", "--repo=price=new"], 1);
    cli(
        &[
            "--repo",
            "price=new",
            "check",
            "--repo=price=old",
            "--repo",
            "copy=.",
        ],
        2,
    );
    cli(
        &[
            "--repo=price=old",
            "references",
            "--repo",
            "price=new",
            "--graph",
        ],
        2,
    );
    cli(
        &[
            "--repo",
            "bad",
            "references",
            "--repo=price=old",
            "--registry-only",
            "--graph",
        ],
        2,
    );
    cli(
        &[
            "--repo",
            "price=new",
            "references",
            "--repo=copy=.",
            "--",
            "--repo=as-data",
        ],
        0,
    );
    cli(&["--repo", "copy=.", "chunks", "--repo=price=old"], 0);
}

#[test]
fn a_leading_json_flag_also_conflicts_with_json_lines() {
    let root = tempfile::tempdir().unwrap();
    fs::write(
        root.path().join("cumulus.json"),
        json!({"version":1,"documents":[],
        "claims":{"a":{"statement":"Version","review":"Read it","maxAgeDays":30}}})
        .to_string(),
    )
    .unwrap();
    for args in [
        ["--json", "chunks", "--jsonl"],
        ["chunks", "--json", "--jsonl"],
        ["chunks", "--jsonl", "--json"],
    ] {
        let result = Command::new(env!("CARGO_BIN_EXE_cumulus"))
            .current_dir(root.path())
            .args(args)
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(2), "{args:?} {result:?}");
        assert!(result.stdout.is_empty());
        assert!(String::from_utf8_lossy(&result.stderr).contains("--jsonl"));
    }
}

#[test]
fn repository_notices_reach_uncited_sources_and_stop_at_the_alias_boundary() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let src = json!({"version":1,"documents":["guide.md"],"claims":{
        "page":{"statement":"Usage","review":"Read the guide","dependsOn":["tool","price","price"]},
        "price":{"statement":"Fees","review":"Inspect","sources":[
            {"path":"price","repository":"app","url":"https://example.org/fees"}]},
        "tool":{"statement":"Build","review":"Inspect","sources":[
            {"path":"code"}, {"path":"code","repository":"app-ui"},
            {"path":"code","repository":"app","line":"private selector"},
            {"path":"code","repository":"app","contains":"private selector"}]},
        "local":{"statement":"app","review":"app","sources":[{"path":"app"}]}
    }});
    fs::write(root.join("cumulus.json"), src.to_string()).unwrap();
    let get = |args: &[&str]| serde_json::from_str::<Vec<Value>>(&run(root, args, 0)).unwrap();
    let plan = get(&["--in", "app", "--registry-only", "--json"]);
    assert_eq!(plan.len(), 3);
    assert!(
        plan.iter()
            .all(|r| r.get("occurrences") == Some(&Value::Null))
    );
    assert!(!format!("{plan:?}").contains("private selector"));
    assert_eq!(plan[2]["id"], "page");
    assert_eq!(plan[2]["via"], json!(["tool", "price"]));
    assert_eq!(plan[2]["direct"], json!([]));
    let sources = |id: &str| plan.iter().find(|r| r["id"] == id).unwrap()["direct"].clone();
    assert_eq!(sources("price")[0]["url"], "https://example.org/fees");
    assert_eq!(
        sources("tool"),
        json!([
            {"index":2,"path":"code","repository":"app","url":null},
            {"index":3,"path":"code","repository":"app","url":null}
        ])
    );
    assert_eq!(run(root, &["--in", "app", "--json"], 2), "");
    for unknown in ["other", "ap", "none"] {
        assert_eq!(run(root, &["--in", unknown, "--json"], 1), "[]\n");
    }
    for invalid in ["", "APP", "with spaces", "../app", "app=x"] {
        assert_eq!(
            run(root, &["--in", invalid, "--registry-only", "--json"], 2),
            ""
        );
    }
    fs::write(root.join("guide.md"), "<!-- claim[page] -->\nSee the fee.").unwrap();
    for conflict in ["--graph", "--exact", "https://example.org/fees"] {
        assert_eq!(run(root, &["--in", "app", conflict, "--json"], 2), "");
    }
    for repo in ["--in=app", "--in=other"] {
        assert_eq!(
            run(root, &["--exact", repo, "--registry-only", "--json"], 2),
            ""
        );
    }
    let args = ["--in", "app", "--repo", "app=missing"];
    let mut full = get(&[&args[..], &["--json"]].concat());
    assert_eq!(full[2]["occurrences"][0]["line"], 2);
    let counts = get(&["--in", "app", "--summary", "--json"]);
    assert_eq!(counts[2]["occurrenceCount"], 1);
    assert!(run(root, &args, 0).contains("sources[2]  app:code"));
    for row in &mut full {
        row["occurrences"] = Value::Null;
    }
    assert_eq!(full, plan);
    assert_eq!(
        get(&["--in", "app-ui", "--json"])[1]["via"],
        json!(["tool"])
    );
    let graph = get(&["--graph", "--json"]);
    assert_eq!(graph.len(), 2);
    assert_eq!(graph[1]["via"], json!(["price"]));
    assert_eq!(get(&["--json"]).len(), 1);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(192))]
    #[test]
    fn alias_queries_do_not_depend_on_url_presence(
        inputs in prop::collection::vec((0u8..3, any::<bool>(), any::<u16>()), 1..17),
    ) {
        let mut claims = json!({});
        let mut reached = BTreeSet::new();
        let mut expected = BTreeMap::new();
        // Build the oracle before reversing the declaration order. Each
        // node's parents have lower indices. Alias boundaries are exact.
        for (i, &(repo, has_url, bits)) in inputs.iter().enumerate() {
            let id = format!("n{i}");
            let parents: Vec<_> = (0..i).filter(|j| bits & (1 << j) != 0)
                .map(|j| format!("n{j}")).collect();
            let via: Vec<_> = parents.iter().filter(|p| reached.contains(*p)).cloned().collect();
            let mut src = json!({"path":"version"});
            if repo != 0 { src["repository"] = json!(if repo == 1 { "app" } else { "app-ui" }); }
            if has_url { src["url"] = json!("https://example.org/releases"); }
            if repo == 1 || !via.is_empty() {
                reached.insert(id.clone());
                let direct = if repo == 1 { vec![src["url"].clone()] } else { vec![] };
                expected.insert(id.clone(),(direct,via));
            }
            claims[id] = json!({"statement":"Version","review":"Read it","sources":[src],"dependsOn":parents});
        }
        let reversed: serde_json::Map<_,_> = claims.as_object().unwrap().clone().into_iter().rev().collect();
        let p = project(Value::Object(reversed));
        let plan = p.repository_plan("app").unwrap();
        let mut full = serde_json::to_value(p.repository_references("app").unwrap()).unwrap();
        for row in full.as_array_mut().unwrap() {
            prop_assert_eq!(&row["occurrences"], &json!([]));
            row["occurrences"] = Value::Null;
        }
        prop_assert_eq!(serde_json::to_value(&plan).unwrap(),full);
        prop_assert_eq!(plan.len(),expected.len());
        for row in plan {
            let urls: Vec<_> = row.direct.iter().map(|s|json!(s.url)).collect();
            prop_assert_eq!(expected.remove(&row.id),Some((urls,row.via)));
        }
        prop_assert!(expected.is_empty());
    }
}
