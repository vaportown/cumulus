// Exercise the public CLI with independent product pins and tracked source files.
use serde_json::{Value, json};
use std::{fs, path::Path, process::Command};
use tempfile::TempDir;

const RULES: &str = "spec[app.revision.signed]
The app MUST sign each revision.
- status: accepted
- source: owner 2026-12-07
- applies: web
- evidence: test, budget
- critical: yes

spec[app.history.portable]
Each export MUST preserve revision history.
- status: accepted
- source: owner 2026-12-07
- applies: web, core
- evidence: test

spec[app.storage.local]
The app MUST keep a local copy.
- status: proposed
- source: owner 2026-12-07
- applies: web
- evidence: test

spec[app.copy.original]
The app MUST keep the original.
- status: retired
- source: owner 2026-12-07
- applies: web
- evidence: none
- replaced-by: app.storage.local

spec[app.guide.links]
The guide MUST link to the release.
- status: accepted
- source: owner 2026-12-07
- applies: spec, guides
- evidence: test
";

const VERIFY: &str = "// spec[verify app.revision.signed]\n";
const GLOSSARY: &str = "term[app]
A portable program.
- status: ruled
- since: 2026-12-07
- source: owner 2026-12-07
";

fn run(root: &Path, cmd: &mut Command, code: i32) -> String {
    let out = cmd
        .current_dir(root)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(code),
        "{cmd:?}\n{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

fn cli(root: &Path, args: &[&str], code: i32) -> String {
    run(
        root,
        Command::new(env!("CARGO_BIN_EXE_cumulus"))
            .arg("spec")
            .args(args),
        code,
    )
}

fn git(root: &Path, args: &[&str]) -> String {
    run(root, Command::new("git").args(args), 0)
}

fn report(root: &Path, args: &[&str], code: i32) -> Value {
    let mut cmd = vec!["rollup", "--json"];
    cmd.extend_from_slice(args);
    let output = cli(root, &cmd, code);
    let data: Value = serde_json::from_str(&output).unwrap_or_else(|e| panic!("{e}: {output}"));
    assert_eq!(data["ok"], code == 0, "{data}");
    data
}

fn statement<'a>(report: &'a Value, id: &str) -> &'a Value {
    report["statements"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == id)
        .unwrap_or_else(|| panic!("missing {id} in {report}"))
}

fn build(root: &Path, rules: &str) {
    let spec = root.join("spec");
    fs::write(spec.join("behaviour/apps.md"), rules).unwrap();
    cli(&spec, &["build"], 0);
    git(&spec, &["add", "."]);
    git(
        &spec,
        &[
            "-c",
            "user.name=Sample",
            "-c",
            "user.email=test@example.org",
            "commit",
            "-qm",
            "Pin rules",
        ],
    );
}

fn fixture() -> TempDir {
    let tmp = tempfile::tempdir().unwrap();
    let spec = tmp.path().join("spec");
    fs::create_dir_all(spec.join("behaviour")).unwrap();
    git(&spec, &["init", "--quiet", "--template="]);
    fs::write(spec.join("glossary.md"), GLOSSARY).unwrap();
    fs::write(
        spec.join("components.json"),
        json!({"components":{
            "web":{"repositories":["example/site"],"is":"The website"},
            "core":{"repositories":["example/service"],"is":"The server"},
            "spec":{"repositories":["example/rules"],"is":"The specification"},
            "guides":{"repositories":["example/manual"],"is":"The documentation"}
        }})
        .to_string(),
    )
    .unwrap();
    build(tmp.path(), RULES);
    tmp
}

fn product(root: &Path, name: &str, config: Value, source: &str) {
    let dir = root.join(name);
    let spec = root.join("spec");
    fs::create_dir_all(&dir).unwrap();
    git(&dir, &["init", "--quiet", "--template="]);
    let pin = git(&spec, &["rev-parse", "HEAD"]);
    cli(
        &dir,
        &[
            "sync",
            spec.join("index.json").to_str().unwrap(),
            "--commit",
            pin.trim(),
        ],
        0,
    );
    fs::write(dir.join(".spec/repo.json"), config.to_string()).unwrap();
    fs::write(dir.join("test.rs"), source).unwrap();
    git(&dir, &["add", "."]);
    cli(&dir, &["ledger", "--init"], 0);
    git(&dir, &["add", ".spec/ledger.json"]);
}

#[test]
fn local_verification_does_not_cross_a_version_bump() {
    let tmp = fixture();
    let root = tmp.path();
    product(root, "old", json!({"components":["web"]}), VERIFY);
    let v2 = RULES
        .replace("app.revision.signed]", "app.revision.signed+2]")
        .replace("sign each revision.", "sign and timestamp each revision.");
    // The working copy can be ahead of both index.json and its Git commit.
    fs::write(root.join("spec/behaviour/apps.md"), &v2).unwrap();
    let edited = report(root, &["--spec-root", "spec", "--critical", "old"], 0);
    assert_eq!(edited["pin_alignment"]["spec_commit"], Value::Null);
    assert_eq!(edited["pin_alignment"]["aligned"], false);
    assert_eq!(edited["statements"][0]["state"], "missing");
    build(root, &v2);
    product(root, "current", json!({"components":["core"]}), "");
    let local: Value =
        serde_json::from_str(&cli(&root.join("old"), &["status", "--json"], 0)).unwrap();
    let prior = statement(&local, "app.revision.signed");
    assert_eq!(prior["version"], 1);
    assert_eq!(prior["components"]["web"], "verified");

    let stale = report(
        root,
        &[
            "--spec-root",
            "spec",
            "--critical",
            "--require-verified",
            "old",
            "current",
        ],
        1,
    );
    assert_eq!(stale["pin_alignment"]["aligned"], false);
    let head = git(&root.join("spec"), &["rev-parse", "HEAD"]);
    assert_eq!(stale["pin_alignment"]["spec_commit"], head.trim());
    assert_eq!(
        stale["pin_alignment"]["spec_sha256"],
        edited["pin_alignment"]["spec_sha256"]
    );
    assert_eq!(
        stale["statements"],
        json!([{
            "id":"app.revision.signed","status":"accepted","version":2,"critical":true,
            "components":{"web":"missing"},"state":"missing","verify":[],"declared_verified":false
        }])
    );
    assert_eq!(stale["unverified_critical"], json!(["app.revision.signed"]));
    let text = cli(
        &root.join("spec"),
        &[
            "rollup",
            "--critical",
            "--require-verified",
            "../old",
            "../current",
        ],
        1,
    );
    assert!(text.contains("pins: drift across 2 repositories"), "{text}");
    assert!(
        text.contains("app.revision.signed+2  web: missing"),
        "{text}"
    );
    assert!(
        text.contains("failed: 1 statement is unverified in declared components"),
        "{text}"
    );

    // Outside a spec checkout the first product supplies the target pin.
    let old = report(
        root,
        &["--critical", "--require-verified", "old", "current"],
        0,
    );
    assert_eq!(old["statements"][0]["version"], 1);
    assert_eq!(old["statements"][0]["verify"], json!(["old:test.rs:1"]));
    assert_eq!(old["pin_alignment"]["aligned"], false);
}

#[test]
fn best_tracked_proof_wins_across_peers_with_the_same_directory_name() {
    let tmp = fixture();
    let root = tmp.path();
    product(
        root,
        "one/site",
        json!({"components":["web"]}),
        "// spec[impl app.revision.signed]\n",
    );
    product(root, "two/site", json!({"components":["web"]}), "");
    let peer = root.join("two/site");
    fs::write(peer.join("proof.rs"), VERIFY).unwrap();
    let args = ["--critical", "--require-verified", "one/site", "two/site"];
    let untracked = report(root, &args, 1);
    assert_eq!(untracked["statements"][0]["state"], "implemented");
    assert_eq!(untracked["statements"][0]["verify"], json!([]));

    git(&peer, &["add", "proof.rs"]);
    let tracked = report(root, &args, 0);
    assert_eq!(tracked["pin_alignment"]["aligned"], true);
    assert_eq!(
        tracked["components"]["web"],
        json!({
            "declared":true,"repositories":["one/site","two/site"],"total":1,
            "verified":1,"implemented":0,"missing":0,"unpinned":0
        })
    );
    assert_eq!(
        tracked["statements"][0]["verify"],
        json!(["two/site:proof.rs:1"])
    );
    let reversed = report(
        root,
        &["--critical", "--require-verified", "two/site", "one/site"],
        0,
    );
    assert_eq!(tracked["statements"], reversed["statements"]);
}

#[test]
fn an_unpinned_component_changes_coverage_but_does_not_block_declared_components() {
    let tmp = fixture();
    let root = tmp.path();
    let code = format!("{VERIFY}// spec[verify app.history.portable]\n");
    product(root, "site", json!({"components":["web"]}), &code);
    let all = report(root, &["site"], 0);
    assert_eq!(
        all["totals"],
        json!({
            "total":3,"verified":1,"implemented":1,"missing":1,
            "declared_unverified":1,"unverified_critical":0
        })
    );
    assert_eq!(statement(&all, "app.storage.local")["status"], "proposed");
    let history = statement(&all, "app.history.portable");
    assert_eq!(
        history["components"],
        json!({"web":"verified","core":"unpinned"})
    );
    assert_eq!(history["state"], "implemented");
    assert_eq!(history["declared_verified"], true);

    let accepted = report(root, &["--accepted", "--require-verified", "site"], 0);
    assert_eq!(accepted["totals"]["total"], 2);
    assert_eq!(accepted["totals"]["declared_unverified"], 0);
    let core = report(
        root,
        &["--component", "core", "--require-verified", "site"],
        0,
    );
    assert_eq!(core["statements"][0]["state"], "missing");
    assert_eq!(core["statements"][0]["verify"], json!([]));
    assert_eq!(core["components"]["core"]["unpinned"], 1);
    let meta = report(root, &["--component", "spec", "--accepted", "site"], 0);
    assert_eq!(
        meta["filters"],
        json!({"component":"spec","accepted":true,"critical":false})
    );
    assert_eq!(meta["statements"][0]["id"], "app.guide.links");
    assert_eq!(
        meta["statements"][0]["components"],
        json!({"spec":"unpinned"})
    );

    product(
        root,
        "server",
        json!({"components":["core"]}),
        "// spec[impl app.history.portable]\n",
    );
    let both = report(
        root,
        &["--accepted", "--require-verified", "site", "server"],
        1,
    );
    assert_eq!(both["totals"]["declared_unverified"], 1);
    assert_eq!(
        statement(&both, "app.history.portable")["components"],
        json!({"web":"verified","core":"implemented"})
    );
    let web = report(
        root,
        &[
            "--accepted",
            "--component",
            "web",
            "--require-verified",
            "site",
            "server",
        ],
        0,
    );
    assert_eq!(web["totals"]["verified"], 2);
}

#[test]
fn a_broken_evidence_pointer_disqualifies_only_its_own_proof() {
    let tmp = fixture();
    let root = tmp.path();
    let config = json!({"components":["web"],"evidence":{"app.revision.signed":[
        {"kind":"budget","file":"budgets.json","key":"sign_ms"}
    ]}});
    product(
        root,
        "site",
        config,
        &format!("{VERIFY}// spec[impl app.revision.signed]\n"),
    );
    let site = root.join("site");
    let budget = site.join("budgets.json");
    fs::write(&budget, r#"{"other_ms":5}"#).unwrap();
    git(&site, &["add", "budgets.json"]);
    let args = ["--critical", "--require-verified", "site"];
    let broken = report(root, &args, 1);
    assert_eq!(broken["statements"][0]["verify"], json!([]));
    assert_eq!(broken["statements"][0]["state"], "implemented");
    product(root, "peer", json!({"components":["web"]}), VERIFY);
    let peer = report(
        root,
        &["--critical", "--require-verified", "site", "peer"],
        0,
    );
    assert_eq!(peer["statements"][0]["verify"], json!(["peer:test.rs:1"]));
    fs::write(&budget, r#"{"sign_ms":5}"#).unwrap();
    let fixed = report(root, &args, 0);
    assert_eq!(fixed["statements"][0]["verify"], json!(["site:test.rs:1"]));
}

#[test]
fn invalid_inputs_are_errors_without_partial_coverage() {
    let tmp = fixture();
    let root = tmp.path();
    product(root, "site", json!({"components":["web"]}), VERIFY);
    product(root, "peer", json!({"components":["web"]}), VERIFY);
    let error = |args: &[&str]| {
        let result = report(root, args, 2);
        assert_eq!(result["mode"], "error");
        assert_eq!(result["exit"], 2);
        assert_eq!(result["report"], json!([]));
        assert!(result.get("statements").is_none());
        result["errors"][0].clone()
    };
    #[cfg(unix)]
    std::os::unix::fs::symlink(root.join("site"), root.join("alias")).unwrap();
    for alias in [
        "site",
        "./site",
        "peer/../site",
        #[cfg(unix)]
        "alias",
    ] {
        assert!(
            error(&["site", alias])["message"]
                .as_str()
                .unwrap()
                .contains("listed more than once")
        );
    }
    for (args, expected) in [
        (vec!["--component", "unlisted", "site"], "unknown component"),
        (
            vec!["--spec-root", "peer", "site"],
            "is not a vapor-spec repository",
        ),
        (vec!["site", "spec"], "has no .spec directory"),
    ] {
        assert!(error(&args)["message"].as_str().unwrap().contains(expected));
    }
    let dir = root.join("peer/.spec");
    let index = dir.join("index.json");
    let original = fs::read_to_string(&index).unwrap();
    fs::write(&index, format!("{original} ")).unwrap();
    assert_eq!(error(&["site", "peer"])["file"], "peer/.spec/index.json");
    fs::write(&index, original).unwrap();
    fs::write(dir.join("lock.json"), "{}").unwrap();
    assert_eq!(error(&["site", "peer"])["file"], "peer/.spec/lock.json");
}

#[test]
fn missing_git_cannot_turn_an_untracked_note_into_verification() {
    let tmp = fixture();
    let root = tmp.path();
    product(root, "site", json!({"components":["web"]}), "");
    fs::write(root.join("site/untracked.md"), VERIFY).unwrap();
    let args = [
        "rollup",
        "--critical",
        "--require-verified",
        "--json",
        "site",
    ];
    let normal = cli(root, &args, 1);
    let data: Value = serde_json::from_str(&normal).unwrap();
    assert_eq!(data["statements"][0]["state"], "missing");
    let output = Command::new(env!("CARGO_BIN_EXE_cumulus"))
        .current_dir(root)
        .env("PATH", root.join("no-programs"))
        .arg("spec")
        .args(args)
        .output()
        .unwrap();
    assert_eq!(
        output.status.code(),
        Some(2),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    let error: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(error["mode"], "error");
    assert!(error.get("statements").is_none());
    for cmd in ["status", "check"] {
        let result = run(
            &root.join("site"),
            Command::new(env!("CARGO_BIN_EXE_cumulus"))
                .env("PATH", root.join("no-programs"))
                .args(["spec", cmd, "--json"]),
            2,
        );
        assert!(result.contains("could not list tracked files"));
    }
    // The same files in a supplied source archive have no index to consult.
    fs::rename(root.join("site/.git"), root.join("metadata")).unwrap();
    let result = run(
        root,
        Command::new(env!("CARGO_BIN_EXE_cumulus"))
            .env("PATH", root.join("no-programs"))
            .arg("spec")
            .args(args),
        0,
    );
    let data: Value = serde_json::from_str(&result).unwrap();
    assert_eq!(data["statements"][0]["state"], "verified");
}

#[test]
fn a_tracked_directory_replaced_with_a_link_cannot_supply_evidence() {
    let tmp = fixture();
    let root = tmp.path();
    product(root, "site", json!({"components":["web"]}), "");
    let site = root.join("site");
    fs::create_dir(site.join("src")).unwrap();
    fs::write(site.join("src/ui.rs"), VERIFY).unwrap();
    git(&site, &["add", "src/ui.rs"]);
    let args = ["--critical", "--require-verified", "site"];
    assert_eq!(report(root, &args, 0)["statements"][0]["state"], "verified");

    let outside = root.join("external");
    fs::rename(site.join("src"), &outside).unwrap();
    std::os::unix::fs::symlink(outside, site.join("src")).unwrap();
    assert_eq!(report(root, &args, 1)["statements"][0]["state"], "missing");
    let local: Value = serde_json::from_str(&cli(&site, &["status", "--json"], 0)).unwrap();
    assert_eq!(
        statement(&local, "app.revision.signed")["components"]["web"],
        "missing"
    );
}

#[test]
fn malformed_or_other_versions_cannot_verify_the_selected_rule() {
    let tmp = fixture();
    let root = tmp.path();
    product(root, "site", json!({"components":["web"]}), "");
    let args = ["--critical", "--require-verified", "site"];
    let invalid: String = [
        "+0",
        "+1",
        "+01",
        "+02",
        "+2",
        "+2+2",
        "+",
        " ",
        "+18446744073709551616",
    ]
    .iter()
    .map(|suffix| format!("// spec[verify app.revision.signed{suffix}]\n"))
    .collect();
    fs::write(root.join("site/test.rs"), &invalid).unwrap();
    assert_eq!(report(root, &args, 1)["statements"][0]["state"], "missing");
    fs::write(root.join("site/test.rs"), format!("{invalid}{VERIFY}")).unwrap();
    assert_eq!(report(root, &args, 0)["statements"][0]["state"], "verified");
}

#[test]
fn a_case_only_rename_cannot_substitute_for_the_indexed_proof() {
    let tmp = fixture();
    let root = tmp.path();
    product(root, "site", json!({"components":["web"]}), VERIFY);
    let site = root.join("site");
    let args = ["--critical", "--require-verified", "site"];
    fs::rename(site.join("test.rs"), site.join("Test.rs")).unwrap();
    assert_eq!(report(root, &args, 1)["statements"][0]["state"], "missing");
    fs::rename(site.join("Test.rs"), site.join("test.rs")).unwrap();
    assert_eq!(report(root, &args, 0)["statements"][0]["state"], "verified");
}

#[test]
fn pin_checks_bind_to_the_actual_commit_even_when_the_two_local_files_agree() {
    let tmp = fixture();
    let root = tmp.path();
    product(root, "site", json!({"components":["web"]}), VERIFY);
    let site = root.join("site");
    let spec = root.join("spec");
    let check = ["check", "--verify-pin", "../spec", "--json"];
    let original = git(&spec, &["rev-parse", "HEAD"]);
    let v2 = RULES
        .replace("app.revision.signed]", "app.revision.signed+2]")
        .replace("sign each revision.", "sign and timestamp each revision.");
    build(root, &v2);
    let latest = git(&spec, &["rev-parse", "HEAD"]);
    // The committed pin remains usable after HEAD advances and with a dirty worktree.
    fs::write(spec.join("index.json"), "dirty").unwrap();
    cli(&site, &["check"], 0);
    cli(&site, &check, 0);
    let lock_path = site.join(".spec/lock.json");
    let change_commit = |sha: &str| {
        let mut lock: Value = serde_json::from_slice(&fs::read(&lock_path).unwrap()).unwrap();
        lock["commit"] = json!(sha);
        fs::write(&lock_path, lock.to_string()).unwrap();
    };
    change_commit(latest.trim());
    cli(&site, &["check"], 0); // local consistency alone cannot detect this
    let failure: Value = serde_json::from_str(&cli(&site, &check, 1)).unwrap();
    assert_eq!(failure["ok"], false);
    assert!(failure.to_string().contains("differs from the index"));
    git(&spec, &["replace", latest.trim(), original.trim()]);
    cli(&site, &check, 1);
    for bad in [
        "-h",
        "HEAD",
        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        git(&spec, &["rev-parse", "HEAD^{tree}"]).trim(),
    ] {
        change_commit(bad);
        let error: Value = serde_json::from_str(&cli(&site, &check, 2)).unwrap();
        assert_eq!(error["mode"], "error");
    }
    change_commit(original.trim());
    cli(&site, &["check", "--verify-pin", "../spec/behaviour"], 2);
    cli(&site, &["check", "--verify-pin", "../absent"], 2);
    cli(&spec, &["check", "--verify-pin", "."], 2);
    cli(&site, &check, 0);
}

// The marker scan excludes budgets.json. An explicit pointer can still name it.
fn budget_fixture() -> TempDir {
    let tmp = fixture();
    let config = json!({
        "components": ["web"],
        "scan": {"include":["test.rs"]},
        "evidence": {"app.revision.signed":[{"kind":"budget","file":"budgets.json","key":"sign_ms"}]}
    });
    product(tmp.path(), "site", config, VERIFY);
    fs::write(tmp.path().join("site/budgets.json"), r#"{"sign_ms":1}"#).unwrap();
    tmp
}

fn budget_rollup(root: &Path, code: i32) {
    let data = report(root, &["--critical", "--require-verified", "site"], code);
    let rule = statement(&data, "app.revision.signed");
    if code == 0 {
        assert_eq!(rule["verify"], json!(["site:test.rs:1"]));
        assert_eq!(rule["state"], "verified");
    } else {
        assert_eq!(rule["verify"], json!([]));
        assert_eq!(rule["state"], "missing");
    }
}

#[test]
fn rollup_requires_tracked_evidence_even_outside_the_marker_scan() {
    let tmp = budget_fixture();
    let root = tmp.path();
    let site = root.join("site");
    cli(&site, &["check"], 0);
    let local: Value = serde_json::from_str(&cli(&site, &["status", "--json"], 0)).unwrap();
    assert_eq!(
        statement(&local, "app.revision.signed")["components"]["web"],
        "verified"
    );
    budget_rollup(root, 1);
    git(&site, &["add", "budgets.json"]);
    budget_rollup(root, 0);
}

#[test]
fn rollup_accepts_a_regular_evidence_file_in_a_gitless_archive() {
    let tmp = budget_fixture();
    let root = tmp.path();
    fs::rename(root.join("site/.git"), root.join("metadata")).unwrap();
    budget_rollup(root, 0);
}

#[test]
fn rollup_rejects_a_tracked_evidence_path_replaced_with_an_internal_symlink() {
    let tmp = budget_fixture();
    let root = tmp.path();
    let site = root.join("site");
    git(&site, &["add", "budgets.json"]);
    budget_rollup(root, 0);
    let file = site.join("budgets.json");
    fs::rename(&file, site.join("other.json")).unwrap();
    std::os::unix::fs::symlink("other.json", &file).unwrap();
    budget_rollup(root, 1);
}

#[test]
fn rollup_bounds_evidence_reads_at_two_mibibytes() {
    let tmp = budget_fixture();
    let root = tmp.path();
    let site = root.join("site");
    let file = site.join("budgets.json");
    let mut bytes = fs::read(&file).unwrap();
    bytes.resize(2 * 1024 * 1024, b' ');
    fs::write(&file, &bytes).unwrap();
    git(&site, &["add", "budgets.json"]);
    budget_rollup(root, 0);
    bytes.push(b' ');
    fs::write(&file, &bytes).unwrap();
    budget_rollup(root, 1);
}

#[test]
fn rollup_rejects_duplicate_keys_inside_json_evidence_in_either_order() {
    let tmp = budget_fixture();
    let root = tmp.path();
    let site = root.join("site");
    git(&site, &["add", "budgets.json"]);
    for input in [
        r#"{"metrics":{},"metrics":{"sign_ms":1}}"#,
        r#"{"metrics":{"sign_ms":1},"metrics":{}}"#,
    ] {
        fs::write(site.join("budgets.json"), input).unwrap();
        budget_rollup(root, 1);
    }
    fs::write(site.join("budgets.json"), r#"{"metrics":{"sign_ms":1}}"#).unwrap();
    budget_rollup(root, 0);
}

#[test]
fn rollup_rejects_duplicate_config_keys_that_hide_a_broken_pointer() {
    let tmp = budget_fixture();
    let root = tmp.path();
    fs::write(root.join("site/.spec/repo.json"),r#"{
        "components":["web"],
        "evidence":{"app.revision.signed":[{"kind":"budget","file":"missing.json","key":"sign_ms"}]},
        "evidence":{}
    }"#).unwrap();
    let error = report(root, &["--critical", "--require-verified", "site"], 2);
    assert_eq!(error["mode"], "error");
    assert_eq!(error["errors"][0]["file"], "site/.spec/repo.json");
    assert!(error.get("statements").is_none());
}

#[test]
fn verify_pin_rejects_malformed_dates_even_with_the_correct_commit_and_index() {
    let tmp = fixture();
    let root = tmp.path();
    product(root, "site", json!({"components":["web"]}), VERIFY);
    let site = root.join("site");
    let check = ["check", "--verify-pin", "../spec", "--json"];
    cli(&site, &check, 0);
    let file = site.join(".spec/lock.json");
    let mut lock: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    for date in ["bad", "2026-02-29"] {
        lock["date"] = json!(date);
        fs::write(&file, lock.to_string()).unwrap();
        let error: Value = serde_json::from_str(&cli(&site, &check, 2)).unwrap();
        assert_eq!(error["mode"], "error");
        assert_eq!(error["errors"][0]["file"], ".spec/lock.json");
    }
}

#[test]
fn verify_pin_requires_regular_files_under_the_product_directory() {
    let tmp = fixture();
    let root = tmp.path();
    product(root, "site", json!({"components":["web"]}), VERIFY);
    let site = root.join("site");
    let check = ["check", "--verify-pin", "../spec", "--json"];
    for file in [
        ".spec/index.json",
        ".spec/lock.json",
        ".spec/repo.json",
        ".spec/ledger.json",
        ".spec",
    ] {
        let link = site.join(file);
        let saved = root.join("saved");
        fs::rename(&link, &saved).unwrap();
        std::os::unix::fs::symlink(&saved, &link).unwrap();
        let failure: Value = serde_json::from_str(&cli(&site, &check, 2)).unwrap();
        assert_eq!(failure["mode"], "error");
        fs::remove_file(&link).unwrap();
        fs::rename(&saved, &link).unwrap();
    }
    let lock = site.join(".spec/lock.json");
    let bytes = fs::read(&lock).unwrap();
    let mut oversized = bytes.clone();
    oversized.resize(8 * 1024 * 1024 + 1, b' ');
    fs::write(&lock, oversized).unwrap();
    cli(&site, &check, 2);
    fs::write(lock, bytes).unwrap();
    cli(&site, &check, 0);
}

#[test]
fn a_pointer_cannot_rely_on_ambiguous_or_non_utf8_data() {
    let tmp = budget_fixture();
    let root = tmp.path();
    let site = root.join("site");
    git(&site, &["add", "budgets.json"]);
    for bad in [
        br#"{"metrics":{"sign_ms":1,"sign_\u006ds":2}}"#.as_slice(),
        b"{\"sign_ms\":\"\xff\"}",
    ] {
        fs::write(site.join("budgets.json"), bad).unwrap();
        budget_rollup(root, 1);
        cli(&site, &["check"], 1);
    }
    fs::write(
        site.join("budgets.json"),
        br#"{"metrics":{"sign_\u006ds":2}}"#,
    )
    .unwrap();
    budget_rollup(root, 0);
}
