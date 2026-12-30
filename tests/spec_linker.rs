use cumulus::spec::{
    index::{is_spec_repository, load_spec},
    parse::{parse_marker_id, parse_statements, parse_terms},
    pattern::IgnorePattern,
    scan::{NameRule, ScanResult, Scanner},
    words::{blank_quotes, matches, plural, suggest, word_list, words},
};
use proptest::prelude::*;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

const COMMIT_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const COMMIT_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

fn cumulus_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_cumulus"))
}

fn write_file(root: &Path, rel: &str, contents: impl AsRef<[u8]>) {
    let full = root.join(rel);
    if let Some(parent) = full.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(full, contents).unwrap();
}

fn run_spec(cwd: &Path, args: &[&str]) -> (i32, String, String) {
    let out = Command::new(cumulus_bin())
        .current_dir(cwd)
        .arg("spec")
        .args(args)
        .output()
        .expect("run cumulus spec");
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

fn check_json(cwd: &Path, extra: &[&str]) -> (i32, Value) {
    let mut args = vec!["check", "--json"];
    args.extend_from_slice(extra);
    let (code, stdout, stderr) = run_spec(cwd, &args);
    let parsed: Value = serde_json::from_str(&stdout)
        .unwrap_or_else(|e| panic!("invalid JSON (code={code}, stderr={stderr}): {e}\n{stdout}"));
    (code, parsed)
}

fn git(root: &Path, args: &[&str]) {
    let status = Command::new("git")
        .current_dir(root)
        .args([
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
        ])
        .args(args)
        .status()
        .expect("run git");
    assert!(status.success(), "git {args:?} failed");
}

fn git_commit_all(root: &Path, msg: &str) {
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "--allow-empty", "-m", msg]);
}

fn sample_components() -> String {
    serde_json::to_string_pretty(&json!({
        "components": {
            "core": {"repositories": ["example/app"], "is": "The daemon"},
            "tui": {"repositories": ["example/app"], "is": "The terminal UI"},
            "web": {"repositories": ["example/www"], "is": "The site"}
        },
        "areas": ["naming", "routing"]
    }))
    .unwrap()
}

const SAMPLE_GLOSSARY: &str = "\
# Glossary

Commentary before any entry is ignored.

term[harness]
One AI subscription profile set up on a machine.
- status: ruled
- since: 2026-12-07
- source: owner 2026-12-07
- was: account
- kept: \"Account\" stays correct for the login at the provider.
- never: profile, seat, agent CLI
- ignore: (?i)\\bprovider accounts?\\b
- ignore: (?i)(?<![-\\w])(?:billing|github) accounts?\\b

term[session]
One conversation with a harness.
- status: ruled
- since: 2026-12-07
- source: decisions/0002-session-names.md
- was: task
- ignore: \\btokio::task\\b
- ignore: \\bTask(?=\\s*[{<(.@])
- ignore: \\b[a-z]\\w*Task(?=\\s*[?!]?\\s*(?:\\.cancel\\(|=\\s*nil\\b))

term[needs you]
The state of a session that cannot continue until a person acts.
- status: proposed
- since: 2026-12-07
- source: owner 2026-12-07
";

const SAMPLE_DECISION: &str = "\
# 0002. Session names

## Status

accepted

## Context

```markdown
# fenced heading ignored
```

## Decision

Use session for a conversation with a harness.

### Migration detail

## Alternatives

Keep task.

## Consequences

Retired word counts fall monotonically.
";

const SAMPLE_BEHAVIOUR: &str = "\
# Sessions

spec[session.rotation.no-stale-stop]
When a replacement is staged, the original session MUST NOT be stopped.
- status: accepted
- source: owner 2026-12-07
- applies: core
- evidence: test, budget
- critical: yes

spec[session.fuel.stop+2]
While a session runs in a mission, the session MUST stop when a turn crosses the budget.
- status: accepted
- source: owner 2026-12-07
- applies: core, tui
- evidence: test
- was: session.budget.stop

spec[routing.plan.store]
The router MUST store its plan note in the trail.
- status: proposed
- source: owner 2026-12-07
- applies: core
- evidence: none

spec[routing.old.rule]
The router MUST pick the first harness.
- status: retired
- source: owner 2026-12-07
- applies: core
- evidence: none
- replaced-by: routing.plan.store

spec[naming.site.only]
The site MUST use glossary terms.
- status: accepted
- source: owner 2026-12-07
- applies: web
- evidence: test
";

fn make_built_spec(tmp: &Path) -> PathBuf {
    let spec = tmp.join("spec");
    write_file(&spec, "components.json", sample_components());
    write_file(&spec, "glossary.md", SAMPLE_GLOSSARY);
    write_file(&spec, "decisions/0002-session-names.md", SAMPLE_DECISION);
    write_file(&spec, "behaviour/main.md", SAMPLE_BEHAVIOUR);
    let (code, out, err) = run_spec(&spec, &["build"]);
    assert_eq!(code, 0, "stdout={out}\nstderr={err}");
    assert!(
        out.contains("wrote index.json: 3 terms, 5 statements"),
        "{out}"
    );
    spec
}

fn make_product(
    tmp: &Path,
    spec: &Path,
    repo_cfg: Value,
    files: &[(&str, &[u8])],
    init_ledger: bool,
) -> PathBuf {
    let product = tmp.join("product");
    std::fs::create_dir_all(&product).unwrap();
    for &(rel, bytes) in files {
        write_file(&product, rel, bytes);
    }
    let idx = spec.join("index.json");
    let (code, out, err) = run_spec(
        &product,
        &["sync", idx.to_str().unwrap(), "--commit", COMMIT_A],
    );
    assert_eq!(code, 0, "stdout={out}\nstderr={err}");
    write_file(
        &product,
        ".spec/repo.json",
        serde_json::to_string_pretty(&repo_cfg).unwrap(),
    );
    if init_ledger {
        let (lcode, lout, lerr) = run_spec(&product, &["ledger", "--init"]);
        assert_eq!(lcode, 0, "stdout={lout}\nstderr={lerr}");
    }
    product
}

fn gates(data: &Value) -> Vec<String> {
    let mut g: Vec<String> = data["errors"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            e.get("gate")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned()
        })
        .collect();
    g.sort();
    g
}

fn report_kinds(data: &Value) -> Vec<String> {
    let mut k: Vec<String> = data["report"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|r| r.get("kind").and_then(Value::as_str).map(str::to_owned))
        .collect();
    k.sort();
    k
}

fn check_summary(root: &Path, want: i32, args: &[&str]) -> Value {
    let (code, full) = check_json(root, args);
    let (summary_code, short) = check_json(root, &[args, &["--summary"]].concat());
    assert_eq!(code, want, "{full}");
    assert_eq!(code, summary_code, "{short}");
    let mut expected = full.clone();
    let report = expected.as_object_mut().unwrap().remove("report").unwrap();
    let mut counts = BTreeMap::new();
    for item in report.as_array().unwrap() {
        *counts.entry(item["kind"].as_str().unwrap()).or_insert(0) += 1;
    }
    expected["reportCounts"] = json!(counts);
    assert_eq!(short, expected);
    let (text_code, text, err) = run_spec(root, &[&["check", "--summary"], args].concat());
    assert_eq!(text_code, want, "stdout={text}\nstderr={err}");
    assert!(!text.contains("report:\n"));
    for error in full["errors"].as_array().unwrap() {
        assert!(text.contains(error["message"].as_str().unwrap()), "{text}");
    }
    if !counts.is_empty() {
        assert!(text.contains("--summary"), "{text}");
    }
    full
}

#[test]
fn summary_counts_advice_and_keeps_failures_in_products_and_specs() {
    let tmp = tempfile::tempdir().unwrap();
    let spec = make_built_spec(tmp.path());
    check_summary(&spec, 0, &[]);
    let product = make_product(
        tmp.path(),
        &spec,
        json!({"components":["core"]}),
        &[("a.md", b"spec[ref session.fuel.stop+2]\n")],
        true,
    );
    let full = check_summary(&product, 0, &[]);
    assert!(!full["report"].as_array().unwrap().is_empty());
    let (code, _, _) = run_spec(&product, &["check", "--summary", "--all"]);
    assert_eq!(code, 2);
    git(&product, &["init", "-q"]);
    git_commit_all(&product, "Baseline");
    write_file(
        &product,
        "a.md",
        "spec[ref session.fuel.stop]\nspec[ref unknown.id]\n",
    );
    let stale = check_summary(&product, 1, &["--diff-base", "HEAD"]);
    assert!(stale["errors"].as_array().unwrap().len() >= 2);
    let (_, text, _) = run_spec(&product, &["check", "--summary"]);
    assert!(
        text.contains("a.md:1") && text.contains("spec[ref session.fuel.stop+2]"),
        "{text}"
    );
    assert!(text.contains("a.md:2"));
    write_file(&product, "a.md", "spec[ref session.fuel.stop+2]\n");
    check_summary(&product, 0, &["--diff-base", "HEAD"]);
    write_file(&product, ".spec/lock.json", "{");
    check_summary(&product, 2, &[]);
    let index = std::fs::read_to_string(spec.join("index.json")).unwrap();
    write_file(&spec, "index.json", format!("{index}\n"));
    check_summary(&spec, 1, &[]);
    write_file(&spec, "index.json", "{}\n");
    check_summary(&spec, 2, &[]);
}

#[test]
fn a_summary_interrupted_after_a_stale_reference_is_an_output_error() {
    let tmp = tempfile::tempdir().unwrap();
    let spec = make_built_spec(tmp.path());
    let product = make_product(
        tmp.path(),
        &spec,
        json!({"components":["core"]}),
        &[("a.md", b"spec[ref session.fuel.stop+2]\n")],
        true,
    );
    write_file(&product, "a.md", "spec[ref session.fuel.stop]\n");
    assert_eq!(run_spec(&product, &["check"]).0, 1);
    for json in [false, true] {
        let (read, write) = std::io::pipe().unwrap();
        drop(read);
        let mut check = Command::new(cumulus_bin());
        check.args(["spec", "check", "--summary"]);
        if json {
            check.arg("--json");
        }
        let output = check.current_dir(&product).stdout(write).output().unwrap();
        assert_eq!(output.status.code(), Some(2));
        assert!(!output.stderr.is_empty());
    }
}

#[test]
fn spec_build_is_deterministic_ignores_wrapping_and_verifies_check_flag() {
    let tmp = tempfile::tempdir().unwrap();
    let spec = make_built_spec(tmp.path());
    let first = std::fs::read_to_string(spec.join("index.json")).unwrap();
    let data: Value = serde_json::from_str(&first).unwrap();
    assert_eq!(data["format"], 1);
    assert_eq!(data["statements"]["session.fuel.stop"]["version"], 2);
    assert_eq!(
        data["statements"]["session.fuel.stop"]["was"],
        json!(["session.budget.stop"])
    );

    // Rebuilding produces identical bytes; --check passes.
    let (code, out, _) = run_spec(&spec, &["build", "--check"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("index.json is current: 3 terms, 5 statements"));

    // Line-wrapping changes in a statement body keep the exact same normalized hash.
    let before_hash = data["statements"]["naming.site.only"]["hash"]
        .as_str()
        .unwrap()
        .to_owned();
    write_file(
        &spec,
        "behaviour/main.md",
        SAMPLE_BEHAVIOUR.replace(
            "The site MUST use glossary terms.",
            "The site MUST\n   use glossary   terms.",
        ),
    );
    assert_eq!(run_spec(&spec, &["build"]).0, 0);
    let after: Value =
        serde_json::from_str(&std::fs::read_to_string(spec.join("index.json")).unwrap()).unwrap();
    assert_eq!(after["statements"]["naming.site.only"]["hash"], before_hash);

    // Modifying glossary without rebuilding makes `build --check` exit 1.
    write_file(
        &spec,
        "glossary.md",
        SAMPLE_GLOSSARY.replace(
            "One conversation with a harness.",
            "One conversation on a harness.",
        ),
    );
    let (code, out, _) = run_spec(&spec, &["build", "--check"]);
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("index.json differs from a fresh build"));
}

#[test]
fn spec_aliases_follow_one_successor_even_after_an_editorial_rebuild() {
    let tmp = tempfile::tempdir().unwrap();
    let spec = make_built_spec(tmp.path());
    let alias = "- was: session.budget.stop\n";
    let unclaimed = SAMPLE_BEHAVIOUR.replace(alias, "");
    let transfer = format!("{unclaimed}{alias}");
    let reuse = format!(
        "{unclaimed}\nspec[session.budget.stop]\nA session MUST start.\n- status: accepted\n- source: owner 2026-12-07\n- applies: core\n- evidence: test\n"
    );
    let original = std::fs::read(spec.join("index.json")).unwrap();
    for body in [&transfer, &reuse] {
        write_file(&spec, "behaviour/main.md", body);
        let (code, out, _) = run_spec(&spec, &["build", "--editorial"]);
        assert_eq!(code, 1, "{out}");
        assert!(out.contains("former id session.budget.stop"), "{out}");
        assert_eq!(std::fs::read(spec.join("index.json")).unwrap(), original);
    }
    let retired = SAMPLE_BEHAVIOUR.replace(
        "the budget.\n- status: accepted",
        "the budget.\n- status: retired\n- replaced-by: naming.site.only",
    );
    write_file(&spec, "behaviour/main.md", retired);
    assert_eq!(run_spec(&spec, &["build"]).0, 0);

    // A fresh build without the old index cannot erase the Git comparison.
    git(&spec, &["init", "-q"]);
    git_commit_all(&spec, "before");
    std::fs::remove_file(spec.join("index.json")).unwrap();
    write_file(&spec, "behaviour/main.md", transfer);
    assert_eq!(run_spec(&spec, &["build"]).0, 0);
    let (code, out, _) = run_spec(&spec, &["check", "--diff-base", "HEAD"]);
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("former id session.budget.stop"), "{out}");
}

#[test]
fn spec_aliases_cannot_merge_statements_in_either_order() {
    let tmp = tempfile::tempdir().unwrap();
    let spec = make_built_spec(tmp.path());
    git(&spec, &["init", "-q"]);
    git_commit_all(&spec, "before");
    let original = std::fs::read(spec.join("index.json")).unwrap();
    let (without_site, _) = SAMPLE_BEHAVIOUR
        .split_once("spec[naming.site.only]")
        .unwrap();
    for (current, former) in [
        ("session.fuel.stop", "naming.site.only"),
        (
            "session.fuel.halt",
            "session.fuel.stop\n- was: naming.site.only",
        ),
        (
            "session.fuel.halt",
            "naming.site.only\n- was: session.fuel.stop",
        ),
    ] {
        let body = without_site
            .replace("session.fuel.stop+2", &format!("{current}+2"))
            .replace("the budget.", "the limit.")
            .replace("core, tui", "tui")
            .replace(
                "- was: session.budget.stop",
                &format!("- was: session.budget.stop\n- was: {former}"),
            );
        write_file(&spec, "behaviour/main.md", body);
        let (code, out, _) = run_spec(&spec, &["build", "--editorial"]);
        assert_eq!(code, 1, "{out}");
        assert!(out.contains("naming.site.only, session.fuel.stop"), "{out}");
        assert_eq!(std::fs::read(spec.join("index.json")).unwrap(), original);
        std::fs::remove_file(spec.join("index.json")).unwrap();
        assert_eq!(run_spec(&spec, &["build"]).0, 0);
        let (code, out, _) = run_spec(&spec, &["check", "--diff-base", "HEAD"]);
        assert_eq!(code, 1, "{out}");
        assert!(out.contains("combines previous ids"), "{out}");
        assert!(!out.contains("report:"), "{out}");
        std::fs::write(spec.join("index.json"), &original).unwrap();
    }
}

#[test]
fn spec_editorial_version_ratchets_and_rename_chains() {
    let tmp = tempfile::tempdir().unwrap();
    let spec = make_built_spec(tmp.path());
    let orig: Value =
        serde_json::from_str(&std::fs::read_to_string(spec.join("index.json")).unwrap()).unwrap();
    let old_hash = orig["statements"]["naming.site.only"]["hash"]
        .as_str()
        .unwrap()
        .to_owned();

    // Wording change at version 1 fails without --editorial.
    write_file(
        &spec,
        "behaviour/main.md",
        SAMPLE_BEHAVIOUR.replace(
            "The site MUST use glossary terms.",
            "The site MUST use the glossary's terms.",
        ),
    );
    let (code, out, _) = run_spec(&spec, &["build"]);
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("text of naming.site.only changed at version 1"));

    // With --editorial, the former hash is recorded and `spec check` passes.
    assert_eq!(run_spec(&spec, &["build", "--editorial"]).0, 0);
    let updated: Value =
        serde_json::from_str(&std::fs::read_to_string(spec.join("index.json")).unwrap()).unwrap();
    assert_eq!(
        updated["statements"]["naming.site.only"]["editorial"],
        json!([old_hash])
    );
    assert_eq!(run_spec(&spec, &["check"]).0, 0);

    // Lowering a version fails.
    write_file(
        &spec,
        "behaviour/main.md",
        SAMPLE_BEHAVIOUR.replace("spec[session.fuel.stop+2]", "spec[session.fuel.stop]"),
    );
    let (code, out, _) = run_spec(&spec, &["build"]);
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("went from version 2 back to 1"));

    // Starting a brand-new statement above version 1 fails when index.json exists.
    write_file(
        &spec,
        "behaviour/main.md",
        format!(
            "{SAMPLE_BEHAVIOUR}\nspec[naming.new.rule+2]\nThe site MUST be fast.\n- status: accepted\n- source: owner 2026-12-07\n- applies: web\n- evidence: test\n"
        ),
    );
    let (code, out, _) = run_spec(&spec, &["build"]);
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("new statement naming.new.rule starts at version 2"));

    // Restore original index.json before testing statement removal and multi-step renames.
    write_file(&spec, "behaviour/main.md", SAMPLE_BEHAVIOUR);
    assert_eq!(run_spec(&spec, &["build", "--editorial"]).0, 0);

    // Removing a statement fails; renaming with `was:` passes and requires keeping all older `was:` IDs.
    let without_site = SAMPLE_BEHAVIOUR
        .split("spec[naming.site.only]")
        .next()
        .unwrap();
    write_file(&spec, "behaviour/main.md", without_site);
    let (code, out, _) = run_spec(&spec, &["build"]);
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("statement naming.site.only was removed"));

    // Second rename on session.fuel.stop (which already had `was: session.budget.stop`) must keep both.
    let dropped_oldest = SAMPLE_BEHAVIOUR
        .replace("spec[session.fuel.stop+2]", "spec[session.fuel.halt+2]")
        .replace("- was: session.budget.stop", "- was: session.fuel.stop");
    write_file(&spec, "behaviour/main.md", dropped_oldest);
    let (code, out, _) = run_spec(&spec, &["build"]);
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("former id session.budget.stop"));

    let kept_both = SAMPLE_BEHAVIOUR
        .replace("spec[session.fuel.stop+2]", "spec[session.fuel.halt+2]")
        .replace(
            "- was: session.budget.stop",
            "- was: session.fuel.stop\n- was: session.budget.stop",
        );
    write_file(&spec, "behaviour/main.md", kept_both);
    assert_eq!(run_spec(&spec, &["build"]).0, 0);
}

#[test]
fn spec_entry_syntax_decisions_segments_and_retired_words_in_spec() {
    let tmp = tempfile::tempdir().unwrap();
    let spec = make_built_spec(tmp.path());

    // Fenced examples and UTF-8 BOM pass.
    write_file(
        &spec,
        "behaviour/bom.md",
        "\u{feff}## Notes\n\n```markdown\nspec[bad.fenced.example]\nIgnored.\n```\n\nspec[naming.bom.rule]\nThe site MUST NOT say \"account\" or \u{201c}tasks\u{201d}, except for a provider account.\n- status: accepted\n- source: owner 2026-12-07\n- applies: web\n- evidence: test\n- note: old word account is allowed in notes\n",
    );
    assert_eq!(run_spec(&spec, &["build"]).0, 0);

    // Indented marker exits 2 (malformed).
    write_file(
        &spec,
        "behaviour/bad.md",
        "  spec[naming.indented.rule]\nText.\n- status: accepted\n- source: owner 2026-12-07\n- applies: web\n- evidence: none\n",
    );
    let (code, out, _) = run_spec(&spec, &["build"]);
    assert_eq!(code, 2, "{out}");
    assert!(out.contains("column 0"));
    std::fs::remove_file(spec.join("behaviour/bad.md")).unwrap();

    // Language & repository segments and unquoted retired words fail with exit 1.
    write_file(
        &spec,
        "behaviour/rules.md",
        "spec[naming.app.rust]\nThe site MUST list each account.\n- status: accepted\n- source: owner 2026-12-07\n- applies: web\n- evidence: none\n",
    );
    let (code, out, _) = run_spec(&spec, &["build"]);
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("segment \"app\" of naming.app.rust names a repository"));
    assert!(out.contains("segment \"rust\" of naming.app.rust names a language"));
    assert!(out.contains("retired name \"account\" in spec[naming.app.rust]"));
    std::fs::remove_file(spec.join("behaviour/rules.md")).unwrap();

    // Invalid UTF-8 reports file and line with exit 2.
    write_file(&spec, "behaviour/nonutf8.md", b"line1\nCaf\xe9\n");
    let (code, data) = check_json(&spec, &[]);
    assert_eq!(code, 2, "{data}");
    assert_eq!(data["errors"][0]["file"], "behaviour/nonutf8.md");
    assert_eq!(data["errors"][0]["line"], 2);
}

#[test]
fn product_retired_words_lookaround_ignores_exceptions_and_skipped_files() {
    let tmp = tempfile::tempdir().unwrap();
    let spec = make_built_spec(tmp.path());

    let files: &[(&str, &[u8])] = &[
        (
            "src/lib.rs",
            b"struct AccountRecord { account_id: u32 }\n\
              fn run() {\n\
                  tokio::task::spawn(async {});\n\
                  Task { await store.focusTask(task) }\n\
                  reaperTask?.cancel();\n\
              }\n\
              // accountant and multitask and subtasks do not count\n",
        ),
        (
            "docs/auth.md",
            b"Sign in with your GitHub account or provider account, then check account_settings.\n",
        ),
        ("src/tasks/runner.rs", b"fn ok() {}\n"),
        ("fixtures/v1.json", b"{\"account\": 1, \"task\": 2}\n"),
        ("assets/icon.bin", b"account\0account"),
    ];

    let repo_cfg = json!({
        "components": ["core"],
        "exceptions": [
            {"name": "account", "path": "fixtures/**", "reason": "wire v1 is frozen"}
        ]
    });
    let product = make_product(tmp.path(), &spec, repo_cfg, files, true);

    let ledger: Value =
        serde_json::from_str(&std::fs::read_to_string(product.join(".spec/ledger.json")).unwrap())
            .unwrap();
    // Account counts: AccountRecord (1) + account_id (1) in src/lib.rs + account_settings (1) in docs/auth.md = 3
    // (GitHub account & provider account ignored by regex; fixtures/v1.json excepted; assets/icon.bin skipped as binary).
    // Task counts: focusTask (1) + task (1) in src/lib.rs + src/tasks/ directory name at line 0 (1) + fixtures/v1.json task (1) = 4
    // (tokio::task, Task { ... }, and reaperTask?.cancel() ignored by lookaround regexes).
    assert_eq!(ledger["names"], json!({"account": 3, "task": 4}));

    let (code, data) = check_json(&product, &[]);
    assert_eq!(code, 0, "{data}");
    assert_eq!(data["summary"]["names"]["account"]["excepted"], 1);
    assert!(report_kinds(&data).contains(&"skipped".to_owned()));

    // Verify `uses` text and JSON modes (including --lines).
    let (ucode, uout, _) = run_spec(&product, &["uses", "account"]);
    assert_eq!(ucode, 0, "{uout}");
    assert!(uout.contains("account: 3, 1 more excepted"), "{uout}");
    assert!(uout.contains("2  src/lib.rs"), "{uout}");
    assert!(uout.contains("1  docs/auth.md"), "{uout}");

    let (ujcode, ujout, _) = run_spec(&product, &["uses", "task", "--lines", "--json"]);
    assert_eq!(ujcode, 0, "{ujout}");
    let ujson: Value = serde_json::from_str(&ujout).unwrap();
    assert_eq!(ujson["uses"][0]["count"], 4);
    assert_eq!(ujson["uses"][0]["lines"].as_array().unwrap().len(), 4);

    // Exception without a reason fails gate 7.
    write_file(
        &product,
        ".spec/repo.json",
        serde_json::to_string_pretty(&json!({
            "components": ["core"],
            "exceptions": [{"name": "account", "path": "fixtures/**"}]
        }))
        .unwrap(),
    );
    let (code, data) = check_json(&product, &[]);
    assert_eq!(code, 1);
    assert_eq!(gates(&data), vec!["7"]);
}

#[test]
fn product_markers_versions_renames_evidence_and_ledger_tighten() {
    let tmp = tempfile::tempdir().unwrap();
    let spec = make_built_spec(tmp.path());

    let repo_cfg = json!({
        "components": ["core", "tui"],
        "evidence": {
            "session.rotation.no-stale-stop": [
                {"kind": "budget", "file": "budgets.json", "key": "rotate_us"}
            ]
        }
    });
    let files: &[(&str, &[u8])] = &[
        ("budgets.json", br#"{"limits": {"rotate_us": 50}}"#),
        (
            "src/core.rs",
            b"// spec[impl session.rotation.no-stale-stop]\n\
              // spec[verify session.rotation.no-stale-stop]\n\
              // spec[impl session.fuel.stop+2]\n\
              // spec[verify session.fuel.stop+2]\n\
              let x = spec[key]; let y = myspec[impl bad.id]; // \xc3\xa9spec[impl bad.id]\n\
              let old_account = 1;\n",
        ),
    ];
    let product = make_product(tmp.path(), &spec, repo_cfg, files, true);

    let (code, data) = check_json(&product, &[]);
    assert_eq!(code, 0, "{data}");

    // Both statements in scope are verified and recorded in ledger.json.
    let (scode, sout, _) = run_spec(&product, &["status", "--json"]);
    assert_eq!(scode, 0, "{sout}");
    let sjson: Value = serde_json::from_str(&sout).unwrap();
    let by_id: BTreeMap<&str, &Value> = sjson["statements"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| (r["id"].as_str().unwrap(), r))
        .collect();
    assert_eq!(
        by_id["session.rotation.no-stale-stop"]["components"]["core"],
        "verified"
    );
    assert_eq!(by_id["session.fuel.stop"]["components"]["tui"], "verified");

    // Test terms, show (retired name + former ID), and find.
    let (tcode, tout, _) = run_spec(&product, &["terms", "--json"]);
    assert_eq!(tcode, 0);
    let tjson: Value = serde_json::from_str(&tout).unwrap();
    assert_eq!(tjson["terms"].as_array().unwrap().len(), 3);

    let (shcode, shout, _) = run_spec(&product, &["show", "session.budget.stop"]);
    assert_eq!(shcode, 0);
    assert!(shout.contains("session.budget.stop was renamed to session.fuel.stop"));

    let (shcode2, shout2, _) = run_spec(&product, &["show", "account"]);
    assert_eq!(shcode2, 0);
    assert!(shout2.contains("\"account\" is a retired name; the term is harness"));

    let (fcode, fout, _) = run_spec(&product, &["find", "router", "plan"]);
    assert_eq!(fcode, 0);
    assert!(fout.contains("spec[routing.plan.store]"));

    // Remove the retired word and tighten the ledger.
    write_file(
        &product,
        "src/core.rs",
        b"// spec[impl session.rotation.no-stale-stop]\n\
          // spec[verify session.rotation.no-stale-stop]\n\
          // spec[impl session.fuel.stop+2]\n\
          // spec[verify session.fuel.stop+2]\n",
    );
    let (lcode, lout, _) = run_spec(&product, &["ledger", "--tighten"]);
    assert_eq!(lcode, 0, "{lout}");
    assert!(lout.contains("account: 1 -> 0"), "{lout}");

    // Exercise marker failures (gates 2 & 3) and lost verification/evidence (gates 5 & 6).
    write_file(&product, "budgets.json", br#"{"limits": {"other": 1}}"#);
    write_file(
        &product,
        "src/core.rs",
        b"// spec[verify session.rotation.no-stale-stop]\n\
          // spec[impl session.fuel.stop]\n\
          // spec[impl session.fuel.stop+9]\n\
          // spec[impl session.budget.stop]\n\
          // spec[ref routing.old.rule]\n\
          // spec[impl unknown.area.claim]\n",
    );
    let (code, data) = check_json(&product, &[]);
    assert_eq!(code, 1, "{data}");
    // Gate 2: +9 future, renamed session.budget.stop, retired routing.old.rule, unknown.area.claim
    // Gate 3: stale v1 session.fuel.stop
    // Gate 5: missing key rotate_us in budgets.json
    // Gate 6: both verified statements lost verification
    assert_eq!(gates(&data), vec!["2", "2", "2", "2", "3", "5", "6", "6"]);
}

#[test]
fn git_diff_base_ratchets_in_spec_and_product_repositories() {
    let tmp = tempfile::tempdir().unwrap();
    let spec = make_built_spec(tmp.path());
    git(&spec, &["init", "-q"]);
    git_commit_all(&spec, "initial spec");

    // Editorial edit in spec repo passes `--diff-base HEAD` and reports `wording`.
    write_file(
        &spec,
        "behaviour/main.md",
        SAMPLE_BEHAVIOUR.replace(
            "The site MUST use glossary terms.",
            "The site MUST use only glossary terms.",
        ),
    );
    assert_eq!(run_spec(&spec, &["build", "--editorial"]).0, 0);
    let (scode, sdata) = check_json(&spec, &["--diff-base", "HEAD"]);
    assert_eq!(scode, 0, "{sdata}");
    assert!(report_kinds(&sdata).contains(&"wording".to_owned()));
    git_commit_all(&spec, "editorial spec update");

    // Product repo in git.
    let product = make_product(
        tmp.path(),
        &spec,
        json!({"components": ["core", "tui"]}),
        &[(
            "src/lib.rs",
            b"struct AccountRecord;\n// spec[impl session.fuel.stop+2]\n// spec[verify session.fuel.stop+2]\n",
        )],
        false,
    );
    git(&product, &["init", "-q"]);
    git_commit_all(&product, "initial files");
    assert_eq!(run_spec(&product, &["ledger", "--init"]).0, 0);
    git_commit_all(&product, "recorded ledger");

    // Adding a retired word on a new line points directly at the added line with rename suggestion.
    write_file(
        &product,
        "src/lib.rs",
        b"struct AccountRecord;\n// spec[impl session.fuel.stop+2]\n// spec[verify session.fuel.stop+2]\nfn load(account_id: u32) {}\n",
    );
    let (code, data) = check_json(&product, &["--diff-base", "HEAD"]);
    assert_eq!(code, 1, "{data}");
    assert_eq!(data["errors"][0]["file"], "src/lib.rs");
    assert_eq!(data["errors"][0]["line"], 4);
    assert_eq!(data["errors"][0]["gate"], "4");
    assert!(
        data["errors"][0]["fix"]
            .as_str()
            .unwrap()
            .contains("rename to harness_id")
    );

    // Raising the ledger count manually passes plain `check` but fails `check --diff-base HEAD`.
    write_file(
        &product,
        ".spec/ledger.json",
        serde_json::to_string_pretty(&json!({
            "names": {"account": 5, "task": 0},
            "verified": ["session.fuel.stop"]
        }))
        .unwrap(),
    );
    assert_eq!(check_json(&product, &[]).0, 0);
    let (code, data) = check_json(&product, &["--diff-base", "HEAD"]);
    assert_eq!(code, 1, "{data}");
    assert!(
        data["errors"][0]["message"]
            .as_str()
            .unwrap()
            .contains("rose from 1 to 5 since HEAD")
    );

    // Syncing a new spec commit reports `pinned-spec` changes under `--diff-base HEAD`.
    write_file(
        &product,
        "src/lib.rs",
        b"struct AccountRecord;\n// spec[impl session.fuel.stop+2]\n// spec[verify session.fuel.stop+2]\n",
    );
    write_file(
        &product,
        ".spec/ledger.json",
        serde_json::to_string_pretty(&json!({
            "names": {"account": 1, "task": 0},
            "verified": ["session.fuel.stop"]
        }))
        .unwrap(),
    );
    write_file(
        &spec,
        "behaviour/extra.md",
        "spec[routing.fast.path]\nThe router MUST choose an eligible harness.\n- status: accepted\n- source: owner 2026-12-07\n- applies: core\n- evidence: none\n",
    );
    assert_eq!(run_spec(&spec, &["build"]).0, 0);
    assert_eq!(
        run_spec(
            &product,
            &[
                "sync",
                spec.join("index.json").to_str().unwrap(),
                "--commit",
                COMMIT_B
            ]
        )
        .0,
        0
    );
    let (code, data) = check_json(&product, &["--diff-base", "HEAD"]);
    assert_eq!(code, 0, "{data}");
    assert!(report_kinds(&data).contains(&"pinned-spec".to_owned()));
}

fn copy_dir_read_only(src: &Path, dst: &Path) {
    std::fs::create_dir_all(dst).unwrap();
    for entry in std::fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
        let ft = entry.file_type().unwrap();
        let target = dst.join(entry.file_name());
        if ft.is_dir() {
            copy_dir_read_only(&entry.path(), &target);
        } else if ft.is_file() {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

#[test]
fn vapor_spec_compatibility_on_temp_copy() {
    let tmp = tempfile::tempdir().unwrap();
    let sibling_vapor_spec = std::env::var_os("VAPOR_SPEC_DIR")
        .map(PathBuf::from)
        .inspect(|path| {
            assert!(
                is_spec_repository(path),
                "VAPOR_SPEC_DIR must point to a specification checkout: {}",
                path.display()
            );
        })
        .or_else(|| {
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .parent()
                .map(|p| p.join("vapor-spec"))
        });

    if let Some(ref real_spec) = sibling_vapor_spec
        && is_spec_repository(real_spec)
    {
        // Copy real vapor-spec inputs into an isolated tempdir (strictly read-only on ../vapor-spec)
        // and verify byte-for-byte index.json parity and 0-error spec check!
        let copy = tmp.path().join("vapor-spec-copy");
        std::fs::create_dir_all(&copy).unwrap();
        for file in ["components.json", "glossary.md", "index.json"] {
            std::fs::copy(real_spec.join(file), copy.join(file)).unwrap();
        }
        for dir in ["behaviour", "decisions"] {
            if real_spec.join(dir).is_dir() {
                copy_dir_read_only(&real_spec.join(dir), &copy.join(dir));
            }
        }
        let expected_bytes = std::fs::read(copy.join("index.json")).unwrap();
        let (bcode, bout, berr) = run_spec(&copy, &["build", "--check"]);
        assert_eq!(bcode, 0, "stdout={bout}\nstderr={berr}");
        let (ccode, cdata) = check_json(&copy, &[]);
        assert_eq!(ccode, 0, "{cdata}");
        assert!(cdata["ok"].as_bool().unwrap());

        // Rebuild from scratch and confirm exact byte-for-byte identity.
        let (wcode, wout, werr) = run_spec(&copy, &["build"]);
        assert_eq!(wcode, 0, "stdout={wout}\nstderr={werr}");
        let rebuilt_bytes = std::fs::read(copy.join("index.json")).unwrap();
        assert_eq!(
            rebuilt_bytes, expected_bytes,
            "rebuilt index.json bytes differed"
        );
    } else {
        // Fallback self-contained fixture when ../vapor-spec is not checked out alongside Cumulus.
        let spec = make_built_spec(tmp.path());
        let parsed = load_spec(&spec).unwrap();
        assert!(parsed.problems.is_empty());
        let (ccode, cdata) = check_json(&spec, &[]);
        assert_eq!(ccode, 0, "{cdata}");
    }
}

#[test]
fn adversarial_review_regressions() {
    let tmp = tempfile::tempdir().unwrap();

    // 1. Multi-byte UTF-8 after decision number (`# 0001.é`, `# 0001.`, `# 0001.   `):
    //    must reject cleanly with exit 1 instead of slicing mid-codepoint.
    let spec1 = make_built_spec(&tmp.path().join("case1"));
    for bad_heading in ["# 0001.é", "# 0001.", "# 0001.   "] {
        write_file(
            &spec1,
            "decisions/0001-utf8.md",
            format!(
                "{bad_heading}\n\n## Status\n\nproposed\n\n## Context\n\nc\n\n## Decision\n\nd\n\n## Alternatives\n\na\n\n## Consequences\n\nc\n"
            ),
        );
        let (code, data) = check_json(&spec1, &[]);
        assert_eq!(code, 1, "heading {bad_heading:?}: {data}");
        assert!(
            data["errors"]
                .as_array()
                .unwrap()
                .iter()
                .any(|e| e["message"]
                    .as_str()
                    .unwrap_or("")
                    .contains("does not read '0001. Title'")),
            "{data}"
        );
    }

    // 2. Non-ASCII Unicode digits (`٠` U+0660, `٢` U+0662) in dates, decision paths/files/status,
    //    and marker `+N` suffixes: must reject cleanly without panic.
    let spec2 = make_built_spec(&tmp.path().join("case2"));
    write_file(
        &spec2,
        "glossary.md",
        format!(
            "{SAMPLE_GLOSSARY}\nterm[arabic-date]\nEntry with non-ASCII digits.\n- status: proposed\n- since: 000٠-01-01\n- source: owner 000٠-01-01\n"
        ),
    );
    write_file(
        &spec2,
        "decisions/0003-superseded.md",
        "# 0003. Superseded\n\n## Status\n\nsuperseded by 000٠\n\n## Context\n\nc\n\n## Decision\n\nd\n\n## Alternatives\n\na\n\n## Consequences\n\nc\n",
    );
    let (code2, data2) = check_json(&spec2, &[]);
    assert_eq!(code2, 2, "{data2}");
    assert_eq!(data2["errors"].as_array().unwrap().len(), 4, "{data2}");
    write_file(&spec2, "decisions/000٠-bad.md", SAMPLE_DECISION);
    let (code2b, data2b) = check_json(&spec2, &[]);
    assert_eq!(code2b, 2, "{data2b}");

    // 3. Multi-byte UTF-8 strings in `.spec/lock.json` (`"commit": "aéééééééééé"`, `"sha256": "béééééééééé"`):
    //    must truncate by 12 chars (not 12 bytes) across `check`, `check --diff-base`, `status`, and `ledger`.
    let spec_ok = make_built_spec(&tmp.path().join("case3_spec"));
    let prod3 = make_product(
        &tmp.path().join("case3_prod"),
        &spec_ok,
        json!({"components": ["core"]}),
        &[(
            "src/lib.rs",
            "// spec[impl session.fuel.stop+٢]\nfn ok() {}\n".as_bytes(),
        )],
        true,
    );
    git(&prod3, &["init", "-q"]);
    write_file(
        &prod3,
        ".spec/lock.json",
        serde_json::to_string_pretty(&json!({
            "commit": "cééééééééééééé",
            "date": "2026-12-07",
            "sha256": "dééééééééééééé"
        }))
        .unwrap(),
    );
    git_commit_all(&prod3, "base utf8 lock");
    write_file(
        &prod3,
        ".spec/lock.json",
        serde_json::to_string_pretty(&json!({
            "commit": "aééééééééééééé",
            "date": "2026-12-08",
            "sha256": "bééééééééééééé"
        }))
        .unwrap(),
    );
    let (c3_human, out3, err3) = run_spec(&prod3, &["check"]);
    assert_eq!(c3_human, 1, "out={out3}\nerr={err3}");
    assert!(out3.contains("aééééééééééé"), "{out3}");
    let (c3_diff, out3_diff, err3_diff) = run_spec(&prod3, &["check", "--diff-base", "HEAD"]);
    assert_eq!(c3_diff, 1, "out={out3_diff}\nerr={err3_diff}");
    let (c3_status, _, _) = run_spec(&prod3, &["status"]);
    assert_eq!(c3_status, 2);
    let (c3_ledger, _, _) = run_spec(&prod3, &["ledger", "--tighten"]);
    assert_eq!(c3_ledger, 2);

    // 4a. Compile-time OOM defense: nested bounded repeat `(?=a)(((b{1024}){1024}){1024})`
    //     must fail compilation immediately with exit 2 instead of unrolling 1024^3 instructions.
    let spec4_oom = make_built_spec(&tmp.path().join("case4_oom"));
    write_file(
        &spec4_oom,
        "glossary.md",
        format!("{SAMPLE_GLOSSARY}  - ignore: (?=a)(((b{{1024}}){{1024}}){{1024}})\n").replace(
            "  - ignore: (?=a)",
            "\nterm[oom-guard]\nBounded repeat guard.\n- status: ruled\n- since: 2026-12-07\n- source: owner 2026-12-07\n- was: legacymode\n- ignore: (?=a)",
        ),
    );
    let (code_oom, out_oom, err_oom) = run_spec(&spec4_oom, &["build"]);
    assert_eq!(code_oom, 2, "out={out_oom}\nerr={err_oom}");
    assert!(
        out_oom.contains("16384-instruction limit"),
        "expected instruction-limit diagnostic in {out_oom}"
    );

    // 4b. Scan-time O(N^2) defense: `(?=.*z)b*` across a 50 KB single-line file must finish in linear O(|insts| * N) steps.
    let spec4_lin = make_built_spec(&tmp.path().join("case4_lin_spec"));
    write_file(
        &spec4_lin,
        "glossary.md",
        format!(
            "{SAMPLE_GLOSSARY}\nterm[fast-line]\nLine-wide memoized lookaround.\n- status: ruled\n- since: 2026-12-07\n- source: owner 2026-12-07\n- was: oldtoken\n- ignore: (?=.*z)b*\n"
        ),
    );
    assert_eq!(run_spec(&spec4_lin, &["build"]).0, 0);
    let long_line = format!("oldtoken {}\n", "b".repeat(50_000));
    let (spans_50k, work_50k) = IgnorePattern::compile(r"(?=.*z)b*")
        .unwrap()
        .find_nonempty_spans_with_work(long_line.trim_end_matches('\n'));
    assert!(spans_50k.is_empty());
    assert!(
        work_50k <= 25 * long_line.len(),
        "expected linear NFA work (<= {}), got {work_50k}",
        25 * long_line.len()
    );
    let prod4 = make_product(
        &tmp.path().join("case4_lin_prod"),
        &spec4_lin,
        json!({"components": ["core"]}),
        &[("src/huge_line.txt", long_line.as_bytes())],
        true,
    );
    let (code_lin, data_lin) = check_json(&prod4, &[]);
    assert_eq!(code_lin, 0, "{data_lin}");
    assert_eq!(data_lin["summary"]["names"]["oldtoken"]["count"], 1);

    // 5. Fast-Skip 2 digit-prefixed `never:` synonyms (`2nd`) and multi-capital prefixes
    //    (`URLClient` with `was: url` + `never: urlc`, and `URLxserver` with `was: ur` + `was: url`).
    let spec5 = make_built_spec(&tmp.path().join("case5_spec"));
    write_file(
        &spec5,
        "glossary.md",
        format!(
            "{SAMPLE_GLOSSARY}\nterm[ordinal]\nRank label.\n- status: ruled\n- since: 2026-12-07\n- source: owner 2026-12-07\n- never: 2nd\n\nterm[locator]\nResource address.\n- status: ruled\n- since: 2026-12-07\n- source: owner 2026-12-07\n- was: url\n- was: ur\n- never: urlc\n"
        ),
    );
    let (b5, b5_out, b5_err) = run_spec(&spec5, &["build"]);
    assert_eq!(b5, 0, "out={b5_out}\nerr={b5_err}");
    let prod5 = make_product(
        &tmp.path().join("case5_prod"),
        &spec5,
        json!({"components": ["core"]}),
        &[(
            "src/net.rs",
            b"// finish in 2nd place\nstruct URLClient;\nstruct URLxserver;\n",
        )],
        true,
    );
    let (code5, data5) = check_json(&prod5, &["--all"]);
    assert_eq!(code5, 0, "{data5}");
    assert_eq!(data5["summary"]["names"]["url"]["count"], 1, "{data5}");
    assert_eq!(data5["summary"]["names"]["ur"]["count"], 1, "{data5}");
    let found_2nd = data5["report"].as_array().unwrap().iter().any(|r| {
        r.get("kind").and_then(Value::as_str) == Some("synonym")
            && r.get("synonym").and_then(Value::as_str) == Some("2nd")
            && r.get("count").and_then(Value::as_u64) == Some(1)
    });
    assert!(found_2nd, "expected 2nd synonym report in {data5}");
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    #[test]
    fn word_splitter_and_suggest_round_trip_identifiers(
        prefix in "[a-z]{2,6}",
        retired in "[a-z]{3,7}",
        replacement in "[a-z]{3,7}",
        suffix in "[A-Z][a-z]{2,6}",
        is_plural in any::<bool>(),
    ) {
        prop_assume!(prefix != retired && replacement != retired);
        let target_word = if is_plural { plural(&retired) } else { retired.clone() };
        let cap_retired = {
            let mut chs = target_word.chars();
            let first = chs.next().unwrap().to_uppercase().to_string();
            format!("{first}{}", chs.as_str())
        };
        let camel = format!("{prefix}{cap_retired}{suffix}");
        let split = word_list(&camel);
        prop_assert_eq!(split.len(), 3);
        prop_assert_eq!(&split[0], &prefix);
        prop_assert!(matches(&split[1], &retired));
        prop_assert_eq!(&split[2], &suffix.to_lowercase());

        let renamed = suggest(&camel, &retired, &replacement);
        let expected_mid = if is_plural { plural(&replacement) } else { replacement.clone() };
        let cap_new = {
            let mut chs = expected_mid.chars();
            let first = chs.next().unwrap().to_uppercase().to_string();
            format!("{first}{}", chs.as_str())
        };
        prop_assert_eq!(renamed, format!("{prefix}{cap_new}{suffix}"));
    }

    #[test]
    fn scanner_extracts_exact_valid_markers_and_never_panics(
        verb in prop::sample::select(vec!["impl", "verify", "ref"]),
        segs in prop::collection::vec("[a-z][a-z0-9]{1,5}", 2..=4),
        version in 1u64..20,
        noise_before in "[^\\n\\]]{0,12}",
        noise_after in "[^\\n]{0,20}",
    ) {
        prop_assume!(!noise_before.contains("spec["));
        let id = segs.join(".");
        let inner = if version == 1 { id.clone() } else { format!("{id}+{version}") };
        let line = format!("{noise_before}spec[{verb} {inner}]{noise_after}\n");
        let preceded_by_word = noise_before
            .chars()
            .next_back()
            .is_some_and(|c| c.is_alphanumeric() || c == '_');
        let rule = NameRule {
            name: "account".into(),
            term: "harness".into(),
            since: "2026-12-07".into(),
            kept: None,
            ignore: vec![IgnorePattern::compile(r"(?i)provider account").unwrap()],
        };
        let scanner = Scanner::new(vec![rule], vec![("harness".into(), "agent CLI".into())], vec![]);
        let mut res = ScanResult::default();
        scanner.scan_text("src/test.rs", &line, &mut res);
        if preceded_by_word {
            // The generated marker is glued to a preceding word char, so it must not be parsed as a marker.
            prop_assert!(res.markers.iter().all(|m| m.inner != inner || !noise_after.contains("spec[")));
        } else {
            prop_assert!(!res.markers.is_empty());
            prop_assert_eq!(&res.markers[0].verb, verb);
            prop_assert_eq!(&res.markers[0].inner, &inner);
            prop_assert_eq!(parse_marker_id(&res.markers[0].inner).unwrap(), (id.as_str(), version));
        }
    }

    #[test]
    fn blank_quotes_and_entry_parsers_handle_arbitrary_text(
        raw in "[\\PC\\n]{0,240}",
    ) {
        let blanked = blank_quotes(&raw);
        prop_assert_eq!(blanked.len(), raw.len());
        let _ = words(&blanked);
        let _ = parse_terms("glossary.md", &raw);
        let _ = parse_statements("behaviour/prop.md", &raw);
    }

    #[test]
    fn scanner_fast_skips_match_zero_skip_unicode_matcher(
        rule_names in prop::collection::btree_set(
            prop::sample::select(vec!["ht", "http", "lab", "bus", "use", "log", "task"]),
            1..=5,
        ),
        syn_phrases in prop::collection::btree_set(
            prop::sample::select(vec!["2nd", "3rd", "https", "v2", "2nd place", "agent CLI", "label"]),
            1..=4,
        ),
        tokens in prop::collection::vec(
            "(?:[A-Z]{0,4}[a-z]{0,5}[0-9]{0,2}|2nd|3rd|HTTPServer|HTTpserver|Label|labs|buses|uses|ÉLab|élab)",
            1..=20,
        ),
        seps in prop::collection::vec(prop::sample::select(vec![" ", "_", "\n", "::", "/"]), 1..=20),
    ) {
        let mut text = String::new();
        for (i, tok) in tokens.iter().enumerate() {
            if i > 0 {
                text.push_str(seps[i % seps.len()]);
            }
            text.push_str(tok);
        }
        prop_assume!(!text.contains('Ω'));

        let make_rules = || -> Vec<NameRule> {
            rule_names
                .iter()
                .map(|n| NameRule {
                    name: (*n).to_owned(),
                    term: "canonical".into(),
                    since: "2026-12-07".into(),
                    kept: None,
                    ignore: vec![],
                })
                .collect()
        };
        let syms: Vec<(String, String)> = syn_phrases
            .iter()
            .map(|p| ("canonical".to_owned(), (*p).to_owned()))
            .collect();
        let mut syms_with_unicode = syms.clone();
        syms_with_unicode.push(("__sentinel__".into(), "Ω".into()));

        let ascii_scanner = Scanner::new(make_rules(), syms, vec![]);
        let unicode_scanner = Scanner::new(make_rules(), syms_with_unicode, vec![]);

        let mut fast_res = ScanResult::default();
        ascii_scanner.scan_text("src/prop.rs", &text, &mut fast_res);

        let mut ref_res = ScanResult::default();
        unicode_scanner.scan_text("src/prop.rs", &text, &mut ref_res);

        let fast_occ: Vec<_> = fast_res
            .occurrences
            .iter()
            .map(|o| (&o.name, o.line, &o.identifier))
            .collect();
        let ref_occ: Vec<_> = ref_res
            .occurrences
            .iter()
            .map(|o| (&o.name, o.line, &o.identifier))
            .collect();
        prop_assert_eq!(fast_occ, ref_occ, "text={:?}", text);

        let fast_syn: BTreeMap<_, _> = fast_res.synonyms.into_iter().collect();
        let ref_syn: BTreeMap<_, _> = ref_res
            .synonyms
            .into_iter()
            .filter(|((t, _), _)| t != "__sentinel__")
            .collect();
        prop_assert_eq!(fast_syn, ref_syn, "text={:?}", text);
    }
}

#[test]
fn a_hash_cannot_make_an_ambiguous_index_canonical() {
    use cumulus::spec::{check::require_lock, sha256_hex};
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    for raw in [br#"{"id":1,"\u0069d":2}"#.as_slice(), b"\xff", b"{"] {
        write_file(root, ".spec/index.json", raw);
        write_file(
            root,
            ".spec/lock.json",
            json!({"commit":COMMIT_A, "date":"2026-12-07", "sha256":sha256_hex(raw)}).to_string(),
        );
        assert!(require_lock(root).is_err());
    }
}
