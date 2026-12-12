//! Replay one contradictory passage and two harmless edits. All snapshots
//! live in memory. The caller supplies a local Vapor clone with these commits.
use anyhow::{Context, Result, ensure};
use cumulus::{Project, Status, read_revision};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};
use time::OffsetDateTime;

const FEATURE: &str = "61d9761d1ef3acb6be08f668740635957485bf1d";
const FIX: &str = "4cb592244830b0d3f00cb2798da35b1b9f37e9a9";
const GUIDE: &str = "crates/vapor/src/guide.md";
const DOC: &str = "docs/landing.md";
const SOURCE: &str = "crates/vapor/src/land_cli.rs";
const ID: &str = "land.forges";

fn project(mut files: BTreeMap<String, String>, claim: &Value, docs: &[&str]) -> Result<Project> {
    let registry = json!({"version": 1, "documents": docs, "claims": {(ID): claim}});
    files.insert("cumulus.json".into(), registry.to_string());
    Project::from_files(files)
}

fn contradiction(repo: &Path) -> Result<()> {
    let date = OffsetDateTime::now_utc().date();
    let docs = [DOC, GUIDE];
    let claim = json!({
        "statement": "The command accepts only github.com pull requests.",
        "review": "Compare the limitations with the supported hosts in CLI help.",
        "sources": [{"path": SOURCE}],
        "targets": [{"path": DOC, "quote": "GitHub only"}],
        "terms": ["on `github.com`"]
    });
    let snapshot = |rev: &str| read_revision(repo, rev, &[SOURCE, DOC, GUIDE]);
    let before = snapshot(&format!("{FEATURE}^"))?;
    let control =
        project(before.clone(), &claim, &docs)?.affected_by_files(date, before.clone())?;
    ensure!(
        control.pending().next().is_none(),
        "the initial snapshot must pass"
    );
    let changed = project(snapshot(FEATURE)?, &claim, &docs)?.affected_by_files(date, before)?;
    let row = changed.row(ID)?;
    ensure!(
        row.status == Status::Review
            && row.occurrences.len() == 1
            && row.occurrences[0].line == 179
    );
    let candidates = changed.candidates()?;
    ensure!(candidates.len() == 1 && candidates[0].line == 25 && candidates[0].path == GUIDE);
    println!("{DOC}:179  {}", row.occurrences[0].text);
    println!("{GUIDE}:25  {}", candidates[0].text);
    let fixed = snapshot(FIX)?;
    let err = project(fixed.clone(), &claim, &docs)?
        .scan()
        .err()
        .context("a removed quote must fail")?;
    ensure!(err.to_string().contains("quote missing"));
    println!("{err}");
    let updated = json!({
        "statement": "The command lists forge support.",
        "review": claim["review"],
        "sources": [{"path": SOURCE, "contains": "vapor land --forges"}],
        "terms": claim["terms"],
        "targets": [
            {"path": DOC, "quote": "Forge capabilities vary by host"},
            {"path": GUIDE, "quote": "lists merge and recall support per forge"}
        ]
    });
    let clean = project(fixed, &updated, &docs)?.scan()?;
    ensure!(clean.pending().next().is_none() && clean.candidates()?.is_empty());
    println!("Both corrected passages match the updated selectors.");
    Ok(())
}

fn controls(repo: &Path) -> Result<()> {
    for (name, revision, expected) in [
        ("Copyright", "d975b48b4545d62193a8f9794742c970d435631f", 0),
        ("Enum order", "cb52dbed8ae82dc8fb01a4e19a31fb3768c822e3", 0),
        ("Forge support", FEATURE, 1),
    ] {
        let before = read_revision(repo, &format!("{revision}^"), &[SOURCE])?;
        let mut after = read_revision(repo, revision, &[SOURCE])?;
        after.insert(
            "guide.md".into(),
            "<!-- claim[land.forges] -->\nGitHub only.".into(),
        );
        let count = |selector: Value| -> Result<usize> {
            let claim = json!({
                "statement": "Only GitHub URLs are accepted.",
                "review": "Check URL parsing.",
                "sources": [selector]
            });
            let p = project(after.clone(), &claim, &["guide.md"])?;
            Ok(
                p.affected_by_files(OffsetDateTime::now_utc().date(), before.clone())?
                    .pending()
                    .count(),
            )
        };
        let whole = count(json!({"path": SOURCE}))?;
        let literal = count(
            json!({"path": SOURCE, "contains": "url.strip_prefix(\"https://github.com/\")"}),
        )?;
        ensure!(
            (whole, literal) == (1, expected),
            "{name}: unexpected review count"
        );
        println!("{name}: whole file {whole}, selected text {literal}");
    }
    Ok(())
}

fn main() -> Result<()> {
    let repo = PathBuf::from(
        std::env::args_os()
            .nth(1)
            .context("supply the path to a full Vapor clone")?,
    );
    contradiction(&repo)?;
    controls(&repo)
}
