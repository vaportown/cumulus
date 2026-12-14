use super::*;
use indexmap::IndexMap;
use proptest::prelude::*;
use regex::Regex;
use serde_json::json;
use std::sync::LazyLock;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(192))]

    #[test]
    fn grammar_matches_independent_regexes(
        arbitrary in prop::collection::vec(any::<u8>(), 0..1024),
        plausible in "[a-z0-9._~/A-Z-]{0,150}",
    ) {
        static ID: LazyLock<regex::bytes::Regex> = LazyLock::new(|| regex::bytes::Regex::new(
            r"\A[a-z][a-z0-9_-]*(?:\.[a-z0-9_-]+)*\z").unwrap());
        static POINTER: LazyLock<regex::bytes::Regex> = LazyLock::new(|| regex::bytes::Regex::new(
            r"(?-u)\A(?:/(?:[^~/]|~[01])*)*\z").unwrap());
        for bytes in [arbitrary.as_slice(), plausible.as_bytes(), b"", b"/"] {
            prop_assert_eq!(policy::valid_id(bytes), ID.is_match(bytes));
            prop_assert_eq!(policy::valid_pointer(bytes), POINTER.is_match(bytes));
        }
    }

    #[test]
    fn escaped_string_keys_keep_their_values_and_locations(
        key in ".{0,48}", value in ".{0,48}", spaces in 0usize..24,
    ) {
        let pointer = format!("/items/0/{}", key.replace('~',"~0").replace('/',"~1"));
        let nested = json!({"items": [{(key): value.clone()}]});
        let source = format!("{}{}", "\n".repeat(spaces), nested);
        let decoded = json::parse(&source).unwrap();
        prop_assert_eq!(decoded.pointer(&pointer).unwrap(), &Value::String(value.clone()));
        let pos = json::token_span(&source, &pointer, &mut Budget::new(1 << 20)).unwrap().start;
        let encoded = serde_json::to_string(&value).unwrap();
        prop_assert!(source[pos..].starts_with(&encoded));
    }

    #[test]
    fn duplicate_keys_are_never_lost(
        key in ".{0,30}", a in any::<u64>(), b in any::<u64>(),
    ) {
        let key = serde_json::to_string(&key).unwrap();
        let text = format!(r#"[{{{key}:{a},{key}:{b}}}]"#);
        prop_assert!(json::parse(&text).is_err());
    }

    #[test]
    fn deserializers_and_markers_handle_arbitrary_utf8(raw in ".{0,450}") {
        let _ = json::parse(&raw);
        let _ = Registry::parse(&raw);
        let _ = registry::reviews(&raw);
        let _ = ReviewBatch::read(raw.as_bytes());
        let _ = storage::glob(&raw);
        if storage::validate_path(&raw).is_ok() {
            prop_assert!(!raw.contains(['\\', ':']));
            prop_assert!(!raw.chars().any(char::is_control));
            for part in raw.split('/') {
                prop_assert!(!matches!(part, ""|"."|".."));
                prop_assert!(!part.eq_ignore_ascii_case(".git"));
            }
        }
        let registry = json!({"version":1, "documents":["doc.mdx"], "claims":{
            "a": {"statement":"sample", "review":"read", "sources":[{"path":"data"}],
                  "mentions":["x"], "terms":["ß"]}
        }});
        let project = Project::from_files(BTreeMap::from([
            ("cumulus.json".into(),registry.to_string()),
            ("doc.mdx".into(),format!("<!-- claim[a] -->\n{raw}")),
            ("data".into(),raw)
        ])).unwrap();
        if let Ok(analysis) = project.scan() {
            analysis.chunks(None).unwrap();
            analysis.candidates().unwrap();
        }
    }

    #[test]
    fn suffix_star_matches_across_slashes(
        prefix in "[a-z/-]{0,20}", suffix in "[a-z/-]{0,20}", part in "[a-z0-9/.-]{0,40}",
    ) {
        let matcher = storage::glob(&format!("{prefix}*{suffix}")).unwrap();
        let plain = format!("{prefix}{part}{suffix}");
        prop_assert!(matcher.is_match(&plain));
        let other = storage::glob("docs/*.[mM][!x]").unwrap();
        let regex = Regex::new(r"\Adocs/.*\.[mM][^x]\z").unwrap();
        prop_assert_eq!(other.is_match(&plain),regex.is_match(&plain));
    }

    #[test]
    fn line_context_changes_only_with_its_own_full_line(
        before in prop::collection::vec("[a-z A-Z0-9*|é文]{0,32}",0..16),
        after in prop::collection::vec("[a-z A-Z0-9*|é文]{0,32}",0..16),
        left in "[a-z 0-9*|é文]{0,64}",
        right in "[a-z 0-9*|é文]{0,64}",
        sep in prop::sample::select(vec!["\n","\r\n","\r","\u{2028}","\u{85}","\u{2029}"]),
        prefix in any::<bool>(),
    ) {
        let config = json!({"version":1, "documents":["guide.md"], "claims":{
            "row":{"statement":"Count", "review":"Inspect", "maxAgeDays":30,
                   "targets":[{"path":"guide.md","quote":"◆","context":"line"}]}
        }});
        let inspect = |text:String| Project::from_files(BTreeMap::from([
            ("cumulus.json".into(),config.to_string()), ("guide.md".into(),text)
        ])).unwrap().scan().unwrap();
        let sentence = format!("{left}◆{right}");
        let single = inspect(sentence.clone());
        let full = before.iter().chain([&sentence]).chain(after.iter()).cloned().collect::<Vec<_>>().join(sep);
        let moved = inspect(full);
        let edited = inspect(if prefix {format!("?{sentence}")} else {format!("{sentence}?")});
        let clean = &single.chunks(None).unwrap()[0];
        let row = &moved.chunks(None).unwrap()[0];
        let changed = &edited.chunks(None).unwrap()[0];
        prop_assert_eq!(row.text,sentence);
        prop_assert_eq!((row.start_line,row.line,row.end_line),(before.len()+1,before.len()+1,before.len()+1));
        prop_assert_eq!(&row.key,&clean.key);
        prop_assert_eq!(row.fingerprint,clean.fingerprint);
        prop_assert_ne!(&row.key,&changed.key);
        prop_assert_ne!(row.fingerprint,changed.fingerprint);
    }

    #[test]
    fn ranges_require_one_ordered_pair_of_whole_lines(
        rows in prop::collection::vec(
            prop_oneof![
                Just("BEGIN".to_string()), Just("\u{2003}BEGIN\t".to_string()),
                Just(" END ".to_string()), Just("café\nEND".to_string()),
                Just("BEGINNING".to_string()), Just("café".to_string()), Just("中".to_string()),
                Just("BEGIN\nBEGIN\nBEGIN".to_string()), ".{0,20}",
            ], 0..32
        ),
        reverse in any::<bool>(),
        many in any::<bool>(),
        final_break in any::<bool>(),
    ) {
        // Compute the oracle from all physical lines, independently of the
        // slot map and its byte offsets. Exercise shared endpoints, reversed
        // pairs, duplicates, Unicode padding and a second traversal order.
        let text = storage::normalize(rows.join("\n") + if final_break { "\n" } else { "" });
        let rows: Vec<_> = text.lines().collect();
        let at = |key: &str| rows.iter().enumerate().filter_map(|(i,row)|
            (crate::trim(row) == key).then_some(i)).collect::<Vec<_>>();
        let mut specs = Vec::new();
        let keys = ["BEGIN", "END", "café", "BEGINNING", "中"];
        for &first in &keys[..if many {5} else {3}] {
            let pos = at(first);
            let present = !pos.is_empty();
            specs.push((json!({"path":"cfg","line":first}), !present, json::digest(&json!(present))));
            for last in ["BEGIN", "END", "café"] {
                if first == last { continue; }
                let expected = match (&pos[..], &at(last)[..]) {
                    ([i],[j]) if i < j => Some(rows[*i..=*j].join("\n")),
                    _ => None,
                };
                let hash = match &expected {
                    Some(s) => json::digest(&json!(s)),
                    None => {
                        let mut marker = json::Canonical::default();
                        marker.raw("\0cumulus/v1/invalid-range");
                        marker.finish()
                    }
                };
                specs.push((json!({"path":"cfg","range":{"start":first,"end":last}}), expected.is_none(),hash));
            }
        }
        let sources = specs.into_iter().map(|(raw,broken,hash)|
            (registry::Source::try_from(raw).unwrap(),broken,hash)).collect::<Vec<_>>();
        let mut order = sources.iter().collect::<Vec<_>>();
        let mut lines = source::LinePlan::default();
        for (source, ..) in &sources { lines.add(source); }
        if reverse {order.reverse();}
        let mut file = source::File::new(Some(text), &lines);
        let mut work = storage::Budget::new(128<<10);
        for (s, broken, hash) in order {
            let found = file.select(s, &mut work, &mut 0).unwrap();
            prop_assert_eq!(found.problem.is_some(), *broken);
            prop_assert_eq!(found.hash.as_str(), hash.as_str());
        }
    }

    #[test]
    fn batch_approval_matches_the_transitive_ancestors(
        graph in prop::collection::vec(any::<u8>(),1..=8),
        before in any::<u8>(), expired in any::<u8>(), failed in any::<u8>(),
        selected in any::<u8>(), supported in any::<u8>(), stale in any::<u8>(),
    ) {
        // A direct bitset oracle knows nothing about propagation order or
        // Cumulus status codes. Compute the final blocked set to a fixed point.
        let n = graph.len();
        let mask = u8::MAX >> (8 - n);
        let selected = (selected & mask).max(1);
        let mut invalid = failed | !(selected & supported | !selected & before & !expired);
        for _ in 0..n {
            for (i, parents) in graph.iter().enumerate() {
                if invalid & parents & ((1u8 << i) - 1) != 0 {
                    invalid |= 1u8 << i;
                }
            }
        }
        let expected = (selected & (supported & invalid | stale)) == 0;
        let mut files = BTreeMap::new();
        let mut claims = IndexMap::new();
        for i in (0..n).rev() {
            let parents: Vec<_> = (0..i)
                .filter(|j| graph[i] & (1 << j) != 0)
                .map(|j| format!("c{j}"))
                .collect();
            let source = format!("src{i}");
            if failed & (1 << i) == 0 {
                files.insert(source.clone(), "release".into());
            }
            claims.insert(
                format!("c{i}"),
                json!({"statement":"example","review":"test",
                    "dependsOn":parents,"mentions":["row"],"sources":[{"path":source}]}),
            );
        }
        files.insert("rows.md".into(), "row".into());
        files.insert(
            "cumulus.json".into(),
            json!({"version":1,"documents":["rows.md"],"claims":claims}).to_string(),
        );
        let day = time::macros::date!(2026 - 12 - 13);
        let analyze = |f| {
            Project::from_files(f)
                .unwrap()
                .require_reviews(true)
                .analyze(day, Comparison::Current)
                .unwrap()
        };
        let report = analyze(files.clone());
        let mut prior = json!({});
        let mut ids = vec![];
        for i in 0..n {
            let id = format!("c{i}");
            if before & (1 << i) != 0 {
                prior[&id] = json!({"fingerprint":report.row(&id).unwrap().fingerprint,
                          "assessment":"supported","evidence":"previous",
                          "date":if expired & (1<<i)!=0 {"2026-11-13"} else {"2026-11-14"}});
            }
            if selected & (1 << i) != 0 {
                ids.push(id);
            }
        }
        files.insert("cumulus.reviews.json".into(), prior.to_string());
        let mut packet = analyze(files.clone()).prepare(&ids).unwrap();
        for i in 0..n {
            if selected & (1 << i) == 0 {
                continue;
            }
            let id = format!("c{i}");
            let item = &mut packet["decisions"][&id];
            item["assessment"] = if supported & (1 << i) == 0 {
                json!("contradicted")
            } else {
                json!("supported")
            };
            item["evidence"] = json!("build report");
            if stale & (1 << i) != 0 {
                item["fingerprint"] = json!("0".repeat(64));
            }
            prior[&id] = item.clone();
            prior[&id]["date"] = json!(day.to_string());
        }
        let read = |packet: &Value| ReviewBatch::read(packet.to_string().as_bytes()).unwrap();
        let project = Project::from_files(files.clone()).unwrap();
        let result = project.record_batch(day, read(&packet));
        prop_assert_eq!(result.is_ok(), expected);
        let entries = packet["decisions"].as_object_mut().unwrap();
        *entries = std::mem::take(entries).into_iter().rev().collect();
        let reversed = project.record_batch(day, read(&packet));
        prop_assert_eq!(reversed.is_ok(), expected);
        if let Ok(next) = result {
            prop_assert_eq!(serde_json::to_value(&next).unwrap(), prior);
            prop_assert_eq!(
                review_json(&next).unwrap(),
                review_json(&reversed.unwrap()).unwrap()
            );
            files.insert(
                "cumulus.reviews.json".into(),
                serde_json::to_string(&next).unwrap(),
            );
            let persisted = analyze(files);
            for (i, _) in graph.iter().enumerate() {
                prop_assert_eq!(
                    persisted.row(&format!("c{i}")).unwrap().status == Status::Ok,
                    invalid & (1 << i) == 0
                );
            }
        }
    }

    #[test]
    fn topological_order_matches_floyd_warshall_cycle_oracle(
        edges in prop::collection::vec(0u16..1024,1..=10)
    ) {
        let n = edges.len();
        let mut graph = IndexMap::new();
        let mut paths = vec![vec![false; n]; n];
        for (i, bits) in edges.iter().enumerate() {
            let mut deps = Vec::new();
            for (j, present) in paths[i].iter_mut().enumerate() {
                if *bits & (1 << j) != 0 {
                    deps.push(j.to_string());
                    *present = true;
                }
            }
            graph.insert(i.to_string(), deps);
        }
        for via in 0..n {
            for i in 0..n {
                for j in 0..n { paths[i][j] |= paths[i][via] && paths[via][j]; }
            }
        }
        let result = registry::sort(&graph);
        prop_assert_eq!(result.is_err(), (0..n).any(|i| paths[i][i]));
        if let Ok((order, _)) = result {
            prop_assert_eq!(order.len(), n);
            for (i,id) in order.iter().enumerate() {
                for parent in &graph[id] { prop_assert!(order[..i].contains(parent)); }
            }
        }
    }

    #[test]
    fn changes_ignore_deadlines_and_follow_broken_inputs(
        nodes in prop::collection::vec((any::<u16>(),0u8..5,0u8..5,any::<bool>()),1..=12)
    ) {
        // Model five distinct projections. Alter the unselected neighbor on
        // every run, including when both files lack the requested pointer.
        let source = |state, side| match state {
            0 => None,
            1 => Some(json!({"side":side})),
            2 => Some(json!({"side":side,"v":null})),
            n => Some(json!({"side":side,"v":n})),
        };
        let mut files = BTreeMap::from([("guide.md".to_owned(),"word".to_owned())]);
        let mut prior = BTreeMap::new();
        let mut claims = IndexMap::new();
        let mut expected = std::collections::BTreeSet::new();
        for (i, &(edges,before,after,due)) in nodes.iter().enumerate() {
            let id = format!("c{i}");
            let path = format!("f{i}");
            let parents:Vec<_> = (0..i).filter(|j| edges & (1<<j)!=0).map(|j|format!("c{j}")).collect();
            if before!=after || parents.iter().any(|parent|expected.contains(parent)) {
                expected.insert(id.clone());
            }
            if let Some(old)=source(before,0){ prior.insert(path.clone(),old.to_string()); }
            if let Some(new)=source(after,1){ files.insert(path.clone(),new.to_string()); }
            let mut definition=json!({"statement":"sample","review":"read","mentions":["word"],
                "dependsOn":parents,"sources":[{"path":path,"pointer":"/v","equals":3}]});
            if due { definition["maxAgeDays"]=json!(7); }
            claims.insert(id,definition);
        }
        files.insert("cumulus.json".into(),json!({"version":1,"documents":["guide.md"],"claims":claims}).to_string());
        let project=Project::from_files(files).unwrap();
        let date = time::macros::date!(2026-12-12);
        let current=project.analyze(date,Comparison::Current).unwrap();
        prop_assert_eq!(current.changes().count(),0);
        let report=project.affected_by_files(date,prior).unwrap();
        prop_assert_eq!(report.changes().map(|r|r.id.clone()).collect::<std::collections::BTreeSet<_>>(),expected);
        for row in report.rows() {
            prop_assert_eq!(&row.fingerprint, &current.row(&row.id).unwrap().fingerprint);
        }
    }

    #[test]
    fn only_reachable_claims_are_invalidated(
        edges in prop::collection::vec(any::<u16>(),1..=12),
        changed in any::<usize>(), reviewed in any::<u16>(),
    ) {
        let n = edges.len();
        let changed = changed % n;
        let mut claims = IndexMap::new();
        let mut files = BTreeMap::new();
        let mut prior = BTreeMap::new();
        for i in (0..n).rev() {
            let parents: Vec<_> = (0..i).filter(|j| edges[i] & (1 << j) != 0).map(|j| format!("c{j}")).collect();
            let name = format!("source{i}");
            claims.insert(format!("c{i}"), json!({"statement":"sample","review":"check",
                "dependsOn":parents,"mentions":["here"], "sources":[{"path":name}]}));
            prior.insert(name.clone(), "initial".to_string());
            files.insert(name, if i == changed { "changed" } else { "initial" }.to_string());
        }
        let date = time::macros::date!(2026-12-12);
        files.insert("words.md".into(),"here".into());
        files.insert("cumulus.json".into(),json!({"version":1,"documents":["words.md"],"claims":claims}).to_string());
        let project = Project::from_files(files.clone()).unwrap();
        let current = project.analyze(date,Comparison::Current).unwrap();
        let mut records = BTreeMap::new();
        for i in 0..n {
            let id = format!("c{i}");
            if reviewed & (1 << i) != 0 {
                records.extend(current.record(&id, Assessment::Supported, "verified").unwrap());
            }
        }
        files.insert("cumulus.reviews.json".into(),serde_json::to_string(&records).unwrap());
        let project = Project::from_files(files).unwrap();
        let report = project.evaluate(date,project.registry().unwrap(),Some(Base {name:None,files:prior,gate:true}),None).unwrap();
        // A work-list oracle travels forward from the changed node. Every
        // impacted claim without evidence, plus its successors, must wait.
        let closure = |mut set:u16| {
            for _ in 0..n {
                for (i,bits) in edges.iter().enumerate() {
                    if bits & ((1 << i)-1) & set != 0 { set |= 1 << i; }
                }
            }
            set
        };
        let affected = closure(1 << changed);
        let blocked = closure(affected & !reviewed);
        for i in 0..n {
            let row = report.row(&format!("c{i}")).unwrap();
            prop_assert_eq!(row.affected, affected & (1 << i) != 0);
            prop_assert_eq!(row.status == Status::Review, blocked & (1 << i) != 0);
            prop_assert_eq!(row.reasons.is_empty(), row.status == Status::Ok);
        }
    }
}

#[test]
fn shared_source_cases_charge_each_unique_selector_once_per_edit() {
    let mut claims = serde_json::Map::new();
    for n in 0..128 {
        claims.insert(
            format!("guide{n}"),
            json!({
                "statement":"Setup","review":"Read",
                "sources":[{"path":"release","contains":"ready"}],
            }),
        );
    }
    let ids = claims.keys().collect::<Vec<_>>();
    let cases = (0..16)
        .map(|n| {
            (
                format!("change{n}"),
                json!({
                    "path":"release","before":"ready","after":format!("draft{n}"),"expect":ids,
                }),
            )
        })
        .collect::<serde_json::Map<_, _>>();
    let project = Project::from_files(BTreeMap::from([
        (
            "cumulus.json".into(),
            json!({"version":1, "documents":[], "claims":claims}).to_string(),
        ),
        (
            "cumulus.tests.json".into(),
            json!({"version":1, "cases":cases}).to_string(),
        ),
        ("release".into(), format!("ready\n{}", ".".repeat(1 << 20))),
    ]))
    .unwrap();
    let rows = project.test_sources().unwrap();
    assert_eq!(rows.len(), 16);
    assert!(rows.iter().all(|row| row.passed));
}

#[test]
fn source_cases_and_scans_reject_digest_collisions() {
    let source = (0..100).map(|n| json!({"path":"release","contains":"ready","url":format!("https://example.org/{n}")}))
        .find(|s|valid_id(json::digest(s).as_bytes())).unwrap();
    let parent = json::digest(&source);
    let claims = json!({
        (parent.clone()): {"statement":"Timing","review":"Read","maxAgeDays":30},
        "guide":{"statement":"Setup","review":"Read","sources":[source],"dependsOn":[parent]}
    });
    let project = Project::from_files(BTreeMap::from([
        ("cumulus.json".into(),json!({"version":1, "documents":[], "claims":claims}).to_string()),
        ("cumulus.tests.json".into(),json!({"version":1,"cases":{"v":{"path":"release","before":"ready","after":"draft","expect":["guide"]}}}).to_string()),
        ("release".into(),"ready".into()),
    ])).unwrap();
    assert!(project.scan().is_err());
    assert!(project.test_sources().is_err());
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(192))]

    // The edit runner and a comparison against an independent file snapshot
    // must agree on failed, successful, and unchanged projections. Vary graph
    // order, diamonds, repeated selectors, broken pointers and irrelevant edits.
    #[test]
    fn source_cases_match_the_snapshot_comparison(
        nodes in prop::collection::vec((any::<u16>(), 0u8..7), 1..=12),
        edit in 0u8..5,
        reverse in any::<bool>(),
    ) {
        let original = "{\r\n  \"v\": null,\r\n  \"side\": 1\r\n}";
        let (before, after) = match edit {
            0 => ("null", r#""updated""#),
            1 => (r#""v""#, r#""absent""#),
            2 => ("1", "2"),
            3 => ("  \"v\": null,", " \"v\" : null,"),
            _ => ("null,", "null, \n"),
        };
        let mut claims = IndexMap::new();
        let mut passages = String::new();
        for (i, &(mask, kind)) in nodes.iter().enumerate() {
            let selector = match kind {
                0 => json!({"path":"cfg","pointer":"/v","equals":null}),
                1 => json!({"path":"cfg","pointer":"/side"}),
                2 => json!({"path":"cfg","range":{"start":"{","end":"}"}}),
                3 => json!({"path":"cfg","line":r#""v": null,"#}),
                4 => json!({"path":"cfg","contains":"null"}),
                5 => json!({"path":"cfg"}),
                _ => json!({"path":"other","contains":"null"}),
            };
            let parents: Vec<_> = (0..i).filter(|j| mask & (1 << j) != 0)
                .map(|j|format!("c{j}")).collect();
            let id = format!("c{i}");
            claims.insert(id.clone(),json!({
                "statement":"Installation","review":"Read","dependsOn":parents,
                "sources":[selector],"maxAgeDays":1
            }));
            passages.push_str(&format!("<!-- claim[{id}] -->\nSetup\n\n"));
        }
        // Give the control a passage too so only the edited selectors
        // can cause a failed status in the independent full scan.
        passages.push_str("<!-- claim[control] -->\nConfiguration\n");
        // Always register the edited file. This term never changes.
        claims.insert("control".into(),json!({
            "statement":"Configuration","review":"Read",
            "sources":[{"path":"cfg","contains":"side"}]
        }));
        if reverse { claims.reverse(); }
        let mut files = BTreeMap::from([
            ("cumulus.json".to_owned(),json!({"version":1,"documents":["guide.md"],"claims":claims}).to_string()),
            ("guide.md".into(),passages),
            ("cfg".into(),original.to_owned()),
            ("other".into(),original.to_owned()),
        ]);
        let old = BTreeMap::from([("cfg".into(),original.into()),("other".into(),original.into())]);
        let mut new = files.clone();
        new.insert("cfg".into(),original.replacen(before,after,1));
        let scan = Project::from_files(new).unwrap()
             .affected_by_files(time::macros::date!(2026-12-13),old).unwrap();
        let expected = scan.changes().map(|row|row.id.clone()).collect::<std::collections::BTreeSet<_>>();
        let broken = scan.rows().filter(|r| r.status == Status::Failed)
             .map(|row|row.id.clone()).collect::<std::collections::BTreeSet<_>>();
        files.insert("cumulus.tests.json".into(),json!({"version":1,"cases":{"sample":{
            "before":before,"after":after,"path":"cfg","expect":expected,"expectBroken":broken
        }}}).to_string());
        let rows = Project::from_files(files).unwrap().test_sources().unwrap();
        prop_assert_eq!(rows.len(),1);
        prop_assert!(rows[0].passed,"{:?}",rows[0]);
        prop_assert_eq!(&rows[0].affected, &expected.into_iter().collect::<Vec<_>>());
        prop_assert_eq!(&rows[0].broken, &Some(broken.into_iter().collect::<Vec<_>>()));
    }

    #[test]
    fn a_source_edit_needs_one_match_even_with_overlapping_unicode(
        text in "[abé🐈]{0,50}", needle in "[abé🐈]{1,4}", insert in 0usize..4,
    ) {
        let text = format!("{text}{}",needle.repeat(insert));
        let count = text.char_indices().filter(|&(i,_)| text[i..].starts_with(&needle)).count();
        let files = BTreeMap::from([
            ("cumulus.json".to_string(),json!({"version":1,"documents":[],"claims":{"g":{
                "statement":"S","review":"Read","sources":[{"path":"cfg"}]
            }}}).to_string()),
            ("cumulus.tests.json".into(),json!({"version":1,"cases":{"edit":{
                "path":"cfg","before":needle,"after":"","expect":["g"]
            }}}).to_string()),
            ("cfg".into(),text),
        ]);
        let result = Project::from_files(files).unwrap().test_sources();
        prop_assert_eq!(result.is_ok(),count==1);
        if let Ok(rows)=result { prop_assert!(rows[0].passed); }
    }
}
