use cumulus::{CaseKind, Project};
use proptest::prelude::*;
use serde_json::{Value, json};
use std::{collections::BTreeMap, fs, path::Path, process::Command};

const GUIDE: &str = "Intro\n\n<!-- claim[step] -->\nRun ☁\nonly when online\n\nOther\n";
const SCRIPT: &str = r#"{"display":"Run \u2601 now","speak":"Run ☁ now","id":"demo"}"#;
const SUITE: &str = "cumulus.tests.json";
fn registry() -> Value {
    json!({
        "version": 1, "documents": ["guide.md", "video.json", "other.md"],
        "claims": {
            "step":{"statement":"Usage","review":"Run","maxAgeDays":30},
            "title":{"statement":"Label","review":"Read","maxAgeDays":30,
                     "targets":[{"path":"guide.md","quote":"Run ☁","context":"line"}]},
            "literal":{"statement":"Copy","review":"Read","mentions":["☁", "offline"],"maxAgeDays":30},
            "caption":{"statement":"On screen","review":"Play","targets":[
                {"path":"video.json","quote":"Run ☁","pointer":"/display","scene":"demo"}
            ],"sources":[{"path":"video.json","pointer":"/id","equals":"demo"}]},
            "book":{"statement":"Guide","review":"Read","dependsOn":["title","step"]},
            "manual":{"statement":"Manual","review":"Read","dependsOn":["book"]},
            "source":{"statement":"Artifact","review":"Inspect","sources":[{"path":"guide.md"}]}
        }
    })
}
fn project() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("cumulus.json"), registry().to_string()).unwrap();
    fs::write(root.join("guide.md"), GUIDE.replace('\n', "\r\n")).unwrap();
    fs::write(root.join("video.json"), SCRIPT).unwrap();
    // Test never takes its answer from a review or an unrelated document.
    fs::write(root.join("cumulus.reviews.json"), "broken").unwrap();
    dir
}
fn edit(path: &str, before: &str, after: &str, expect: &[&str]) -> Value {
    json!({"kind":"document","path":path,"before":before,"after":after,"expect":expect})
}
fn run(root: &Path, cases: Value, status: i32) -> String {
    fs::write(
        root.join(SUITE),
        json!({"version":1,"cases":cases}).to_string(),
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_cumulus"))
        .args(["test", "--json"])
        .current_dir(root)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(status), "{output:?}");
    if status == 2 {
        assert!(output.stdout.is_empty());
        return String::from_utf8(output.stderr).unwrap();
    }
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn a_whole_source_watch_cannot_mask_a_missed_qualifier() {
    let dir = project();
    let root = dir.path();
    let cases = json!({
        "scope":edit("guide.md","only when online","in the background",&["step","manual","literal","book"]),
        "start":edit("guide.md","Run ☁","Run ☁ twice",&["book","step","title","literal","manual"]),
        "offset":edit("guide.md","Intro\r\n","Intro\rMore lines\r",&[]),
        "fenced":edit("guide.md","Other","```md\n<!-- watch[step] -->\nexample\n```",&[]),
        "extra":edit("guide.md","Other","offline",&["literal"]),
        "unrelated":edit("guide.md","Other","Elsewhere",&[]),
        "source":{"path":"guide.md","before":"Other","after":"Elsewhere","expect":["source"]},
        "video":edit("video.json",r"\u2601 now",r"\u2601 later",&["caption","literal"]),
        "video-offset":edit("video.json","{","\n{",&[]),
        "video-neighbor":edit("video.json","☁ now","☁ later",&["literal"]),
        "video-id":edit("video.json","demo","other",&["literal"])
    });
    let result = run(root, cases, 0);
    let rows: Vec<Value> = serde_json::from_str(&result).unwrap();
    assert_eq!(rows.len(), 11);
    for row in rows {
        assert_eq!(
            row["kind"],
            if row["id"] == "source" {
                Value::Null
            } else {
                json!("document")
            }
        );
        assert_eq!(row["expect"], row["affected"]);
        assert_eq!(row["passed"], true);
    }
    assert!(!result.contains("Run ☁"));
    assert_eq!(
        fs::read_to_string(root.join("guide.md")).unwrap(),
        GUIDE.replace('\n', "\r\n")
    );
    assert_eq!(fs::read_to_string(root.join("video.json")).unwrap(), SCRIPT);
}

#[test]
fn missing_or_broken_anchors_and_foreign_paths_cannot_pass_as_controls() {
    let dir = project();
    let root = dir.path();
    let good = edit("guide.md", "Other", "Elsewhere", &[]);
    for case in [
        edit("guide.md", "☁", "sun", &["title"]),
        edit("guide.md", "Other", "Run ☁", &["title"]),
        edit("guide.md", "Other", "<!-- watch[step] -->", &[]),
        edit("guide.md", "Other", "<!-- watch[missing] -->\nText", &[]),
        edit("video.json", "display", "caption", &[]),
        edit("video.json", "{", "!", &[]),
        edit("unregistered", "Intro", "Start", &[]),
        edit("../guide.md", "Intro", "Start", &[]),
        edit("other.md", "Intro", "Start", &[]),
    ] {
        let error = run(root, json!({"a":good,"z":case}), 2);
        assert!(error.contains('z'), "{error}");
    }
    for (key, val) in [
        ("kind", json!(null)),
        ("kind", json!("docs")),
        ("repository", json!("remote")),
        ("repository", json!(null)),
        ("path", json!(null)),
        ("document", json!("guide.md")),
    ] {
        let mut case = good.clone();
        case[key] = val;
        run(root, json!({"z":case}), 2);
    }
    fs::write(root.join("guide.md"), "Other").unwrap();
    assert!(run(root, json!({"z":good}), 2).contains("baseline"));
}

#[test]
fn reports_misses_and_noise_without_leaking_text() {
    let dir = project();
    let root = dir.path();
    let result = run(
        root,
        json!({
            "missed":edit("guide.md","Other","New",&["step"]),
            "noisy":edit("guide.md","only when online","never",&[])
        }),
        1,
    );
    let rows: Vec<Value> = serde_json::from_str(&result).unwrap();
    assert_eq!(rows[0]["affected"], json!([]));
    assert_eq!(
        rows[1]["affected"],
        json!(["book", "literal", "manual", "step"])
    );
    let out = Command::new(env!("CARGO_BIN_EXE_cumulus"))
        .arg("test")
        .current_dir(root)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let report = String::from_utf8(out.stdout).unwrap();
    assert!(
        report.contains("missed step") && report.contains("unexpected literal"),
        "{report}"
    );
    assert!(!report.contains("online"));
}

#[test]
fn globs_require_a_tracked_document_and_the_source_entry_point_stays_offline() {
    let dir = project();
    let root = dir.path();
    let mut config = registry();
    config["documents"] = json!(["*.md"]);
    fs::write(root.join("cumulus.json"), config.to_string()).unwrap();
    let git = |args: &[&str]| {
        assert!(
            Command::new("git")
                .args(args)
                .current_dir(root)
                .status()
                .unwrap()
                .success()
        );
    };
    git(&["init", "-q"]);
    fs::write(root.join("decoy.md"), "decoy").unwrap();
    git(&["add", "decoy.md"]);
    let project = Project::open(root).unwrap();
    let case = json!({"change":edit("guide.md","Other","New",&[])});
    run(root, case.clone(), 2);
    git(&["add", "guide.md"]);
    run(root, case, 0);
    assert_eq!(project.test_cases().unwrap()[0].kind, CaseKind::Document);
    assert!(
        project
            .test_sources()
            .unwrap_err()
            .to_string()
            .contains("test_cases")
    );
    // A source-only suite with a glob must work without a checkout.
    let files=BTreeMap::from([
        ("cumulus.json".to_owned(),config.to_string()),
        ("guide.md".to_owned(),GUIDE.to_owned()),
        (SUITE.to_owned(),json!({"version":1,"cases":{"s":{
            "kind":"source","path":"guide.md","before":"Other","after":"Else","expect":["source"]
        }}}).to_string()),
    ]);
    let memory = Project::from_files(files).unwrap();
    assert!(memory.test_cases().unwrap()[0].passed);
    assert!(memory.test_sources().unwrap()[0].passed);
}

#[test]
fn invalid_kind_and_spelling_never_select_a_different_file() {
    let dir = project();
    let root = dir.path();
    let mut v = edit("guide.md", "Intro", "Open", &[]);
    for kind in [
        json!({"document":null}),
        json!(["document"]),
        json!(true),
        json!("Document"),
    ] {
        v["kind"] = kind;
        run(root, json!({"trial":v}), 2);
    }
    let mut config = registry();
    config["documents"] = json!(["Guide.md"]);
    fs::write(root.join("cumulus.json"), config.to_string()).unwrap();
    run(
        root,
        json!({"trial":edit("Guide.md","Intro","Open",&[])}),
        2,
    );
}

#[cfg(unix)]
#[test]
fn a_symbolic_link_cannot_become_a_document_fixture() {
    let dir = project();
    let root = dir.path();
    std::os::unix::fs::symlink("guide.md", root.join("other.md")).unwrap();
    let error = run(
        root,
        json!({"trial":edit("other.md","Intro","Open",&[])}),
        2,
    );
    assert!(error.contains("symlinks"), "{error}");
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    // Compare the runner against full, independent before/after analyses.
    // Claims can share targets, form diamonds, and refer to a later definition.
    #[test]
    fn cases_predict_the_changed_review_fingerprints(
        nodes in prop::collection::vec((any::<u16>(),0u8..8),1..=12),
        reverse in any::<bool>(), crlf in any::<bool>(),
        suffix in "[a-zé☁🌳 ]{0,12}", line_mode in any::<bool>(),
    ) {
        let mut definitions=vec![];
        let mut claims=serde_json::Map::new();
        let guide="Intro\n\n<!-- claim[c0] -->\nInstall the app\nonly when online\n\nOther\n";
        let script=r#"{"caption":"Start when signed in","sound":"Start in silence"}"#;
        let code="// watch[c0]\n/// Read details here\ncall();\n";
        for (i,&(mask,kind)) in nodes.iter().enumerate(){
            let parents=(0..i).filter(|j|mask&(1<<j)!=0).map(|j|format!("c{j}")).collect::<Vec<_>>();
            let mut spec=json!({"statement":"Setup","review":"Read","maxAgeDays":10,"dependsOn":parents});
            match kind {
                0 => spec["mentions"]=json!(["Install","Read","Start","install"]),
                1 => spec["mentions"]=json!(["only when","offline","details"]),
                2 => spec["targets"]=json!([{"path":"guide.md","quote":"Install","context":"line"}]),
                3 => spec["targets"]=json!([{"path":"guide.md","quote":"Install"}]),
                4 | 5 => spec["targets"]=json!([{"path":"script.json","quote":"Start","scene":"intro",
                    "pointer":if kind==4 {"/caption"} else {"/sound"}}]),
                6 => spec["targets"]=json!([{"path":"snippet.rs","quote":"Read details"}]),
                _ => spec["mentions"]=json!(["unused","offline"]),
            }
            definitions.push((format!("c{i}"),spec));
        }
        if reverse {definitions.reverse();}
        claims.extend(definitions);
        let encode=|text:&str| if crlf {text.replace('\n',"\r\n")} else {text.to_owned()};
        let mut files=BTreeMap::from([
            ("cumulus.json".to_owned(),json!({"version":1,"documents":["guide.md","script.json","snippet.rs"],"claims":claims}).to_string()),
            ("guide.md".into(),guide.to_owned()),
            ("snippet.rs".into(),code.to_owned()),
            ("script.json".into(),script.to_owned()),
        ]);
        let snapshot=|project:BTreeMap<String,String>|{
            let rows=Project::from_files(project).unwrap().scan().unwrap();
            rows.rows().map(|r|(r.id.clone(),r.fingerprint.clone())).collect::<BTreeMap<_,_>>()
        };
        let baseline=snapshot(files.clone());
        let mut cases=serde_json::Map::new();
        for (id,path,before,after) in [
            ("caption","script.json","when signed in",r"after\nlogin"),
            ("spelling","script.json","silence",r"\u0073ilence"),
            ("comment","snippet.rs","here","there"),
            ("call","snippet.rs","call","other"),
            ("drop","guide.md","<!-- claim[c0] -->",""),
            ("offset","guide.md","Intro\n","Intro\nextra\n"),
            ("gain","guide.md","Other","offline"),
            ("scope","guide.md","only when online",&format!("offline {suffix}")),
            ("leading","guide.md","the app",if line_mode {"another app"} else {"the app\nand wait"}),
        ] {
            let mut copy=files.clone();
            copy.insert(path.to_owned(),encode(&files[path].replacen(before,after,1)));
            let expected=snapshot(copy).into_iter().filter_map(|(id,hash)|(baseline[&id]!=hash).then_some(id)).collect::<Vec<_>>();
            cases.insert(id.to_owned(),json!({"path":path,"kind":"document","before":encode(before),"after":encode(after),"expect":expected}));
        }
        files.insert(SUITE.into(),json!({"version":1,"cases":cases}).to_string());
        let result=Project::from_files(files).unwrap().test_cases().unwrap();
        prop_assert_eq!(result.len(),9);
        for row in result {
            prop_assert!(row.passed,"{:?}",row);
        }
    }
}

fn from_text(path: &str, input: &str, claims: &Value, cases: &Value) -> Project {
    Project::from_files(BTreeMap::from([
        (
            "cumulus.json".into(),
            json!({"version":1,"documents":[path],"claims":claims}).to_string(),
        ),
        (path.to_owned(), input.to_owned()),
        (SUITE.into(), json!({"version":1,"cases":cases}).to_string()),
    ]))
    .unwrap()
}

#[test]
fn marker_edits_scan_across_blank_lines_and_fences() {
    let claims = json!({"step":{"statement":"Install","review":"Run","maxAgeDays":30}});
    let path = "guide.md";
    for (text, before, after, expected) in [
        (
            "Old\n\nOutside\n\nOther",
            "Old",
            "<!-- claim[step] -->",
            true,
        ),
        ("Old\n\n<!-- watch[step] -->\n\nNext", "Next", "New", true),
        (
            "```\n\nOld\n\nNext\n```",
            "Old",
            "<!-- claim[step] -->",
            false,
        ),
        (
            "```\n\n<!-- claim[step] -->\nNext\n```",
            "```\n\n",
            "Intro\n\n",
            true,
        ),
    ] {
        let cases = json!({"watch":edit(path,before,after,if expected { &["step"] } else {&[]})});
        let rows = from_text(path, text, &claims, &cases).test_cases().unwrap();
        assert!(rows[0].passed, "{text}: {:?}", rows[0]);
    }
}

#[test]
fn a_combined_manual_can_exercise_every_qualifier_under_one_budget() {
    // Scanning 2,048 separate paragraphs per case used to charge more than
    // 2 GiB for the literal groups. Each edit changes one isolated paragraph.
    let mut claims = serde_json::Map::new();
    for i in 0..128 {
        claims.insert(format!("c{i}"),json!({
            "statement":"Scope","review":"Read","maxAgeDays":30, "mentions":[format!("Title {i}.")]
        }));
    }
    let path = "all.txt";
    let mut text = String::new();
    let mut cases = serde_json::Map::new();
    for i in 0..2048 {
        let key = format!("c{}", i % 128);
        let before = format!("paragraph ({i})");
        text.push_str(&format!(
            "Title {}. Each {before} applies here.\n\n",
            i % 128
        ));
        cases.insert(
            format!("qualifier.{i}"),
            edit(path, &before, &format!("{before} below"), &[key.as_str()]),
        );
    }
    let rows = from_text(path, &text, &Value::Object(claims), &Value::Object(cases))
        .test_cases()
        .unwrap();
    assert_eq!(rows.len(), 2048);
    assert!(rows.iter().all(|r| r.passed));
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(384))]
    #[test]
    fn edits_between_paragraph_breaks_match_full_file_scans(
        left in "[abé☁ \\t\\n\\n\\n\\x0b\\u{2028}]{0,45}",
        right in "[ab🌲 \\t\\n\\n\\n\\u{0085}]{0,45}",
        new in "[ab☁ \\t\\n\\n\\n\\x0b\\u{2028}]{0,30}",
        old in "[ab🌲 \\t\\n\\n\\n\\u{0085}]{0,30}",
        anchors in any::<(bool,bool)>(),
        path in prop::sample::select(vec!["book.md","cues.txt","guide.rs","sample.mdx"]),
    ) {
        let claims=json!({
            "a":{"statement":"Scope","review":"Read","maxAgeDays":10,"mentions":["a","aa","é"]},
            "b":{"statement":"Caption","review":"Play","maxAgeDays":10,"mentions":["b","ab"]},
            "both":{"statement":"Guide","review":"Read","dependsOn":["a","b"]},
            "symbol":{"statement":"Symbol","review":"Read","maxAgeDays":10,"mentions":["☁","🌲"]},
        });
        let pre=if anchors.0 {"a☁\nb\n\n"} else {"b\n"};
        let post=if anchors.1 {"\n\nb\na🌲"} else {"a"};
        let before=format!("@{old}");
        let fixture=|s:&str|format!("{pre}{left}{s}{right}{post}");
        let cases=json!({"qualifier":edit(path,&before,&new,&[])});
        let original=from_text(path,&fixture(&before),&claims,&cases);
        let updated=from_text(path,&fixture(&new),&claims,&cases);
        let baseline=original.scan().unwrap();
        let mut changed=updated.scan().unwrap().rows()
           .filter(|r| r.fingerprint!=baseline.row(&r.id).unwrap().fingerprint)
           .map(|r| r.id.clone()).collect::<Vec<_>>();
        changed.sort();
        let rows=original.test_cases().unwrap();
        prop_assert_eq!(&rows[0].affected,&changed);
    }
}

#[test]
fn identical_explicit_and_literal_watches_can_change_global_order() {
    // a contributes the same two "English" contexts either way. A marker
    // from b may sit between them because all markers precede all mentions.
    let original = "<!-- watch[x] -->\nEnglish\n";
    for (file, other, neighbor, via_quote, affected) in [
        ("a.md", "b.md", "<!-- watch[x] -->\nOther", false, true),
        ("a.md", "b.md", "English", false, false),
        ("b.md", "a.md", "English", false, true),
        ("b.md", "a.md", "<!-- watch[x] -->\nOther", false, false),
        ("a.md", "b.md", "Other", true, true),
        ("a.md", "b.md", "Other", false, false),
        ("a.md", "b.md", "<!-- watch[x] -->\nEnglish", false, true),
    ] {
        let mut claim =
            json!({"statement":"Language","review":"Read","mentions":["English"],"maxAgeDays":7});
        if via_quote {
            claim["targets"] = json!([{"path":other,"quote":"Other"}]);
        }
        let config = json!({"version":1,"documents":[other,file],"claims":{
            "x":claim,"child":{"statement":"Depends","review":"Check","dependsOn":["x"]}
        }});
        let expected = if affected { vec!["child", "x"] } else { vec![] };
        let replacement = "English\n\nEnglish\n";
        let make = |text: &str| {
            let change = if text == original {
                edit(file, "<!-- watch[x] -->", "English\n", &expected)
            } else {
                edit(file, replacement, original, &expected)
            };
            let suite = json!({"version":1,"cases":{"language":change}});
            Project::from_files(BTreeMap::from([
                ("cumulus.json".into(), config.to_string()),
                (SUITE.into(), suite.to_string()),
                (file.to_owned(), text.to_owned()),
                (other.to_owned(), neighbor.to_owned()),
            ]))
            .unwrap()
        };
        let project = make(original);
        let before = project.scan().unwrap();
        let edited = make(replacement);
        let after = edited.scan().unwrap();
        for id in ["x", "child"] {
            assert_eq!(
                before.row(id).unwrap().fingerprint != after.row(id).unwrap().fingerprint,
                affected
            );
        }
        for sample in [project, edited] {
            let row = &sample.test_cases().unwrap()[0];
            assert!(row.passed, "{file} with {neighbor}: {row:?}");
        }
    }
}
