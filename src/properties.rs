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
            r"(?-u)\A/(?:[^~]|~[01])*\z").unwrap());
        for bytes in [arbitrary.as_slice(), plausible.as_bytes()] {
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
        let pos = json::string_offset(&source, &pointer, &mut Budget::new(1 << 20)).unwrap();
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
            prop_oneof![Just("BEGIN".to_string()),Just(" END ".to_string()),".{0,20}"],0..24
        )
    ) {
        let text = rows.join("\n");
        let selector = registry::LineRange { start:"BEGIN".into(), end:"END".into() };
        let at = |key:&str| rows.iter().enumerate().filter_map(|(i,row)|
            (crate::trim(row) == key).then_some(i)).collect::<Vec<_>>();
        let expected = match (&at("BEGIN")[..], &at("END")[..]) {
            ([i],[j]) if i < j => Some(rows[*i..=*j].join("\n")),
            _ => None,
        };
        prop_assert_eq!(selector.select(&text),expected.as_deref());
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
