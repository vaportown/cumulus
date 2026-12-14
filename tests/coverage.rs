//! Find text that survives an edit after its review moved elsewhere.
use serde_json::{Value, json};
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn run(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_cumulus"))
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap()
}

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args([
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
        ])
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{:?}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn registry(documents: Value) -> Value {
    json!({"version":1, "documents":documents, "claims":{
        "pin":{"statement":"Install the rule","review":"Read the lock","sources":[{"path":"outside","repository":"app"}]},
        "sync":{"statement":"Sync the rule","review":"Read the index","dependsOn":["pin"]}
    }})
}

fn checkout(registry: &Value, docs: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    git(root, &["init", "--quiet", "--template="]);
    fs::write(root.join("cumulus.json"), registry.to_string()).unwrap();
    // No binding, source, or usable ledger. The question is about coverage.
    fs::write(root.join("cumulus.reviews.json"), "not a review").unwrap();
    for (path, text) in docs {
        fs::write(root.join(path), text).unwrap();
    }
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "Base"]);
    dir
}

fn report(dir: &Path) -> Value {
    let result = run(dir, &["coverage", "--since", "HEAD", "--json"]);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let body = String::from_utf8(result.stdout).unwrap();
    assert!(!body.contains("PRIVATE"));
    serde_json::from_str(&body).unwrap()
}

#[test]
fn compare_two_generated_snapshots_without_git_or_a_review_ledger() {
    let previous = tempfile::tempdir().unwrap();
    let current = tempfile::tempdir().unwrap();
    let guide = "Run the check locally before publishing.";
    for (dir, watched) in [(previous.path(), true), (current.path(), false)] {
        let mut plan = registry(json!(["help.txt"]));
        if watched {
            plan["claims"]["pin"]["targets"] = json!([{"path":"help.txt","quote":"Run the check"}]);
        }
        fs::write(dir.join("cumulus.json"), plan.to_string()).unwrap();
        fs::write(dir.join("help.txt"), guide).unwrap();
    }
    let dir = previous.path().to_str().unwrap();
    let call = |args: &[&str]| run(current.path(), args);
    let strict = call(&["coverage", "--against", dir, "--json", "--fail-on-loss"]);
    assert_eq!(strict.status.code(), Some(1));
    let data: Value = serde_json::from_slice(&strict.stdout).unwrap();
    assert_eq!(data["version"], 1);
    assert!(data.get("base").is_none());
    assert_eq!(data["gaps"][0]["previous"]["path"], "help.txt");
    assert_eq!(data["gaps"][0]["words"], 6);
    assert!(!String::from_utf8(strict.stdout).unwrap().contains(dir));
    let text = call(&["coverage", "--against", dir]);
    assert_eq!(text.status.code(), Some(0));
    let text = String::from_utf8(text.stdout).unwrap();
    assert!(text.contains("help.txt:1") && text.contains("previous snapshot"));
    for invalid in [
        vec!["coverage"],
        vec!["coverage", "--against", dir, "--since", "HEAD"],
        vec!["coverage", "--against", "missing"],
    ] {
        let result = call(&invalid);
        assert_eq!(result.status.code(), Some(2));
        assert!(result.stdout.is_empty());
    }
}

#[test]
fn paragraph_split_is_visible_after_the_anchor_has_moved() {
    let old = "<!-- claim[pin] -->\nCopy the index.\nKeep every PRIVATE word attached to the committed lock.\n";
    let dir = checkout(&registry(json!(["*.md"])), &[("guide.md", old)]);
    let root = dir.path();
    assert_eq!(report(root)["gaps"], json!([]));
    let split = old.replace("Keep every", " \nKEEP\nevery");
    fs::write(root.join("guide.md"), &split).unwrap();
    let body = report(root);
    assert_eq!(body["version"], 1);
    assert_eq!(body["windowWords"], 6);
    assert_eq!(body["base"].as_str().unwrap().len(), 40);
    assert_eq!(
        body["gaps"],
        json!([{
            "previous":{"path":"guide.md","startLine":3,"endLine":3},
            "current":{"path":"guide.md","startLine":4,"endLine":5},
            "claims":["pin"],"words":9,"ambiguous":false
        }])
    );
    let strict = run(root, &["coverage", "--since", "HEAD", "--fail-on-loss"]);
    assert_eq!(strict.status.code(), Some(1));
    let text = String::from_utf8(strict.stdout).unwrap();
    assert!(text.contains("guide.md:4") && text.contains("pin") && !text.contains("PRIVATE"));
    fs::write(
        root.join("guide.md"),
        split.replace("KEEP", "<!-- watch[sync] -->\nKEEP"),
    )
    .unwrap();
    assert_eq!(report(root)["gaps"], json!([]));
    assert!(
        run(root, &["coverage", "--since", "HEAD", "--fail-on-loss"])
            .status
            .success()
    );
}

#[test]
fn missing_or_malformed_base_does_not_publish_a_partial_result() {
    let dir = checkout(
        &registry(json!(["guide.md"])),
        &[(
            "guide.md",
            "<!-- claim[pin] -->\nCheck the index with the right commit.\n",
        )],
    );
    let root = dir.path();
    let bad = run(root, &["coverage", "--since", "missing-commit", "--json"]);
    assert_eq!(bad.status.code(), Some(2));
    assert!(bad.stdout.is_empty());
    fs::write(root.join("guide.md"), "<!-- claim[pin] -->\n").unwrap();
    let invalid = run(root, &["coverage", "--since", "HEAD", "--json"]);
    assert_eq!(invalid.status.code(), Some(2));
    assert!(invalid.stdout.is_empty());
}

#[test]
fn duplicate_in_another_manual_cannot_hide_a_gap() {
    let phrase = "Use the selected checkout before replacing its index.";
    let old = format!("<!-- claim[pin] -->\n{phrase}\n");
    let dir = checkout(
        &registry(json!(["*.md"])),
        &[("guide.md", &old), ("reference.md", &old)],
    );
    let root = dir.path();
    fs::write(root.join("guide.md"), phrase).unwrap();
    let gaps = report(root)["gaps"].clone();
    assert_eq!(gaps.as_array().unwrap().len(), 1);
    assert_eq!(gaps[0]["current"]["path"], "guide.md");
    assert_eq!(gaps[0]["previous"]["path"], "guide.md");
    // An unrelated copy is also allowed to appear next to a retained one.
    fs::write(root.join("guide.md"), format!("{old}\n{phrase}\n")).unwrap();
    assert_eq!(report(root)["gaps"], json!([]));
}

#[test]
fn one_covered_copy_is_lost_and_another_is_retained() {
    let text = "Repeat these six words in order.";
    let watched = format!("<!-- watch[pin] -->\n{text}\n");
    let dir = checkout(
        &registry(json!(["guide.md"])),
        &[("guide.md", &format!("{watched}\n{watched}\n{text}"))],
    );
    fs::write(
        dir.path().join("guide.md"),
        format!("{watched}\n{text}\n\n{text}"),
    )
    .unwrap();
    let body = report(dir.path());
    assert_eq!(body["gaps"].as_array().unwrap().len(), 1);
    assert_eq!(body["gaps"][0]["words"], 6);
    assert_eq!(body["gaps"][0]["ambiguous"], true);
    fs::write(dir.path().join("guide.md"), format!("{watched}\n{text}")).unwrap();
    assert_eq!(report(dir.path())["gaps"], json!([]));
}

#[test]
fn a_unique_move_can_preserve_or_drop_the_review() {
    let text = "A reader needs the directory inside the archive.";
    let old = format!("<!-- watch[pin] -->\n{text}\n");
    let dir = checkout(&registry(json!(["*.md"])), &[("old.md", &old)]);
    let root = dir.path();
    git(root, &["mv", "old.md", "current.md"]);
    let same = report(root);
    assert_eq!(same["gaps"], json!([]));
    assert_eq!(same["unregistered"], json!(["old.md"]));
    fs::write(root.join("current.md"), text).unwrap();
    let moved = report(root);
    assert_eq!(moved["gaps"].as_array().unwrap().len(), 1);
    assert_eq!(moved["gaps"][0]["previous"]["path"], "old.md");
    assert_eq!(moved["gaps"][0]["current"]["path"], "current.md");
    // Do not claim to know which of two new copies is the continuation.
    fs::write(root.join("another.md"), text).unwrap();
    git(root, &["add", "another.md"]);
    assert_eq!(report(root)["gaps"], json!([]));
}

#[test]
fn identical_fields_on_the_same_line_do_not_share_ownership() {
    let text = "One PRIVATE cue on the line\nwe are reading.";
    let mut plan = registry(json!(["video.json"]));
    plan["claims"]["pin"]["targets"] = json!([
        {"path":"video.json","pointer":"/left","quote":"One PRIVATE"},
        {"path":"video.json","pointer":"/right","quote":"One PRIVATE"}
    ]);
    let fields = json!({"left":text,"right":text,"third":text}).to_string();
    let dir = checkout(&plan, &[("video.json", &fields)]);
    let root = dir.path();
    assert_eq!(report(root)["gaps"], json!([]));
    plan["claims"]["pin"]["targets"]
        .as_array_mut()
        .unwrap()
        .remove(0);
    fs::write(root.join("cumulus.json"), plan.to_string()).unwrap();
    let result = report(root);
    assert_eq!(result["gaps"].as_array().unwrap().len(), 1);
    let gap = &result["gaps"][0];
    assert_eq!(gap["previous"]["pointer"], "/left");
    assert_eq!(gap["current"]["pointer"], "/left");
    assert_eq!(gap["current"]["endLine"], 1);
    assert_eq!(gap["words"], 9);
    fs::write(
        root.join("video.json"),
        json!({"right":text,"third":text}).to_string(),
    )
    .unwrap();
    assert_eq!(report(root)["gaps"], json!([]));
}

#[test]
fn a_narrowed_quote_can_leave_its_neighbor_uncovered() {
    let mut plan = registry(json!(["guide.md"]));
    plan["claims"]["pin"]["targets"] = json!([{"path":"guide.md","quote":"The index."}]);
    let text = "The index.\nRead every sentence that names a prerequisite.\n";
    let dir = checkout(&plan, &[("guide.md", text)]);
    plan["claims"]["pin"]["targets"][0]["context"] = json!("line");
    fs::write(dir.path().join("cumulus.json"), plan.to_string()).unwrap();
    let gap = &report(dir.path())["gaps"][0];
    assert_eq!(gap["claims"], json!(["pin"]));
    assert_eq!(gap["previous"]["startLine"], 2);
    assert_eq!(gap["current"]["startLine"], 2);
    assert_eq!(gap["words"], 7);
}

#[test]
fn quotes_markers_and_mentions_union_their_owners_once() {
    let mut plan = registry(json!(["guide.md"]));
    let text = "Start with six words then add some more.";
    plan["claims"]["pin"]["targets"] = json!([{"path":"guide.md","quote":"Start with"}]);
    plan["claims"]["sync"]["mentions"] = json!(["add some"]);
    let dir = checkout(
        &plan,
        &[("guide.md", &format!("<!-- claim[pin] -->\n{text}\n"))],
    );
    let root = dir.path();
    fs::write(
        root.join("cumulus.json"),
        registry(json!(["guide.md"])).to_string(),
    )
    .unwrap();
    fs::write(root.join("guide.md"), text).unwrap();
    let body = report(root);
    assert_eq!(body["gaps"].as_array().unwrap().len(), 1);
    assert_eq!(body["gaps"][0]["claims"], json!(["pin", "sync"]));
    assert_eq!(body["gaps"][0]["ambiguous"], false);
}

#[test]
fn whitespace_and_case_fold_but_flags_and_boundaries_matter() {
    let text = "Check Straße with --strict on deployment.";
    let dir = checkout(
        &registry(json!(["guide.md"])),
        &[("guide.md", &format!("<!-- claim[pin] -->\n{text}"))],
    );
    let file = dir.path().join("guide.md");
    fs::write(&file, "Check STRASSE with --strict\u{a0}on\r\ndeployment.").unwrap();
    assert_eq!(report(dir.path())["gaps"][0]["words"], 6);
    for other in [
        "Check Straße with strict on deployment.",
        "Check Straße with\n\n--strict on deployment.",
        "Check Straße with --strict on",
        "",
    ] {
        fs::write(&file, other).unwrap();
        assert_eq!(report(dir.path())["gaps"], json!([]));
    }
}

#[test]
fn changing_line_targets_to_pointers_works_in_both_directions() {
    let words = "A PRIVATE caption can have two spellings.";
    let mut by_line = registry(json!(["scene.json"]));
    by_line["claims"]["pin"]["targets"] = json!([
        {"path":"scene.json","quote":"\"display\":"},
        {"path":"scene.json","quote":"\"say\":"}
    ]);
    let mut by_field = by_line.clone();
    by_field["claims"]["pin"]["targets"] = json!([
        {"path":"scene.json","pointer":"/display","quote":"PRIVATE"},
        {"path":"scene.json","pointer":"/say","quote":"PRIVATE"}
    ]);
    let data = json!({"display":words,"say":words});
    let pretty = serde_json::to_string_pretty(&data).unwrap();
    let compact = data.to_string().replace("caption", r#"capt\u0069on"#);
    for (a, b, was, current) in [
        (&by_line, &by_field, &pretty, &pretty),
        (&by_line, &by_field, &pretty, &compact),
        (&by_field, &by_line, &compact, &pretty),
    ] {
        let dir = checkout(a, &[("scene.json", was)]);
        let root = dir.path();
        fs::write(root.join("scene.json"), current).unwrap();
        fs::write(root.join("cumulus.json"), b.to_string()).unwrap();
        assert_eq!(report(root)["gaps"], json!([]));
        let mut missing = b.clone();
        missing["claims"]["pin"]["targets"]
            .as_array_mut()
            .unwrap()
            .remove(0);
        fs::write(root.join("cumulus.json"), missing.to_string()).unwrap();
        let gaps = report(root)["gaps"].clone();
        assert_eq!(gaps.as_array().unwrap().len(), 1);
        assert_eq!(gaps[0]["previous"]["pointer"], "/display");
        assert_eq!(gaps[0]["current"]["pointer"], "/display");
        assert_eq!(gaps[0]["words"], 7);
    }
}

#[test]
fn a_displaced_field_can_lose_coverage_even_if_its_twin_stays_covered() {
    let words = "A PRIVATE caption can have two spellings.";
    let data = json!([{"display":words,"say":words}]);
    let mut plan = registry(json!(["scene.json"]));
    plan["claims"]["pin"]["targets"] = json!([
        {"path":"scene.json","pointer":"/0/display","quote":"PRIVATE"},
        {"path":"scene.json","pointer":"/0/say","quote":"PRIVATE"}
    ]);
    let dir = checkout(&plan, &[("scene.json", &data.to_string())]);
    let root = dir.path();
    let changed = json!([{},{"say":words,"a/b~":words}]);
    fs::write(
        root.join("scene.json"),
        serde_json::to_string_pretty(&changed).unwrap(),
    )
    .unwrap();
    plan["claims"]["pin"]["targets"] = json!([
        {"path":"scene.json","pointer":"/1/say","quote":"PRIVATE"}
    ]);
    fs::write(root.join("cumulus.json"), plan.to_string()).unwrap();
    let gaps = report(root)["gaps"].clone();
    assert_eq!(gaps.as_array().unwrap().len(), 1);
    assert_eq!(gaps[0]["current"]["pointer"], "/1/a~1b~0");
    assert_eq!(gaps[0]["current"]["startLine"], 5);
    assert_eq!(gaps[0]["words"], 7);
    assert_eq!(gaps[0]["ambiguous"], true);
    let restored = json!([{},{"say":words}]);
    fs::write(root.join("scene.json"), restored.to_string()).unwrap();
    assert_eq!(report(root)["gaps"], json!([]));
}

#[test]
fn the_last_pointer_can_move_or_disappear_in_compact_json() {
    let text = "One PRIVATE cue on the line we are reading.";
    let mut plan = registry(json!(["scene.json"]));
    plan["claims"]["pin"]["targets"] = json!([
        {"path":"scene.json","pointer":"/0","quote":"One PRIVATE"}
    ]);
    let dir = checkout(&plan, &[("scene.json", &json!([text]).to_string())]);
    let root = dir.path();
    plan["claims"]["pin"]["targets"] = json!([]);
    fs::write(root.join("cumulus.json"), plan.to_string()).unwrap();
    fs::write(root.join("scene.json"), json!(["new", text]).to_string()).unwrap();
    let gap = &report(root)["gaps"][0];
    assert_eq!(gap["previous"]["pointer"], "/0");
    assert_eq!(gap["current"]["pointer"], "/1");
    assert_eq!(gap["ambiguous"], false);
    fs::write(root.join("scene.json"), r#"{"label":1,"label":2}"#).unwrap();
    let failed = run(root, &["coverage", "--since", "HEAD", "--json"]);
    assert_eq!(failed.status.code(), Some(2));
    assert!(failed.stdout.is_empty());
}

#[test]
fn whole_commands_and_short_labels_survive_even_below_the_phrase_window() {
    let mut plan = registry(json!(["tasks.tsx", "cue.json"]));
    let program = "// watch[pin]\nvlint map\n\n// watch[sync]\nif (user.ready) launch();\n\n// watch[pin]\n}\n";
    let data = json!({"title":"Ready", "note":"Ready"}).to_string();
    plan["claims"]["sync"]["targets"] =
        json!([{"path":"cue.json","pointer":"/title","quote":"Ready"}]);
    let dir = checkout(&plan, &[("tasks.tsx", program), ("cue.json", &data)]);
    let root = dir.path();
    let text = program
        .replace("// watch[pin]\n", "")
        .replace("// watch[sync]\n", "");
    fs::write(root.join("tasks.tsx"), &text).unwrap();
    fs::write(
        root.join("cumulus.json"),
        registry(json!(["tasks.tsx", "cue.json"])).to_string(),
    )
    .unwrap();
    let gaps = report(root)["gaps"].clone();
    assert_eq!(gaps.as_array().unwrap().len(), 3);
    assert_eq!(gaps[0]["current"]["pointer"], "/title");
    assert_eq!(gaps[0]["words"], 1);
    assert_eq!(gaps[1]["words"], 2);
    assert_eq!(gaps[2]["words"], 3);
    fs::write(
        root.join("tasks.tsx"),
        text.replace("vlint map", "VLINT map")
            .replace("user.ready", "user.hidden"),
    )
    .unwrap();
    assert_eq!(report(root)["gaps"].as_array().unwrap().len(), 1);
}

#[test]
fn short_lines_inside_a_longer_match_produce_one_result() {
    let text = "Read these\nthree lines\nto learn about the guide.\n";
    let dir = checkout(
        &registry(json!(["story.md"])),
        &[("story.md", &format!("<!-- claim[pin] -->\n{text}"))],
    );
    fs::write(dir.path().join("story.md"), text).unwrap();
    let gaps = report(dir.path())["gaps"].clone();
    assert_eq!(gaps.as_array().unwrap().len(), 1);
    assert_eq!(gaps[0]["words"], 9);
}

mod properties {
    use super::registry;
    use cumulus::Project;
    use proptest::prelude::*;
    use serde_json::{Value, json};
    use std::collections::BTreeMap;

    fn memory(name: &str, text: String, plan: Value) -> Project {
        Project::from_files(BTreeMap::from([
            ("cumulus.json".into(), plan.to_string()),
            (name.into(), text),
        ]))
        .unwrap()
    }

    #[test]
    fn literal_and_escaped_separators_keep_a_short_field_whole() {
        for separator in ['\u{85}', '\u{2028}', '\u{2029}'] {
            let field = |escaped: bool, watched: bool, extra: &str| {
                let mut plan = registry(json!(["scene.json"]));
                if watched {
                    plan["claims"]["pin"]["targets"] = json!([
                        {"path":"scene.json","pointer":"/caption","quote":"Do"}
                    ]);
                }
                let text = format!("Do{separator}{extra}not publish.{separator}");
                let raw = json!({"caption":text}).to_string();
                let raw = if escaped {
                    raw.replace(separator, &format!("\\u{:04x}", separator as u32))
                } else {
                    raw
                };
                memory("scene.json", raw, plan)
            };
            for old in [false, true] {
                let previous = field(old, true, "");
                for new in [false, true] {
                    let report = field(new, false, "").coverage_against(&previous).unwrap();
                    assert_eq!(report.gaps.len(), 1, "{separator:?} {old} {new}");
                    let gap = &report.gaps[0];
                    assert_eq!(gap.words, 3);
                    assert_eq!(
                        (gap.previous.start_line, gap.previous.end_line),
                        (1, if old { 1 } else { 2 })
                    );
                    assert_eq!(
                        (gap.current.start_line, gap.current.end_line),
                        (1, if new { 1 } else { 2 })
                    );
                    for control in [field(new, true, ""), field(new, false, " ")] {
                        assert!(control.coverage_against(&previous).unwrap().gaps.is_empty());
                    }
                }
            }
        }
    }

    #[test]
    fn a_trailing_literal_separator_advances_the_next_field_only_once() {
        let mut plan = registry(json!(["scene.json"]));
        plan["claims"]["pin"]["targets"] =
            json!([{"path":"scene.json","pointer":"/next","quote":"Next"}]);
        let raw = "{\"caption\":\"Do\u{85}not publish.\u{2028}\",\"next\":\"Next\"}";
        let old = memory("scene.json", raw.to_owned(), plan);
        let new = memory(
            "scene.json",
            raw.replace('\u{2028}', r"\u2028"),
            registry(json!(["scene.json"])),
        );
        let report = new.coverage_against(&old).unwrap();
        assert_eq!(report.gaps.len(), 1);
        let gap = &report.gaps[0];
        assert_eq!((gap.previous.start_line, gap.current.start_line), (3, 2));
        assert_eq!(gap.current.pointer.as_deref(), Some("/next"));
    }

    fn guide(text: String) -> Project {
        memory("guide.md", text, registry(json!(["guide.md"])))
    }

    fn copies(owned: usize, free: usize, body: &str) -> Project {
        guide(format!(
            "{}{}",
            format!("<!-- watch[pin] -->\n{body}\n\n").repeat(owned),
            format!("{body}\n\n").repeat(free)
        ))
    }

    fn scene(rows: &[(bool, bool, usize)], before: bool, pretty: bool) -> Project {
        let mut plan = registry(json!(["scene.json"]));
        let mut values = vec![];
        let mut targets = vec![];
        for i in 0..rows.len() {
            let idx = if before { i } else { rows.len() - 1 - i };
            let (old, new, len) = rows[idx];
            let text = (0..len)
                .map(|j| format!("PRIVATE_{idx}_{j}"))
                .collect::<Vec<_>>()
                .join(["\n", "\u{85}", "\u{2028}", "\u{2029}"][idx % 4]);
            values.push(json!({"a/b~":text}));
            if if before { old } else { new } {
                targets.push(json!({"path":"scene.json","pointer":format!("/{i}/a~1b~0"),"quote":format!("PRIVATE_{idx}_0")}));
            }
        }
        plan["claims"]["pin"]["targets"] = json!(targets);
        let file = if pretty {
            serde_json::to_string_pretty(&values).unwrap()
        } else {
            serde_json::to_string(&values)
                .unwrap()
                .replace("PRIVATE", r"P\u0052IVATE")
                .replace('\u{85}', r"\u0085")
                .replace('\u{2028}', r"\u2028")
                .replace('\u{2029}', r"\u2029")
        };
        memory("scene.json", file, plan)
    }

    proptest! {
        #[test]
        fn repeated_passages_match_an_independent_cancellation_model(
            old in 0usize..6, free in 0usize..6, new in 0usize..6, left in 0usize..6, width in 1usize..20
        ) {
            let phrase = (0..width)
                .map(|i| format!("part_{i}"))
                .collect::<Vec<_>>()
                .join(" ");
            let was = copies(old, free, &phrase);
            let current = copies(new, left, &phrase);
            let report = current.coverage_against(&was).unwrap();
            let removed = (new..old).count();
            let added = (free..left).count();
            let expected = (0..removed).zip(0..added).count();
            prop_assert_eq!(report.gaps.len(), expected);
            prop_assert!(report.base.is_none());
            for gap in report.gaps {
                prop_assert_eq!(gap.words, width);
                prop_assert_eq!(gap.ambiguous, old > 1 || left > 1);
                prop_assert_eq!(gap.claims, ["pin"]);
            }
        }

        #[test]
        fn moving_fields_and_reencoding_their_strings_preserves_the_exact_missing_set(
            rows in prop::collection::vec((any::<bool>(),any::<bool>(),1usize..15),1..10), pretty in any::<bool>()
        ) {
            let was = scene(&rows, true, pretty);
            let current = scene(&rows, false, !pretty);
            let report = current.coverage_against(&was).unwrap();
            prop_assert!(!serde_json::to_string(&report).unwrap().contains("PRIVATE"));
            let expected: BTreeMap<_, _> = rows
                .iter()
                .enumerate()
                .filter(|(_, r)| r.0 && !r.1)
                .map(|(i, r)| {
                    (
                        format!("/{i}/a~1b~0"),
                        (format!("/{}/a~1b~0", rows.len() - i - 1), r.2),
                    )
                })
                .collect();
            prop_assert_eq!(report.gaps.len(), expected.len());
            let actual: BTreeMap<_, _> = report
                .gaps
                .into_iter()
                .map(|g| {
                    (
                        g.previous.pointer.unwrap(),
                        (g.current.pointer.unwrap(), g.words),
                    )
                })
                .collect();
            prop_assert_eq!(actual, expected);
        }

        #[test]
        fn a_complete_reflow_survives_claim_transfers_and_only_reports_the_unowned_text(
            count in 6usize..46, wrap in 1usize..9, with_owner in any::<bool>(), separators in prop::sample::select(vec!["\r","\r\n","\n","\u{2028}"])
        ) {
            let words = (0..count)
                .map(|i| format!("Straße_{i}"))
                .collect::<Vec<_>>();
            let was = guide(format!("<!-- claim[pin] -->\n{}", words.join(" ")));
            let prefix = if with_owner {
                "<!-- watch[sync] -->\n"
            } else {
                ""
            };
            let text = words
                .chunks(wrap)
                .map(|c| c.join("\t").to_uppercase())
                .collect::<Vec<_>>()
                .join(separators);
            let current = guide(format!("{prefix}{text}"));
            let report = current.coverage_against(&was).unwrap();
            prop_assert_eq!(report.gaps.len(), usize::from(!with_owner));
            if let Some(gap) = report.gaps.first() {
                prop_assert_eq!(gap.words, count);
                prop_assert_eq!(gap.current.start_line, 1);
                prop_assert_eq!(gap.current.end_line, count.div_ceil(wrap));
            }
        }

        #[test]
        fn unchanged_unicode_input_is_quiet(
            rows in prop::collection::vec("[\\p{L}\\p{N}\\p{P} /~\\t]{0,50}",0..10)
        ) {
            let text = format!("<!-- claim[pin] -->\nS.\n{}", rows.join("\n"));
            let was = guide(text);
            let report = was.coverage_against(&was).unwrap();
            prop_assert!(report.gaps.is_empty());
        }
    }
}

#[test]
fn a_short_restriction_split_from_an_owned_paragraph_is_visible() {
    use cumulus::Project;
    use std::collections::BTreeMap;
    let snapshot = |s: &str| {
        Project::from_files(BTreeMap::from([
            (
                "cumulus.json".to_string(),
                registry(json!(["guide.md"])).to_string(),
            ),
            ("guide.md".to_string(), s.to_owned()),
        ]))
        .unwrap()
    };
    let text = "<!-- claim[pin] -->\nDownload the installer only on Linux.";
    let previous = snapshot(text);
    let split = text.replace(" only", "\n\nonly");
    let gaps = snapshot(&split).coverage_against(&previous).unwrap().gaps;
    assert_eq!(gaps.len(), 1);
    assert_eq!(gaps[0].previous.start_line, 2);
    assert_eq!(gaps[0].current.start_line, 4);
    assert_eq!(gaps[0].words, 3);
    let prefix = "Download the installer\n\n<!-- claim[pin] -->\nonly on Linux.";
    assert_eq!(
        snapshot(prefix).coverage_against(&previous).unwrap().gaps[0]
            .current
            .start_line,
        1
    );
    for control in [
        split.replace("Linux.", "macOS."),
        split.replace("only", "<!-- watch[sync] -->\nonly"),
        format!("{text}\n\n{split}"),
    ] {
        assert!(
            snapshot(&control)
                .coverage_against(&previous)
                .unwrap()
                .gaps
                .is_empty()
        );
    }
}

#[test]
fn markdown_separators_and_alignment_tags_do_not_link_two_claims() {
    let text = "| :--- | ---: | --- |\n<p align=\"center\">\n</p>\n";
    let table = "| Linux | Download | Requires x86-64 |\n";
    let plain = format!("{text}{table}");
    let old = format!("<!-- watch[pin] -->\n{plain}");
    let dir = checkout(&registry(json!(["guide.md"])), &[("guide.md", &old)]);
    fs::write(dir.path().join("guide.md"), &plain).unwrap();
    let gaps = report(dir.path())["gaps"].clone();
    assert_eq!(gaps.as_array().unwrap().len(), 1);
    assert_eq!(gaps[0]["current"]["startLine"], 4);
    assert_eq!(gaps[0]["words"], 8);
}

#[test]
fn escaped_and_literal_json_separators_have_physical_coordinates() {
    let mut plan = registry(json!(["script.json"]));
    plan["claims"]["pin"]["targets"] = json!([
        {"path":"script.json","pointer":"/title","quote":"Last"},
        {"path":"script.json","pointer":"/caption","quote":"Read"}
    ]);
    let data = "{\r\n\"title\":\"The first three\u{2028}Last three words\",\r\n\"caption\":\"Read this now\\nfrom the start\"}";
    let dir = checkout(&plan, &[("script.json", data)]);
    fs::write(
        dir.path().join("cumulus.json"),
        registry(json!(["script.json"])).to_string(),
    )
    .unwrap();
    let gaps = report(dir.path())["gaps"].clone();
    assert_eq!(gaps.as_array().unwrap().len(), 2);
    assert_eq!(gaps[0]["current"]["startLine"], 2);
    assert_eq!(gaps[0]["current"]["endLine"], 3);
    assert_eq!(gaps[1]["current"]["startLine"], 4);
    assert_eq!(gaps[1]["current"]["endLine"], 4);
}

#[test]
fn the_readme_edit_finds_the_old_instruction_even_after_a_new_review() {
    let readme = include_str!("../README.md");
    let (start, edit) = readme
        .split_once("## Find a passage that lost its marker")
        .unwrap();
    let block = |text: &'static str, language: &str, n: usize| {
        text.split(&format!("```{language}\n"))
            .nth(n + 1)
            .unwrap()
            .split_once("```")
            .unwrap()
            .0
    };
    let plan: Value = serde_json::from_str(block(start, "json", 1)).unwrap();
    let dir = checkout(
        &plan,
        &[
            ("README.md", block(start, "md", 0)),
            ("install.md", block(start, "md", 1)),
            ("platforms.json", block(start, "json", 0)),
        ],
    );
    let root = dir.path();
    let sample = block(edit, "md", 0);
    fs::write(root.join("install.md"), sample).unwrap();
    fs::write(root.join("cumulus.reviews.json"), "{}").unwrap();
    let record = run(
        root,
        &[
            "record",
            "cli.platforms",
            "supported",
            "--evidence",
            "Fixture review against the unchanged list of operating systems.",
        ],
    );
    assert!(
        record.status.success(),
        "{}",
        String::from_utf8_lossy(&record.stderr)
    );
    fs::write(root.join("cumulus.reviews.json"), record.stdout).unwrap();
    assert!(run(root, &["check", "--require-reviews"]).status.success());
    assert_eq!(block(edit, "sh", 0), "cumulus coverage --since HEAD\n");
    let result = run(root, &["coverage", "--since", "HEAD"]);
    assert!(result.status.success());
    assert!(result.stdout.starts_with(block(edit, "text", 0).as_bytes()));
    fs::write(
        root.join("install.md"),
        sample.replace("platform.\n\n", "platform.\n"),
    )
    .unwrap();
    assert_eq!(report(root)["gaps"], json!([]));

    let (_, heading) = edit.split_once("### Find a claim in a heading").unwrap();
    let original = block(start, "md", 1);
    let linux = original.replace("# Install", "# Install on Linux");
    let file = root.join("install.md");
    fs::write(&file, &linux).unwrap();
    let cmp = ["coverage", "--since", "HEAD", "--candidates"];
    assert_eq!(
        block(heading, "sh", 0).trim(),
        format!("cumulus {}", cmp.join(" "))
    );
    let result = run(root, &cmp);
    assert!(result.status.success());
    assert!(
        result
            .stdout
            .starts_with(block(heading, "text", 0).as_bytes())
    );
    let watch = format!("<!-- watch[cli.platforms] -->\n{linux}");
    fs::write(&file, &watch).unwrap();
    let result = run(root, &cmp);
    assert!(result.status.success());
    assert!(
        !String::from_utf8(result.stdout)
            .unwrap()
            .contains("candidate")
    );
    let (before, after) = block(heading, "sh", 1)
        .trim()
        .strip_prefix("cumulus probe install.md --before '")
        .unwrap()
        .strip_suffix('\'')
        .unwrap()
        .split_once("' --after '")
        .unwrap();
    assert_eq!(
        (before, after),
        ("# Install on Linux", "# Install on Windows")
    );
    let revised = run(
        root,
        &["probe", "install.md", "--before", before, "--after", after],
    );
    assert!(revised.status.success());
    assert_eq!(
        String::from_utf8(revised.stdout).unwrap().trim(),
        "document  cli.platforms"
    );
    assert_eq!(fs::read_to_string(&file).unwrap(), watch);

    // The old negative control has become a promise. Exercise both sides of
    // the change using the four cases from the tutorial.
    let mut suite: Value = serde_json::from_str(block(start, "json", 2)).unwrap();
    let passages: Value = serde_json::from_str(block(start, "json", 3)).unwrap();
    suite["cases"]
        .as_object_mut()
        .unwrap()
        .extend(passages.as_object().unwrap().clone());
    let cases = root.join("cumulus.tests.json");
    let check_cases = |expected: i32, detail: &str| {
        let out = run(root, &["test"]);
        let text = String::from_utf8(out.stdout).unwrap();
        assert_eq!(out.status.code(), Some(expected), "{text}");
        assert!(text.contains(detail), "{text}");
        if expected == 1 {
            assert!(
                text.contains("rename-heading") && text.contains("3 of 4 cases passed"),
                "{text}"
            );
        }
    };
    fs::write(&cases, suite.to_string()).unwrap();
    check_cases(1, "unexpected cli.platforms");
    let case = &mut suite["cases"]["rename-heading"];
    case["before"] = json!(before);
    case["after"] = json!(after);
    case["expect"] = json!(["cli.platforms"]);
    fs::write(&cases, suite.to_string()).unwrap();
    check_cases(0, "4 of 4 cases passed");
    fs::write(&file, &linux).unwrap();
    check_cases(1, "missed cli.platforms");

    // Keep the old term in Git only. The unmarked rewrite gives no gap.
    fs::write(&file, &linux).unwrap();
    git(root, &["add", "install.md"]);
    git(root, &["commit", "-qm", "Add a platform to the heading"]);
    fs::write(
        &file,
        linux.replace("# Install on Linux", "# Install on Windows"),
    )
    .unwrap();
    let result = run(
        root,
        &[
            "coverage",
            "--since",
            "HEAD",
            "--candidates",
            "--fail-on-loss",
            "--json",
        ],
    );
    assert!(result.status.success());
    let data: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(data["gaps"], json!([]));
    assert_eq!(
        data["candidates"],
        json!([{"path":"install.md","change":"removed","previousLines":[1],"currentLines":[],"matches":["cli.platforms"],"count":1}])
    );

    fs::write(&file, original).unwrap();
    git(root, &["add", "install.md"]);
    git(
        root,
        &[
            "commit",
            "-qm",
            "Restore the generic heading for the move example",
        ],
    );

    let (_, tutorial) = edit.split_once("### Check a whole file move").unwrap();
    let mut plan = plan;
    plan["documents"] = json!(["*.md"]);
    fs::write(root.join("install.md"), block(start, "md", 1)).unwrap();
    fs::write(root.join("cumulus.json"), plan.to_string()).unwrap();
    let (mv, comparison) = block(tutorial, "sh", 0)
        .trim_end()
        .split_once('\n')
        .unwrap();
    assert_eq!(mv, "git mv install.md install.txt");
    git(root, &["mv", "install.md", "install.txt"]);
    let command = ["coverage", "--since", "HEAD", "--fail-on-exclusion"];
    assert_eq!(comparison, format!("cumulus {}", command.join(" ")));
    let result = run(root, &command);
    assert_eq!(result.status.code(), Some(1));
    assert!(
        result
            .stdout
            .starts_with(block(tutorial, "text", 0).as_bytes())
    );
    plan["documents"] = json!(["*.md", "install.txt"]);
    fs::write(root.join("cumulus.json"), plan.to_string()).unwrap();
    assert!(run(root, &command).status.success());
    assert_eq!(report(root)["exclusions"], json!([]));
}

#[test]
fn symbol_runs_only_count_when_they_contain_a_word_or_number() {
    let separators = "- ** || : | + ->\n";
    let number = "2 ** || : | + ->\n";
    let dir = checkout(
        &registry(json!(["note.md"])),
        &[(
            "note.md",
            &format!("<!-- watch[pin] -->\n{separators}\n<!-- watch[pin] -->\n{number}"),
        )],
    );
    fs::write(
        dir.path().join("note.md"),
        format!("{separators}\n{number}"),
    )
    .unwrap();
    let gaps = report(dir.path())["gaps"].clone();
    assert_eq!(gaps.as_array().unwrap().len(), 1);
    assert_eq!(gaps[0]["current"]["startLine"], 3);
}

fn guarded(root: &Path, want: i32) -> Value {
    let out = run(
        root,
        &[
            "coverage",
            "--since",
            "HEAD",
            "--json",
            "--fail-on-exclusion",
        ],
    );
    assert_eq!(
        out.status.code(),
        Some(want),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let json: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(json, report(root));
    assert_eq!(json["gaps"], json!([]));
    json
}

#[test]
fn git_exclusions_distinguish_a_move_from_deletion_and_scope_changes() {
    let plan = registry(json!(["*.md"]));
    let guide = "<!-- claim[pin] -->\nPRIVATE. Download the Linux build.\n";
    let dir = checkout(
        &plan,
        &[("old name.md", guide), ("keep.md", "The introduction.\n")],
    );
    let root = dir.path();
    assert_eq!(guarded(root, 0)["exclusions"], json!([]));
    fs::write(
        root.join("cumulus.json"),
        registry(json!(["keep.md"])).to_string(),
    )
    .unwrap();
    let outside = guarded(root, 1);
    assert_eq!(
        outside["exclusions"],
        json!([{"previous":"old name.md","current":"old name.md"}])
    );
    fs::write(root.join("cumulus.json"), plan.to_string()).unwrap();
    git(root, &["mv", "old name.md", "covered.md"]);
    let inside = guarded(root, 0);
    assert_eq!(inside["unregistered"], json!(["old name.md"]));
    assert_eq!(inside["exclusions"], json!([]));
    git(root, &["mv", "covered.md", "new name.txt"]);
    let outside = guarded(root, 1);
    assert_eq!(
        outside["exclusions"],
        json!([{"previous":"old name.md","current":"new name.txt"}])
    );
    // No implicit change to the passage gate or to an advisory report.
    let advisory = run(root, &["coverage", "--since", "HEAD", "--fail-on-loss"]);
    assert!(advisory.status.success());
    let text = String::from_utf8(advisory.stdout).unwrap();
    assert!(text.contains("old name.md") && text.contains("new name.txt"));
    assert_eq!(text.matches("old name.md").count(), 1);
    assert!(text.contains("1 excluded document, 0 possible gaps"));
    assert!(!text.contains("PRIVATE"));
    // Never read a destination through the worktree to classify a staged move.
    fs::write(root.join("new name.txt"), [0xff, 0xfe]).unwrap();
    assert_eq!(guarded(root, 1), outside);
    git(root, &["add", "new name.txt"]);
    assert_eq!(guarded(root, 0)["exclusions"], json!([]));
    git(root, &["rm", "-q", "--cached", "new name.txt"]);
    assert_eq!(guarded(root, 0)["exclusions"], json!([]));
}

#[test]
fn intent_to_add_neither_invents_nor_hides_a_move() {
    let plan = registry(json!(["*.md"]));
    for moved in [false, true] {
        let dir = checkout(&plan, &[("a.md", ""), ("keep.md", "Keep this page.")]);
        let root = dir.path();
        fs::write(root.join("draft.txt"), "Unrelated work").unwrap();
        git(root, &["add", "-N", "draft.txt"]);
        if moved {
            git(root, &["mv", "a.md", "a.txt"]);
            assert_eq!(
                guarded(root, 1)["exclusions"],
                json!([{"previous":"a.md", "current":"a.txt"}])
            );
        } else {
            git(root, &["rm", "-q", "a.md"]);
            assert_eq!(guarded(root, 0)["exclusions"], json!([]));
        }
    }
}

#[test]
fn incomplete_coverage_output_is_an_error_even_with_findings() {
    let dir = checkout(
        &registry(json!(["*.md"])),
        &[("a.md", "Moved."), ("keep.md", "Keep this page.")],
    );
    let root = dir.path();
    git(root, &["mv", "a.md", "a.txt"]);
    assert_eq!(guarded(root, 1)["exclusions"][0]["current"], "a.txt");
    for json in [true, false] {
        for guard in [true, false] {
            let (read, write) = std::io::pipe().unwrap();
            drop(read);
            let mut command = Command::new(env!("CARGO_BIN_EXE_cumulus"));
            command.args(["coverage", "--since", "HEAD"]);
            if json {
                command.arg("--json");
            }
            if guard {
                command.arg("--fail-on-exclusion");
            }
            let result = command
                .current_dir(root)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .stdout(write)
                .output()
                .unwrap();
            assert_eq!(result.status.code(), Some(2), "json={json}, guard={guard}");
            assert!(!result.stderr.is_empty());
        }
    }
}

#[test]
fn identical_git_blobs_need_an_unambiguous_pair_across_the_entire_diff() {
    let dir = checkout(
        &registry(json!(["*.md"])),
        &[
            ("a.md", "Same.\n"),
            ("b.txt", "Same.\n"),
            ("keep.md", "Keep.\n"),
        ],
    );
    let root = dir.path();
    git(root, &["mv", "a.md", "alias.txt"]);
    assert_eq!(
        guarded(root, 1)["exclusions"],
        json!([{"previous":"a.md","current":"alias.txt"}])
    );
    fs::write(root.join("copy.md"), "Same.\n").unwrap();
    git(root, &["add", "copy.md"]);
    assert_eq!(guarded(root, 0)["exclusions"], json!([]));
    git(root, &["rm", "-q", "--cached", "copy.md"]);
    git(root, &["rm", "-q", "--cached", "b.txt"]);
    assert_eq!(guarded(root, 0)["exclusions"], json!([]));
}

#[test]
fn snapshots_cannot_enforce_a_git_index_and_summaries_count_one_document() {
    let plan = registry(json!(["one.md"]));
    let dir = checkout(&plan, &[("one.md", "<!-- claim[pin] -->\nDownload.\n")]);
    let root = dir.path();
    let args = [
        "coverage",
        "--against",
        ".",
        "--fail-on-exclusion",
        "--json",
    ];
    let result = run(root, &args);
    assert_eq!(result.status.code(), Some(2));
    assert!(result.stdout.is_empty());
    fs::write(root.join("one.md"), "Download.\n").unwrap();
    let out = run(
        root,
        &["coverage", "--since", "HEAD", "--fail-on-exclusion"],
    );
    assert!(out.status.success());
    assert!(
        String::from_utf8(out.stdout)
            .unwrap()
            .contains("1 possible gap in 1 document since ")
    );
    let both = run(
        root,
        &[
            "coverage",
            "--since",
            "HEAD",
            "--fail-on-exclusion",
            "--fail-on-loss",
        ],
    );
    assert_eq!(both.status.code(), Some(1));
}

#[cfg(unix)]
#[test]
fn unrelated_non_utf8_names_do_not_break_explicit_coverage_or_hide_a_match() {
    use std::os::unix::ffi::OsStringExt;
    let dir = checkout(
        &registry(json!(["keep.md", "source.md"])),
        &[("keep.md", "Keep."), ("source.md", "Installer.")],
    );
    let root = dir.path();
    fs::write(
        root.join("cumulus.json"),
        registry(json!(["keep.md"])).to_string(),
    )
    .unwrap();
    git(root, &["mv", "source.md", "destination.txt"]);
    // Raw names can occur even on a machine that cannot create such a file.
    // Write to the disposable index only.
    let add = |blob: &str, name: &[u8]| {
        let mut record = format!("100644,{blob},").into_bytes();
        record.extend_from_slice(name);
        let status = Command::new("git")
            .args([
                "-c",
                "core.precomposeUnicode=false",
                "update-index",
                "--add",
                "--cacheinfo",
            ])
            .arg(std::ffi::OsString::from_vec(record))
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .current_dir(root)
            .status()
            .unwrap();
        assert!(status.success());
    };
    let blob = |source: &str| {
        let result = Command::new("git")
            .args(["rev-parse", source])
            .current_dir(root)
            .output()
            .unwrap();
        assert!(result.status.success());
        String::from_utf8(result.stdout).unwrap().trim().to_owned()
    };
    add(&blob("HEAD:keep.md"), b"unrelated-\xff");
    assert_eq!(
        guarded(root, 1)["exclusions"][0]["current"],
        "destination.txt"
    );
    // Count even a nonrepresentable path when deciding whether a match is unique.
    add(&blob("HEAD:source.md"), b"duplicate-\xfe");
    assert_eq!(guarded(root, 0)["exclusions"], json!([]));
    git(root, &["rm", "--cached", "-q", "destination.txt"]);
    let invalid = run(
        root,
        &[
            "coverage",
            "--since",
            "HEAD",
            "--json",
            "--fail-on-exclusion",
        ],
    );
    assert_eq!(invalid.status.code(), Some(2));
    assert!(invalid.stdout.is_empty());
}

#[test]
fn an_index_only_move_keeps_controls_out_of_human_output() {
    let dir = checkout(
        &registry(json!(["*.md"])),
        &[("keep.md", "Keep."), ("source.md", "PRIVATE")],
    );
    let root = dir.path();
    let dst = "hidden\tcolor-\u{1b}[0m\u{202e}\n.txt";
    git(root, &["mv", "source.md", dst]);
    let expected = guarded(root, 1);
    assert_eq!(expected["exclusions"][0]["current"], dst);
    let out = run(root, &["coverage", "--since", "HEAD"]);
    let shown = String::from_utf8(out.stdout).unwrap();
    assert_eq!(shown.lines().count(), 2);
    assert!(!shown.contains(['\t', '\u{1b}', '\u{202e}']));
    let hostile = Command::new(env!("CARGO_BIN_EXE_cumulus"))
        .current_dir(root)
        .args([
            "coverage",
            "--since",
            "HEAD",
            "--json",
            "--fail-on-exclusion",
        ])
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_DIR", root.join("other"))
        .env("GIT_INDEX_FILE", root.join("other.index"))
        .output()
        .unwrap();
    assert_eq!(hostile.status.code(), Some(1));
    assert_eq!(
        serde_json::from_slice::<Value>(&hostile.stdout).unwrap(),
        expected
    );
}
