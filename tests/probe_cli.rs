use serde_json::{Value, json};
use std::{fs, path::Path, process::Command};

fn invoke(dir: &Path, args: &[&str], code: i32) -> String {
    let result = Command::new(env!("CARGO_BIN_EXE_cumulus"))
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(code), "{result:?}");
    let stdout = String::from_utf8(result.stdout).unwrap();
    let stderr = String::from_utf8(result.stderr).unwrap();
    assert_eq!(stderr.is_empty(), code != 2, "{stderr}");
    assert!(!stdout.contains("sensitive"));
    assert!(!stderr.contains("sensitive"));
    if code == 2 {
        assert!(stdout.is_empty());
    }
    stdout
}

#[test]
fn a_mixed_path_can_reopen_two_distinct_reviews_without_touching_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let file = root.join("AGENTS.md");
    let original =
        "Outside\n\n<!-- watch[procedure] -->\n```sh\ncumulus test\ncumulus check\n```\n";
    fs::write(&file, original).unwrap();
    fs::write(root.join("cumulus.json"), json!({
        "version":1, "documents":["AGENTS.md"], "claims":{
            "step":{"statement":"Spell the command","sources":[{"path":"AGENTS.md","line":"cumulus test"}],"review":"Invoke it"},
            "procedure":{"statement":"Check the whole fence","sources":[{"path":"ci.sh"}],"review":"Read the steps"},
            "guide":{"statement":"Read this first","dependsOn":["step","procedure"],"review":"Read both"}
        }
    }).to_string()).unwrap();
    let args = [
        "probe",
        "AGENTS.md",
        "--before",
        "cumulus test",
        "--after",
        "sensitive",
    ];
    let data: Value =
        serde_json::from_str(&invoke(root, &[&args[..], &["--json"]].concat(), 0)).unwrap();
    assert_eq!(
        data,
        json!({
            "path":"AGENTS.md", "repository":null,
            "source":["guide","step"], "document":["guide","procedure"],
            "broken":["step"], "affected":["guide","procedure","step"]
        })
    );
    let lines = invoke(root, &args, 0);
    assert!(lines.contains("broken  step"));
    assert!(lines.contains("document  procedure"));
    assert!(lines.contains("source  guide"));
    let quiet = invoke(
        root,
        &[
            "--json",
            "probe",
            "AGENTS.md",
            "--before",
            "Outside",
            "--after",
            "",
        ],
        1,
    );
    let data: Value = serde_json::from_str(&quiet).unwrap();
    for key in ["affected", "source", "document", "broken"] {
        assert_eq!(data[key], json!([]));
    }
    assert!(
        invoke(
            root,
            &["probe", "AGENTS.md", "--before=Outside", "--after=--flag"],
            1
        )
        .contains("No claim")
    );
    for (path, from, to) in [
        ("AGENTS.md", "cumulus", "sensitive"),
        ("AGENTS.md", "sensitive", "new"),
        ("AGENTS.md", "Outside", "Outside"),
        ("AGENTS.md", "", "sensitive"),
        ("../AGENTS.md", "Outside", "sensitive"),
        ("other.md", "alpha", "sensitive"),
    ] {
        invoke(
            root,
            &["probe", path, "--json", "--before", from, "--after", to],
            2,
        );
    }
    assert_eq!(fs::read_to_string(file).unwrap(), original);
    assert_eq!(fs::read_dir(root).unwrap().count(), 2);
}

#[test]
fn probing_a_command_never_runs_the_example_edit_or_review_note() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let file = root.join("import.md");
    let original = "# Import\n\n<!-- watch[import] -->\n```sh\necho input > from-example\n```\n";
    fs::write(&file, original).unwrap();
    fs::write(
        root.join("cumulus.json"),
        json!({
            "version": 1,
            "documents": ["import.md"],
            "claims": {
                "import": {
                    "statement": "Save the sample",
                    "review": "echo review > from-review",
                    "maxAgeDays": 7
                }
            }
        })
        .to_string(),
    )
    .unwrap();
    let output = invoke(
        root,
        &[
            "probe",
            "import.md",
            "--before",
            "echo input > from-example",
            "--after",
            "echo sensitive > from-edit",
            "--json",
        ],
        0,
    );
    let report: Value = serde_json::from_str(&output).unwrap();
    assert_eq!(report["document"], json!(["import"]));
    assert_eq!(report["affected"], json!(["import"]));
    assert_eq!(fs::read_to_string(file).unwrap(), original);
    for name in ["from-example", "from-edit", "from-review"] {
        assert!(!root.join(name).try_exists().unwrap(), "unexpected {name}");
    }
}

#[test]
fn select_the_intended_repository_even_when_a_local_path_matches() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let remote = tempfile::tempdir().unwrap();
    let binding = format!("vendor={}", remote.path().display());
    fs::write(root.join("cumulus.json"),json!({
        "version":1,"documents":["page.md"],"claims":{
            "local":{"statement":"Copy","review":"Read","sources":[{"path":"data.json","pointer":"/os"}]},
            "release":{"statement":"Release","review":"Check","sources":[{"repository":"vendor","path":"data.json","pointer":"/os"}]}
        }
    }).to_string()).unwrap();
    let source = r#"{"os":"Linux"}"#;
    fs::write(root.join("data.json"), source).unwrap();
    fs::write(remote.path().join("data.json"), source).unwrap();
    let args = [
        "probe",
        "data.json",
        "--in=vendor",
        "--before=Linux",
        "--after=sensitive",
        "--json",
    ];
    let data: Value = serde_json::from_str(&invoke(
        root,
        &[&["--repo", binding.as_str()], &args[..]].concat(),
        0,
    ))
    .unwrap();
    assert_eq!(
        data,
        json!({"path":"data.json","repository":"vendor","source":["release"],"document":null,"broken":[],"affected":["release"]})
    );
    invoke(root, &args, 2);
    invoke(
        root,
        &[
            &["--repo", binding.as_str()],
            &args[..],
            &["--repo", binding.as_str()],
        ]
        .concat(),
        2,
    );
    for dir in [root, remote.path()] {
        assert_eq!(fs::read_to_string(dir.join("data.json")).unwrap(), source);
    }
}

#[test]
fn read_a_private_edit_from_stdin_or_fail_without_quoting_it() {
    use std::{io::Write, process::Stdio};
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(
        root.join("cumulus.json"),
        json!({
            "version":1,"documents":["episode.md"],"claims":{
                "caption":{"statement":"Line","review":"Watch","maxAgeDays":1}
            }
        })
        .to_string(),
    )
    .unwrap();
    let file = root.join("episode.md");
    let original = "# Scene\n\n<!-- watch[caption] -->\nRead ‘sensitive’.\nSecond line.\n";
    fs::write(&file, original).unwrap();
    for (input, code) in [
        (
            r#"{"before":"Read ‘sensitive’.\nSecond line.","after":"--json"}"#,
            0,
        ),
        (r##"{"before":"# Scene","after":""}"##, 1),
        (
            r#"{"before":"Scene","after":"sensitive","after":"different"}"#,
            2,
        ),
        (r#"{"before":"Scene","after":"end","sensitive":true}"#, 2),
        (r#"{"before":"Scene","after":2}"#, 2),
        (r#"["Scene","sensitive"]"#, 2),
        (r#"{"before":"Scene","after":"sensitive"} {}"#, 2),
        (r#"{"before":"sensitive""#, 2),
        ("", 2),
    ] {
        let mut child = Command::new(env!("CARGO_BIN_EXE_cumulus"))
            .current_dir(root)
            .args(["probe", "episode.md", "--stdin", "--json"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        let result = child.wait_with_output().unwrap();
        assert_eq!(result.status.code(), Some(code), "{result:?}");
        let out = String::from_utf8(result.stdout).unwrap();
        let errors = String::from_utf8(result.stderr).unwrap();
        assert!(!out.contains("sensitive") && !errors.contains("sensitive"));
        if code == 2 {
            assert!(out.is_empty() && errors.contains("stdin"));
        } else {
            assert!(errors.is_empty());
            let row = serde_json::from_str::<Value>(&out).unwrap();
            assert_eq!(
                row["document"],
                if code == 0 {
                    json!(["caption"])
                } else {
                    json!([])
                }
            );
        }
    }
    assert_eq!(fs::read_to_string(file).unwrap(), original);
}
