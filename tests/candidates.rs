//! Compare candidate terms on both sides of an edit, including the side
//! that disappeared. No source bindings or ledger should be needed.
use serde_json::{Value, json};
use std::{fs, path::Path, process::Command};

fn files(dir: &Path, data: &Value, text: &str) {
    fs::write(dir.join("cumulus.json"), data.to_string()).unwrap();
    fs::write(dir.join("guide.md"), text).unwrap();
}

fn registry() -> Value {
    json!({"version":1,"documents":["guide.md"],"claims":{
        "batch":{"statement":"Collect in input order","review":"Try two orders",
                 "sources":[{"repository":"product","path":"example.js"}],"terms":["input order","batch"]},
        "guide":{"statement":"One guide","review":"Read it","dependsOn":["batch"]}
    }})
}

#[test]
fn after_a_rewrite_the_original_term_can_be_the_only_lead() {
    let old = tempfile::tempdir().unwrap();
    let new = tempfile::tempdir().unwrap();
    let mut plan = registry();
    files(
        old.path(),
        &plan,
        "## PRIVATE input order\n\n<!-- watch[batch] -->\nWait for completion.\n",
    );
    plan["claims"]["batch"]["terms"] = json!(["unrelated"]);
    files(
        new.path(),
        &plan,
        "## PRIVATE reply order\n\n<!-- watch[batch] -->\nWait for completion.\n",
    );
    let compare = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_cumulus"))
            .args([
                "coverage",
                "--against",
                old.path().to_str().unwrap(),
                "--fail-on-loss",
            ])
            .args(args)
            .current_dir(new.path())
            .output()
            .unwrap()
    };
    let ordinary: Value = serde_json::from_slice(&compare(&["--json"]).stdout).unwrap();
    assert!(ordinary.get("candidates").is_none());
    let previous = cumulus::Project::open(old.path())
        .unwrap()
        .coverage_candidates(true);
    let current = cumulus::Project::open(new.path()).unwrap();
    assert!(
        current
            .coverage_against(&previous)
            .unwrap()
            .candidates
            .is_none()
    );
    let result = compare(&["--candidates", "--json"]);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let body = String::from_utf8(result.stdout).unwrap();
    assert!(!body.contains("PRIVATE") && !body.contains("input order"));
    let mut data: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(
        data.as_object_mut().unwrap().remove("candidates").unwrap(),
        json!([{"path":"guide.md","matches":["batch"],"change":"removed","count":1,"previousLines":[1],"currentLines":[]}])
    );
    assert_eq!(data, ordinary);
    let text = String::from_utf8(compare(&["--candidates"]).stdout).unwrap();
    assert!(
        text.contains("guide.md")
            && text.contains("batch")
            && text.contains("previous")
            && !text.contains("PRIVATE")
    );
}

#[test]
fn moving_a_marker_onto_the_heading_clears_the_lead() {
    let old = tempfile::tempdir().unwrap();
    let new = tempfile::tempdir().unwrap();
    let plan = registry();
    files(old.path(), &plan, "## Input order\n");
    files(new.path(), &plan, "<!-- watch[guide] -->\n## Input order\n");
    let run = |current: &Path, previous: &Path| {
        let result = Command::new(env!("CARGO_BIN_EXE_cumulus"))
            .args([
                "coverage",
                "--against",
                previous.to_str().unwrap(),
                "--candidates",
                "--json",
            ])
            .current_dir(current)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        serde_json::from_slice::<Value>(&result.stdout).unwrap()
    };
    let changed = run(new.path(), old.path());
    assert_eq!(changed["gaps"], json!([]));
    assert_eq!(changed["candidates"], json!([]));
    let reversed = run(old.path(), new.path());
    assert_eq!(reversed["gaps"].as_array().unwrap().len(), 1);
    assert_eq!(reversed["candidates"], json!([]));
}

fn memory(path: &str, body: String, mut plan: Value) -> cumulus::Project {
    plan["documents"] = json!([path]);
    cumulus::Project::from_files(std::collections::BTreeMap::from([
        ("cumulus.json".into(), plan.to_string()),
        (path.into(), body),
    ]))
    .unwrap()
}

#[test]
fn matching_lines_can_be_inside_another_claim_or_a_different_field() {
    let mut rules = registry();
    rules["claims"]["guide"]["terms"] = json!(["ORDER", "straße"]);
    let text = "Batch results stay in input order.";
    let old = memory("guide.md", "Initial.\n".to_owned(), rules.clone());
    let report = memory(
        "guide.md",
        format!("<!-- watch[batch] -->\nInitial.\n{text}\n\n{text}\nSTRASSE\n"),
        rules.clone(),
    )
    .coverage_candidates(true)
    .coverage_against(&old)
    .unwrap();
    let hints = report.candidates.unwrap();
    assert_eq!(hints.len(), 2);
    assert_eq!(
        (
            hints[0].current_lines.as_slice(),
            hints[0].matches.as_slice()
        ),
        (&[5][..], &["batch".to_string(), "guide".to_string()][..])
    );
    assert_eq!(hints[1].current_lines, [6]);
    assert_eq!(hints[1].matches, ["guide"]);
    rules["claims"]["batch"]["targets"] =
        json!([{"path":"scene.json","pointer":"/speak","quote":"Batch"}]);
    let scene = |line: &str| {
        memory(
            "scene.json",
            json!({"speak":text,"title/cue~":line}).to_string(),
            rules.clone(),
        )
    };
    let hints = scene(text)
        .coverage_candidates(true)
        .coverage_against(&scene("Other"))
        .unwrap()
        .candidates
        .unwrap();
    assert_eq!(hints.len(), 1);
    assert_eq!(hints[0].pointer.as_deref(), Some("/title~1cue~0"));
    assert_eq!(hints[0].current_lines, [1]);
    assert_eq!(hints[0].matches, ["batch", "guide"]);
}

#[test]
fn a_term_after_six_words_or_a_literal_line_break_survives_json_decoding() {
    for separator in ['\u{85}', '\u{2028}', '\u{2029}'] {
        let scene = |term: &str, escaped: bool, selected: bool| {
            let contents = format!("One two three four five six seven{separator}{term}");
            let raw = json!([contents]).to_string();
            let mut plan = registry();
            if selected {
                plan["claims"]["guide"]["targets"] =
                    json!([{"path":"scene.json","pointer":"/0","quote":"One"}]);
            }
            memory(
                "scene.json",
                if escaped {
                    raw.replace(separator, &format!("\\u{:04x}", separator as u32))
                } else {
                    raw
                },
                plan,
            )
        };
        for escaped in [false, true] {
            let from = scene("input order", escaped, false);
            let to = scene("arrival order", !escaped, false);
            let hints = to
                .coverage_candidates(true)
                .coverage_against(&from)
                .unwrap()
                .candidates
                .unwrap();
            assert_eq!(hints.len(), 1);
            assert_eq!(hints[0].pointer.as_deref(), Some("/0"));
            assert_eq!(hints[0].previous_lines, [1]);
            for selected in [true, false] {
                let same = scene("input order", !escaped, selected)
                    .coverage_candidates(true)
                    .coverage_against(&from)
                    .unwrap();
                assert_eq!(same.candidates.unwrap().len(), 0);
            }
        }
    }
}

#[test]
fn wrapped_flags_keep_their_spaces_when_searching() {
    let guide = |line: &str| {
        let mut plan = registry();
        plan["claims"]["batch"]["terms"] = json!([" --fail-on-loss", "cargo "]);
        memory(
            "guide.md",
            format!("Run this command:\n\ncumulus coverage --since HEAD \\\n{line}\n"),
            plan,
        )
    };
    for flag in ["  --fail-on-loss", "cargo  "] {
        let original = guide(flag);
        let changed = guide("  --json").coverage_candidates(true);
        let found = changed
            .coverage_against(&original)
            .unwrap()
            .candidates
            .unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].previous_lines, [4]);
        let aligned = guide(&format!("  {flag}  ")).coverage_candidates(true);
        assert!(
            aligned
                .coverage_against(&original)
                .unwrap()
                .candidates
                .unwrap()
                .is_empty()
        );
    }
}

#[test]
fn a_selector_inside_a_cue_does_not_rewrite_its_text() {
    for sep in ['\u{85}', '\u{2028}', '\u{2029}'] {
        let cue = |words: &str, quote: Option<&str>| {
            let mut plan = registry();
            plan["claims"]["guide"]["terms"] = json!(["hello"]);
            if let Some(quote) = quote {
                plan["claims"]["guide"]["targets"] =
                    json!([{"path":"scene.json","context":"line","quote":quote}]);
            }
            memory("scene.json", json!({"cue":words}).to_string(), plan)
        };
        let text = format!("hello{sep}Batch");
        let empty = cue("Other", None);
        for (owner, expected) in [
            (None, vec!["batch", "guide"]),
            (Some("hello"), vec!["batch"]),
            (Some("Batch"), vec!["guide"]),
        ] {
            let project = cue(&text, owner).coverage_candidates(true);
            for prior in [None, Some("hello"), Some("Batch")] {
                let same = project.coverage_against(&cue(&text, prior)).unwrap();
                assert_eq!(same.candidates.unwrap(), [], "from {prior:?} to {owner:?}");
            }
            let result = project
                .coverage_against(&empty)
                .unwrap()
                .candidates
                .unwrap();
            assert_eq!(result.len(), 1);
            assert_eq!(result[0].matches, expected);
            assert_eq!(result[0].current_lines, [1]);
            assert_eq!(result[0].pointer.as_deref(), Some("/cue"));
        }
        let phrase = format!("hello{sep}input order{sep}Batch");
        let split = cue(&phrase, Some("input order")).coverage_candidates(true);
        let found = split.coverage_against(&empty).unwrap().candidates.unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].matches, ["batch", "guide"]);
        let covered = cue(&format!("hello{sep}No hit"), Some("hello")).coverage_candidates(true);
        assert!(
            covered
                .coverage_against(&empty)
                .unwrap()
                .candidates
                .unwrap()
                .is_empty()
        );
    }
}

#[test]
fn registering_a_document_is_separate_from_a_change_to_its_text() {
    let snapshot = |name| memory(name, "Input order".into(), registry());
    let report = snapshot("new.md")
        .coverage_candidates(true)
        .coverage_against(&snapshot("old.md"))
        .unwrap();
    assert_eq!(report.unregistered, ["old.md"]);
    let hints = report.candidates.unwrap();
    assert_eq!(hints.len(), 2);
    assert_eq!(hints[0].change, cumulus::CandidateChange::Registered);
    assert_eq!(hints[1].change, cumulus::CandidateChange::Unregistered);
}

#[test]
fn registry_order_cannot_create_a_candidate() {
    let mut plan = registry();
    plan["claims"]["guide"]["terms"] = json!(["order"]);
    let text = "Batch input order";
    let before = memory("guide.md", text.into(), plan.clone());
    let entry = plan["claims"]
        .as_object_mut()
        .unwrap()
        .shift_remove("batch")
        .unwrap();
    plan["claims"]["batch"] = entry;
    let after = memory("guide.md", format!("\n  {text}  "), plan);
    assert!(
        after
            .coverage_candidates(true)
            .coverage_against(&before)
            .unwrap()
            .candidates
            .unwrap()
            .is_empty()
    );
}

mod properties {
    use super::*;
    use cumulus::{CandidateChange, CoverageCandidate, Project};
    use proptest::prelude::*;

    const LABELS: [&str; 3] = ["Input order", "INPUT ORDER", "No result"];
    fn guide(rows: &[(bool, usize)]) -> Project {
        let mut text = String::new();
        for (selected, n) in rows {
            text.push_str(if *selected {
                "<!-- watch[guide] -->\n"
            } else {
                "\n"
            });
            text.push_str(LABELS[*n]);
            text.push_str("\n\n");
        }
        memory("guide.md", text, registry())
    }
    fn copies(rows: &[(bool, usize)], label: usize) -> (usize, Vec<usize>) {
        let mut total = 0;
        let mut free = Vec::new();
        for (index, &(selected, n)) in rows.iter().enumerate() {
            if n == label {
                total += 1;
                if !selected {
                    free.push(index * 3 + 2);
                }
            }
        }
        (total, free)
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(144))]
        #[test]
        fn a_cue_keeps_its_identity_when_line_owners_change(
            rows in prop::collection::vec((any::<bool>(), any::<bool>(), any::<bool>()), 1..8),
            separator in prop::sample::select(vec!["\u{85}", "\u{2028}", "\u{2029}"])
        ) {
            let create = |before: bool| {
                let mut plan = registry();
                plan["claims"]["guide"]["terms"] = json!(["heading"]);
                let mut targets = Vec::new();
                let mut parts = Vec::new();
                for (i, &(old, new, label)) in rows.iter().enumerate() {
                    let id = format!("part-{i}:");
                    parts.push(format!("{id} {}", if label {"batch"} else {"heading"}));
                    let selected = if before { old } else { new };
                    if selected {
                        targets.push(json!({"path":"scene.json","context":"line","quote":id}));
                    }
                }
                if !targets.is_empty() {
                    plan["claims"]["guide"]["targets"] = Value::Array(targets);
                }
                memory("scene.json",json!([parts.join(separator)]).to_string(),plan)
            };
            let old = create(true);
            let ordinary = create(false).coverage_against(&old).unwrap();
            let current = create(false).coverage_candidates(true);
            let changed = current.coverage_against(&old).unwrap();
            prop_assert_eq!(ordinary.gaps,changed.gaps);
            prop_assert!(changed.candidates.unwrap().is_empty());
            let empty=memory("scene.json","[]".into(),registry());
            let added=current.coverage_against(&empty).unwrap().candidates.unwrap();
            let mut expected=Vec::new();
            for (label,id) in [(true,"batch"),(false,"guide")] {
                if rows.iter().any(|&(_,selected,term)| !selected && term==label) {
                    expected.push(id);
                }
            }
            prop_assert_eq!(added.len(),usize::from(!expected.is_empty()));
            if let Some(hit)=added.first() {
                prop_assert_eq!(&hit.matches,&expected);
                prop_assert_eq!(hit.count,1);
                prop_assert_eq!(&hit.current_lines,&[1]);
            }
        }

        #[test]
        fn repeated_lines_are_accounted_for_by_spelling_and_review_state(
           old in prop::collection::vec((any::<bool>(),0usize..3),0..22),
           new in prop::collection::vec((any::<bool>(),0usize..3),0..22)
        ) {
            let base=guide(&old);
            let ordinary=guide(&new).coverage_against(&base).unwrap();
            let report=guide(&new).coverage_candidates(true).coverage_against(&base).unwrap();
            prop_assert!(ordinary.candidates.is_none());
            prop_assert_eq!(ordinary.gaps,report.gaps);
            let mut expected=Vec::new();
            for label in 0..2 {
                let (a,previous_lines)=copies(&old,label);
                let (b,current_lines)=copies(&new,label);
                let before=previous_lines.len();
                let after=current_lines.len();
                let change=if b>a && after>before {
                    CandidateChange::Added
                } else if a>b && before>after {
                    CandidateChange::Removed
                } else {continue};
                expected.push(CoverageCandidate{
                    path:"guide.md".into(),pointer:None,previous_lines,current_lines,
                    matches:vec!["batch".into()],count:a.abs_diff(b).min(before.abs_diff(after)),change
                });
            }
            expected.sort_unstable();
            prop_assert_eq!(report.candidates.unwrap(),expected);
        }
    }
}

#[test]
fn adding_or_retiring_a_search_term_does_not_rewrite_untouched_lines() {
    let mut plan = registry();
    let old = memory(
        "guide.md",
        "## Check input order\n\n## Replies\n".into(),
        plan.clone(),
    );
    plan["claims"]["batch"]["terms"] = json!(["replies"]);
    plan["claims"]["guide"]["terms"] = json!(["input order"]);
    let scan = |text: &str| {
        memory("guide.md", text.to_owned(), plan.clone())
            .coverage_candidates(true)
            .coverage_against(&old)
            .unwrap()
            .candidates
            .unwrap()
    };
    assert!(scan("## Check input order\n\n## Replies\n").is_empty());
    let changed = scan("## Check arrival\n\n## Replies\n");
    assert_eq!(changed.len(), 1);
    assert_eq!(changed[0].change, cumulus::CandidateChange::Removed);
    assert_eq!(changed[0].matches, ["batch", "guide"]);
    let both = scan("## Replies\n\n## Check INPUT order\n");
    assert_eq!(both.len(), 2);
    assert_eq!(
        both.iter()
            .filter(|row| row.change == cumulus::CandidateChange::Added)
            .count(),
        1
    );
    assert_eq!(
        both.iter()
            .filter(|row| row.change == cumulus::CandidateChange::Removed)
            .count(),
        1
    );
}
