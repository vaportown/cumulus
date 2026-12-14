//! CLI subcommands for `cumulus spec`.

use crate::safe;
use anyhow::Result;
use clap::{Args, Subcommand};
use cumulus::spec::{
    Fatal, Problem, RepoKind, SpecResult,
    check::{
        INDEX_REL, ProductSummary, check_product_with_pin, ledger_command, load_product,
        name_rules, renamed_to, require_lock, sync,
    },
    exit_code, find_root,
    index::{
        IndexData, StatementEntry, TermEntry, is_spec_repository, load_relative_index, load_spec,
        render_index, spec_problems,
    },
    prefix12, render_sorted_json,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};

#[derive(Args)]
pub(crate) struct SpecArgs {
    #[command(subcommand)]
    pub(crate) command: SpecCommand,
}

#[derive(Subcommand)]
pub(crate) enum SpecCommand {
    /// Parse glossary, behaviour, decisions, and components, and write index.json
    Build {
        /// Verify that committed index.json matches a fresh build without writing
        #[arg(long)]
        check: bool,
        /// Record statement text edits at the same version as wording-only changes
        #[arg(long)]
        editorial: bool,
    },
    /// Run spec or product rules and gates
    Check {
        /// Compare against a local Git revision and list added lines or ratchet regressions
        #[arg(long, value_name = "REF")]
        diff_base: Option<String>,
        /// In a product, compare the index with the locked commit in a trusted local spec clone
        #[arg(long, value_name = "DIR")]
        verify_pin: Option<PathBuf>,
        /// List every report item instead of folding long groups
        #[arg(long)]
        all: bool,
        /// Keep every error and fix. Count advisory items instead of listing them.
        #[arg(long, conflicts_with = "all")]
        summary: bool,
    },
    /// List glossary terms with statuses, retired names, and refused synonyms
    Terms,
    /// List counted retired-name uses by file or line
    Uses {
        /// Optional retired name to filter by
        #[arg(value_name = "NAME")]
        name: Option<String>,
        /// Print per-line locations and identifiers
        #[arg(long)]
        lines: bool,
    },
    /// Initialize missing retired-name counts or tighten lowered counts in .spec/ledger.json
    Ledger(LedgerArgs),
    /// Show derived missing, implemented, or verified states for statements
    Status {
        /// List proposed terms and statements awaiting ruling
        #[arg(long)]
        proposed: bool,
    },
    /// Compare implementation and verification markers across product repositories
    Rollup {
        /// Read the target specification from this directory
        #[arg(long, value_name = "DIR")]
        spec_root: Option<PathBuf>,
        /// Select critical statements
        #[arg(long)]
        critical: bool,
        /// Select accepted statements
        #[arg(long)]
        accepted: bool,
        /// Limit the comparison to one component
        #[arg(long, value_name = "NAME")]
        component: Option<String>,
        /// Exit 1 for missing verification in any selected, declared component
        #[arg(long)]
        require_verified: bool,
        /// Product repository directories with .spec pins
        #[arg(required = true, value_name = "REPO", num_args = 1..)]
        repos: Vec<PathBuf>,
    },
    /// Show which platforms have evidence for a feature
    Platforms {
        /// Print the Markdown table (default)
        #[arg(long, conflicts_with = "check")]
        table: bool,
        /// Validate the inventory and print counts
        #[arg(long)]
        check: bool,
        /// Select one feature by ID
        #[arg(long, value_name = "ID")]
        feature: Option<String>,
        /// Select one platform by ID
        #[arg(long, value_name = "ID")]
        platform: Option<String>,
    },
    /// Show one term or statement, resolving retired names and former IDs
    Show {
        #[arg(value_name = "ID_OR_TERM")]
        what: String,
    },
    /// Search terms and statements case-insensitively
    Find {
        #[arg(value_name = "WORDS", required = true, num_args = 1..)]
        words: Vec<String>,
    },
    /// Copy a built index.json into .spec/index.json and write .spec/lock.json
    Sync {
        #[arg(value_name = "INDEX_JSON")]
        index: String,
        #[arg(long, value_name = "SHA")]
        commit: String,
    },
}

#[derive(Args)]
pub(crate) struct LedgerArgs {
    /// Create .spec/ledger.json or record retired names it lacks
    #[arg(long, group = "ledger_mode", required_unless_present = "tighten")]
    pub(crate) init: bool,
    /// Lower recorded counts to match current tracked uses
    #[arg(long, group = "ledger_mode")]
    pub(crate) tighten: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Detail {
    Grouped,
    All,
    Summary,
}

impl SpecCommand {
    fn detail(&self) -> Detail {
        match self {
            Self::Check { summary: true, .. } => Detail::Summary,
            Self::Check { all: true, .. } => Detail::All,
            _ => Detail::Grouped,
        }
    }
}

impl SpecArgs {
    pub(crate) fn run(&self, machine: bool, out: &mut impl Write, status: &mut u8) -> Result<()> {
        let cwd = std::env::current_dir()?;
        let mut decision = 0;
        if let Err(fatal) = self.dispatch(&cwd, machine, out, &mut decision) {
            emit(
                fatal.problems,
                &[],
                None,
                machine,
                "error",
                self.command.detail(),
                out,
                &mut decision,
            )?;
        }
        out.flush()?;
        *status = decision;
        Ok(())
    }

    fn dispatch(
        &self,
        cwd: &Path,
        machine: bool,
        out: &mut impl Write,
        status: &mut u8,
    ) -> std::result::Result<(), Fatal> {
        match &self.command {
            SpecCommand::Build { check, editorial } => {
                cmd_build(cwd, *check, *editorial, machine, out, status)
            }
            SpecCommand::Check {
                diff_base,
                verify_pin,
                ..
            } => cmd_check(
                cwd,
                diff_base.as_deref(),
                verify_pin.as_deref(),
                self.command.detail(),
                machine,
                out,
                status,
            ),
            SpecCommand::Terms => cmd_terms(cwd, machine, out),
            SpecCommand::Uses { name, lines } => {
                cmd_uses(cwd, name.as_deref(), *lines, machine, out)
            }
            SpecCommand::Ledger(args) => cmd_ledger(cwd, args.init, machine, out),
            SpecCommand::Status { proposed } => cmd_status(cwd, *proposed, machine, out),
            SpecCommand::Rollup {
                spec_root,
                critical,
                accepted,
                component,
                require_verified,
                repos,
            } => {
                let filters = cumulus::spec::rollup::Filters {
                    accepted: *accepted,
                    critical: *critical,
                    component: component.clone(),
                };
                let report = cumulus::spec::rollup::compute(
                    cwd,
                    spec_root.as_deref(),
                    repos,
                    filters,
                    *require_verified,
                )?;
                *status = u8::from(!report.ok);
                if machine {
                    let data = serde_json::to_value(&report)
                        .map_err(|err| Fatal::usage(err.to_string(), "check the report data"))?;
                    write_io(out.write_all(render_sorted_json(&data).as_bytes()))
                } else {
                    write_io(write!(out, "{report}"))
                }
            }
            SpecCommand::Platforms {
                check,
                feature,
                platform,
                ..
            } => {
                let (root, _) = need(Some(RepoKind::Spec), cwd)?;
                let feature = feature.as_deref();
                let platform = platform.as_deref();
                if machine {
                    let report = cumulus::spec::platforms::report(&root, feature, platform)?;
                    write_io(out.write_all(render_sorted_json(&report).as_bytes()))
                } else {
                    let table = cumulus::spec::platforms::render(&root, feature, platform, *check)?;
                    write_io(write!(out, "{table}"))
                }
            }
            SpecCommand::Show { what } => cmd_show(cwd, what, machine, out),
            SpecCommand::Find { words } => cmd_find(cwd, words, machine, out),
            SpecCommand::Sync { index, commit } => cmd_sync(cwd, index, commit, machine, out),
        }
    }
}

fn write_io(res: std::io::Result<()>) -> SpecResult<()> {
    res.map_err(|err| {
        Fatal::one(Problem::new(
            "<stdout>",
            1,
            format!("output error: {err}"),
            "check output stream",
        ))
    })
}

fn need(wanted: Option<RepoKind>, cwd: &Path) -> SpecResult<(PathBuf, RepoKind)> {
    let Some((root, kind)) = find_root(cwd) else {
        return Err(Fatal::usage(
            "no spec repository or .spec directory here or above",
            "run in the spec repository, or in a product repository after cumulus spec sync",
        ));
    };
    if let Some(want) = wanted
        && kind != want
    {
        let where_desc = match want {
            RepoKind::Spec => "the spec repository",
            RepoKind::Product => "a product repository",
        };
        return Err(Fatal::usage(
            format!("this command runs in {where_desc}"),
            format!("change to {where_desc} and run it again"),
        ));
    }
    Ok((root, kind))
}

fn current_index(root: &Path, kind: RepoKind) -> SpecResult<IndexData> {
    match kind {
        RepoKind::Spec => {
            let spec = load_spec(root)?;
            let malformed: Vec<Problem> = spec
                .problems
                .iter()
                .filter(|p| p.malformed)
                .cloned()
                .collect();
            if !malformed.is_empty() {
                return Err(Fatal::many(malformed));
            }
            let (index, _) = cumulus::spec::index::build_index(&spec, None, false, None);
            Ok(index)
        }
        RepoKind::Product => {
            let (_, index) = load_relative_index(root, INDEX_REL, INDEX_REL)?;
            Ok(index)
        }
    }
}

const GROUP_ABOVE: usize = 3;

fn report_counts(report: &[Value]) -> BTreeMap<&str, usize> {
    let mut counts = BTreeMap::new();
    for item in report {
        let kind = item.get("kind").and_then(Value::as_str).unwrap_or("other");
        *counts.entry(kind).or_default() += 1;
    }
    counts
}

fn grouped(report: &[Value]) -> Vec<Value> {
    let counts = report_counts(report);
    let mut out = Vec::new();
    let mut done_no_impl = false;
    let mut done_synonym = false;

    for item in report {
        let kind = item.get("kind").and_then(Value::as_str).unwrap_or("");
        match kind {
            "no-impl" if counts.get("no-impl").copied().unwrap_or(0) > GROUP_ABOVE => {
                if done_no_impl {
                    continue;
                }
                done_no_impl = true;
                let same: Vec<&Value> = report
                    .iter()
                    .filter(|r| r.get("kind").and_then(Value::as_str) == Some("no-impl"))
                    .collect();
                let names: Vec<&str> = same
                    .iter()
                    .take(GROUP_ABOVE)
                    .filter_map(|r| r.get("id").and_then(Value::as_str))
                    .collect();
                out.push(json!({
                    "message": format!(
                        "{} accepted statements in scope with no impl marker: {}, and {} more; list them with check --all",
                        same.len(),
                        names.join(", "),
                        same.len() - GROUP_ABOVE
                    ),
                }));
            }
            "synonym" if counts.get("synonym").copied().unwrap_or(0) > GROUP_ABOVE => {
                if done_synonym {
                    continue;
                }
                done_synonym = true;
                let mut same: Vec<&Value> = report
                    .iter()
                    .filter(|r| r.get("kind").and_then(Value::as_str) == Some("synonym"))
                    .collect();
                same.sort_by(|a, b| {
                    let ca = a.get("count").and_then(Value::as_u64).unwrap_or(0);
                    let cb = b.get("count").and_then(Value::as_u64).unwrap_or(0);
                    let sa = a.get("synonym").and_then(Value::as_str).unwrap_or("");
                    let sb = b.get("synonym").and_then(Value::as_str).unwrap_or("");
                    cb.cmp(&ca).then_with(|| sa.cmp(sb))
                });
                let names: Vec<String> = same
                    .iter()
                    .take(GROUP_ABOVE)
                    .map(|r| {
                        let s = r.get("synonym").and_then(Value::as_str).unwrap_or("");
                        let c = r.get("count").and_then(Value::as_u64).unwrap_or(0);
                        format!("{s} {c}")
                    })
                    .collect();
                out.push(json!({
                    "message": format!(
                        "{} refused synonyms in use: {}, and {} more; list them with check --all",
                        same.len(),
                        names.join(", "),
                        same.len() - GROUP_ABOVE
                    ),
                }));
            }
            _ => out.push(item.clone()),
        }
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn emit(
    mut problems: Vec<Problem>,
    report: &[Value],
    summary: Option<&ProductSummary>,
    as_json: bool,
    mode: &str,
    detail: Detail,
    out: &mut impl Write,
    status: &mut u8,
) -> Result<()> {
    problems.sort_by(|a, b| a.sort_key().cmp(&b.sort_key()));
    let code = exit_code(&problems);
    *status = code;

    if as_json {
        let mut obj = serde_json::Map::new();
        obj.insert("errors".into(), serde_json::to_value(&problems)?);
        obj.insert("exit".into(), json!(code));
        obj.insert("mode".into(), json!(mode));
        obj.insert("ok".into(), json!(code == 0));
        if detail == Detail::Summary {
            obj.insert("reportCounts".into(), json!(report_counts(report)));
        } else {
            obj.insert("report".into(), Value::Array(report.to_vec()));
        }
        if let Some(sum) = summary {
            obj.insert("summary".into(), serde_json::to_value(sum)?);
        }
        let rendered = render_sorted_json(&Value::Object(obj));
        out.write_all(rendered.as_bytes())?;
        return Ok(());
    }

    for p in &problems {
        for line in p.text().split('\n') {
            writeln!(out, "{}", safe(line))?;
        }
    }
    if detail == Detail::Summary && !report.is_empty() {
        let plural = if report.len() == 1 { "" } else { "s" };
        writeln!(
            out,
            "{} advisory item{plural}. Omit --summary for details.",
            report.len()
        )?;
    } else if !report.is_empty() {
        writeln!(out, "report:")?;
        let folded;
        let items: &[Value] = if detail == Detail::All {
            report
        } else {
            folded = grouped(report);
            &folded
        };
        for item in items {
            let prefix = match (
                item.get("file").and_then(Value::as_str),
                item.get("line").and_then(Value::as_u64),
            ) {
                (Some(f), Some(l)) => format!("{f}:{l}  "),
                _ => String::new(),
            };
            let msg = item.get("message").and_then(Value::as_str).unwrap_or("");
            writeln!(out, "  {}", safe(&format!("{prefix}{msg}")))?;
        }
    }
    if let Some(sum) = summary {
        writeln!(out, "summary:")?;
        let c_short = prefix12(&sum.pinned.commit);
        let s_short = prefix12(&sum.pinned.sha256);
        writeln!(
            out,
            "  {}",
            safe(&format!("pinned spec {c_short} (sha256 {s_short})"))
        )?;
        let file_suffix = if sum.files == 1 { "" } else { "s" };
        writeln!(out, "  scanned {} file{file_suffix}", sum.files)?;
        if detail != Detail::Summary {
            for (name, n) in &sum.names {
                let ledger_desc = match n.ledger {
                    None => "no ledger entry".to_owned(),
                    Some(l) => format!("ledger {l}"),
                };
                let excepted_desc = if n.excepted > 0 {
                    format!(", {} excepted", n.excepted)
                } else {
                    String::new()
                };
                writeln!(
                    out,
                    "  {}",
                    safe(&format!(
                        "{name}: {}, {ledger_desc}{excepted_desc}",
                        n.count
                    ))
                )?;
            }
        }
    }
    if !problems.is_empty() {
        let suffix = if problems.len() == 1 { "" } else { "s" };
        writeln!(out, "failed: {} error{suffix}", problems.len())?;
    } else {
        writeln!(out, "passed")?;
    }
    Ok(())
}

fn cmd_build(
    cwd: &Path,
    check_only: bool,
    editorial: bool,
    machine: bool,
    out: &mut impl Write,
    status: &mut u8,
) -> SpecResult<()> {
    let (root, _) = need(Some(RepoKind::Spec), cwd)?;
    let (index, problems, _) = spec_problems(&root, editorial, None)?;
    if !problems.is_empty() {
        write_io(
            emit(
                problems,
                &[],
                None,
                machine,
                "spec",
                Detail::Grouped,
                out,
                status,
            )
            .map_err(std::io::Error::other),
        )?;
        return Ok(());
    }
    let text = render_index(&index);
    let path = root.join("index.json");
    if check_only {
        let committed = std::fs::read_to_string(&path).ok();
        if committed.as_deref() != Some(text.as_str()) {
            write_io(
                emit(
                    vec![Problem::new(
                        "index.json",
                        1,
                        "index.json differs from a fresh build",
                        "run cumulus spec build and commit index.json",
                    )],
                    &[],
                    None,
                    machine,
                    "spec",
                    Detail::Grouped,
                    out,
                    status,
                )
                .map_err(std::io::Error::other),
            )?;
            return Ok(());
        }
        if machine {
            let payload = render_sorted_json(&json!({
                "current": true,
                "ok": true,
                "statements": index.statements.len(),
                "terms": index.terms.len(),
            }));
            write_io(out.write_all(payload.as_bytes()))?;
        } else {
            write_io(writeln!(
                out,
                "index.json is current: {} terms, {} statements",
                index.terms.len(),
                index.statements.len()
            ))?;
        }
        return Ok(());
    }
    std::fs::write(&path, &text).map_err(|err| {
        Fatal::one(Problem::new(
            "index.json",
            1,
            format!("cannot write index.json: {err}"),
            "check permissions on index.json",
        ))
    })?;
    if machine {
        let payload = render_sorted_json(&json!({
            "ok": true,
            "statements": index.statements.len(),
            "terms": index.terms.len(),
            "wrote": "index.json",
        }));
        write_io(out.write_all(payload.as_bytes()))?;
    } else {
        write_io(writeln!(
            out,
            "wrote index.json: {} terms, {} statements",
            index.terms.len(),
            index.statements.len()
        ))?;
    }
    Ok(())
}

fn cmd_check(
    cwd: &Path,
    diff_base: Option<&str>,
    verify_pin: Option<&Path>,
    detail: Detail,
    machine: bool,
    out: &mut impl Write,
    status: &mut u8,
) -> SpecResult<()> {
    let (root, kind) = need(None, cwd)?;
    match kind {
        RepoKind::Spec => {
            if verify_pin.is_some() {
                return Err(Fatal::usage(
                    "--verify-pin requires a product checkout",
                    "run cumulus spec check --verify-pin DIR inside a product with .spec/",
                ));
            }
            let (index, mut problems, report) = spec_problems(&root, false, diff_base)?;
            let fresh = render_index(&index);
            let path = root.join("index.json");
            if !path.is_file() {
                problems.push(Problem::new(
                    "index.json",
                    1,
                    "index.json is missing",
                    "run cumulus spec build and commit index.json",
                ));
            } else {
                let on_disk = std::fs::read_to_string(&path).map_err(|err| {
                    Fatal::one(Problem::new(
                        "index.json",
                        1,
                        format!("cannot read index.json: {err}"),
                        "make index.json a readable file",
                    ))
                })?;
                if on_disk != fresh {
                    problems.push(Problem::new(
                        "index.json",
                        1,
                        "index.json differs from a fresh build",
                        "run cumulus spec build (with --editorial for a wording-only change) and commit index.json",
                    ));
                }
            }
            write_io(
                emit(
                    problems, &report, None, machine, "spec", detail, out, status,
                )
                .map_err(std::io::Error::other),
            )?;
        }
        RepoKind::Product => {
            let source = verify_pin.map(|path| cwd.join(path));
            let (problems, report, summary) =
                check_product_with_pin(&root, diff_base, source.as_deref())?;
            write_io(
                emit(
                    problems,
                    &report,
                    Some(&summary),
                    machine,
                    "product",
                    detail,
                    out,
                    status,
                )
                .map_err(std::io::Error::other),
            )?;
        }
    }
    Ok(())
}

fn sorted_terms(index: &IndexData) -> Vec<(&String, &TermEntry)> {
    let mut entries: Vec<(&String, &TermEntry)> = index.terms.iter().collect();
    entries.sort_by_key(|(name, _)| name.to_lowercase());
    entries
}

fn cmd_terms(cwd: &Path, machine: bool, out: &mut impl Write) -> SpecResult<()> {
    let (root, kind) = need(None, cwd)?;
    let index = current_index(&root, kind)?;
    let entries = sorted_terms(&index);
    if machine {
        let rows: Vec<Value> = entries
            .into_iter()
            .map(|(name, term)| {
                json!({
                    "kept": term.kept,
                    "name": name,
                    "never": term.never,
                    "since": term.since,
                    "source": term.source,
                    "status": term.status,
                    "text": term.text,
                    "was": term.was,
                })
            })
            .collect();
        let rendered = render_sorted_json(&json!({ "terms": rows }));
        write_io(out.write_all(rendered.as_bytes()))?;
        return Ok(());
    }
    for (name, term) in entries {
        let mut parts = vec![format!("{name} ({})", term.status)];
        if !term.was.is_empty() {
            parts.push(format!("was: {}", term.was.join(", ")));
        }
        if !term.never.is_empty() {
            parts.push(format!("never: {}", term.never.join(", ")));
        }
        write_io(writeln!(out, "{}", safe(&parts.join("  "))))?;
    }
    Ok(())
}

fn cmd_uses(
    cwd: &Path,
    wanted_name: Option<&str>,
    show_lines: bool,
    machine: bool,
    out: &mut impl Write,
) -> SpecResult<()> {
    let (root, _) = need(Some(RepoKind::Product), cwd)?;
    let (state, _) = load_product(&root, true)?;
    let wanted = wanted_name.map(str::to_lowercase);
    let known: Vec<String> = name_rules(&state.index)?
        .into_iter()
        .map(|r| r.name)
        .collect();
    if let Some(ref w) = wanted
        && !known.iter().any(|k| k.to_lowercase() == *w)
    {
        return Err(Fatal::usage(
            format!(
                "{} is not a retired name in the pinned spec",
                wanted_name.unwrap()
            ),
            format!("choose one of: {}", known.join(", ")),
        ));
    }

    let mut by_name: BTreeMap<String, Vec<&cumulus::spec::scan::RetiredOccurrence>> =
        BTreeMap::new();
    for use_occ in &state.scan.occurrences {
        if wanted
            .as_ref()
            .is_none_or(|w| use_occ.name.to_lowercase() == *w)
        {
            by_name
                .entry(use_occ.name.clone())
                .or_default()
                .push(use_occ);
        }
    }

    if machine {
        let mut items = Vec::new();
        for (name, uses) in &by_name {
            let excepted = state.scan.excepted.get(name).copied().unwrap_or(0);
            let mut file_counts: BTreeMap<&str, usize> = BTreeMap::new();
            for u in uses {
                *file_counts.entry(u.path.as_str()).or_default() += 1;
            }
            let mut sorted_files: Vec<(&str, usize)> = file_counts.into_iter().collect();
            sorted_files.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
            let files_json: Vec<Value> = sorted_files
                .into_iter()
                .map(|(f, c)| json!({"count": c, "file": f}))
                .collect();

            let mut entry = serde_json::Map::new();
            entry.insert("count".into(), json!(uses.len()));
            entry.insert("excepted".into(), json!(excepted));
            entry.insert("files".into(), Value::Array(files_json));
            entry.insert("name".into(), json!(name));
            if show_lines {
                let mut sorted_uses = uses.clone();
                sorted_uses.sort_by(|a, b| {
                    (&a.path, a.line, &a.identifier).cmp(&(&b.path, b.line, &b.identifier))
                });
                let lines_json: Vec<Value> = sorted_uses
                    .into_iter()
                    .map(|u| {
                        json!({
                            "file": u.path,
                            "identifier": u.identifier,
                            "line": u.line,
                        })
                    })
                    .collect();
                entry.insert("lines".into(), Value::Array(lines_json));
            }
            items.push(Value::Object(entry));
        }
        let rendered = render_sorted_json(&json!({ "uses": items }));
        write_io(out.write_all(rendered.as_bytes()))?;
        return Ok(());
    }

    if by_name.is_empty() {
        write_io(writeln!(out, "no counted uses"))?;
        return Ok(());
    }
    for (name, mut uses) in by_name {
        let excepted = state.scan.excepted.get(&name).copied().unwrap_or(0);
        let exc_suffix = if excepted > 0 {
            format!(", {excepted} more excepted")
        } else {
            String::new()
        };
        write_io(writeln!(
            out,
            "{}",
            safe(&format!("{name}: {}{exc_suffix}", uses.len()))
        ))?;
        if show_lines {
            uses.sort_by(|a, b| {
                (&a.path, a.line, &a.identifier).cmp(&(&b.path, b.line, &b.identifier))
            });
            for u in uses {
                write_io(writeln!(
                    out,
                    "  {}",
                    safe(&format!("{}:{}  {}", u.path, u.line, u.identifier))
                ))?;
            }
            continue;
        }
        let mut file_counts: BTreeMap<&str, usize> = BTreeMap::new();
        for u in &uses {
            *file_counts.entry(u.path.as_str()).or_default() += 1;
        }
        let mut sorted_files: Vec<(&str, usize)> = file_counts.into_iter().collect();
        sorted_files.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
        for (path, count) in sorted_files {
            write_io(writeln!(out, "  {count:5}  {}", safe(path)))?;
        }
    }
    Ok(())
}

fn cmd_ledger(cwd: &Path, init: bool, machine: bool, out: &mut impl Write) -> SpecResult<()> {
    let (root, _) = need(Some(RepoKind::Product), cwd)?;
    let (changes, ledger) = ledger_command(&root, init)?;
    if machine {
        let rendered = render_sorted_json(&json!({
            "changed": !changes.is_empty(),
            "changes": changes,
            "names": ledger.names,
            "verified": ledger.verified,
        }));
        write_io(out.write_all(rendered.as_bytes()))?;
        return Ok(());
    }
    for line in &changes {
        write_io(writeln!(out, "{}", safe(line)))?;
    }
    if changes.is_empty() {
        write_io(writeln!(out, ".spec/ledger.json unchanged"))?;
    } else {
        write_io(writeln!(out, "wrote .spec/ledger.json"))?;
    }
    Ok(())
}

fn cmd_status(cwd: &Path, proposed: bool, machine: bool, out: &mut impl Write) -> SpecResult<()> {
    let (root, kind) = need(None, cwd)?;
    if proposed {
        let index = current_index(&root, kind)?;
        let mut rows = Vec::new();
        for (name, term) in sorted_terms(&index) {
            if term.status == "proposed" {
                rows.push(json!({
                    "id": name,
                    "kind": "term",
                    "source": term.source,
                    "text": term.text,
                }));
            }
        }
        for (sid, stmt) in &index.statements {
            if stmt.status == "proposed" {
                rows.push(json!({
                    "id": sid,
                    "kind": "statement",
                    "source": stmt.source,
                    "text": stmt.text,
                }));
            }
        }
        if machine {
            let rendered = render_sorted_json(&json!({ "proposed": rows }));
            write_io(out.write_all(rendered.as_bytes()))?;
        } else if rows.is_empty() {
            write_io(writeln!(out, "nothing awaits the owner"))?;
        } else {
            for r in &rows {
                let id = r["id"].as_str().unwrap_or("");
                let text = r["text"].as_str().unwrap_or("");
                let label = if r["kind"].as_str() == Some("term") {
                    format!("term[{id}]")
                } else {
                    format!("spec[{id}]")
                };
                write_io(writeln!(out, "{}", safe(&format!("{label}  {text}"))))?;
            }
        }
        return Ok(());
    }

    if kind == RepoKind::Spec {
        let index = current_index(&root, kind)?;
        let rows: Vec<Value> = index
            .statements
            .iter()
            .map(|(sid, stmt)| {
                json!({
                    "applies": stmt.applies,
                    "id": sid,
                    "status": stmt.status,
                    "version": stmt.version,
                })
            })
            .collect();
        if machine {
            let rendered = render_sorted_json(&json!({ "statements": rows }));
            write_io(out.write_all(rendered.as_bytes()))?;
        } else {
            for (sid, stmt) in &index.statements {
                write_io(writeln!(
                    out,
                    "{}",
                    safe(&format!(
                        "{sid}  {}  applies: {}",
                        stmt.status,
                        stmt.applies.join(", ")
                    ))
                ))?;
            }
        }
        return Ok(());
    }

    require_lock(&root)?;
    let (state, _) = load_product(&root, true)?;
    let mut rows = Vec::new();
    for (sid, stmt) in &state.index.statements {
        let local: Vec<&String> = stmt
            .applies
            .iter()
            .filter(|c| state.cfg.components.contains(c))
            .collect();
        if local.is_empty() {
            continue;
        }
        let derived = state.state(sid);
        let mut comps_map = BTreeMap::new();
        for c in local {
            comps_map.insert(c.clone(), derived);
        }
        let verify: Vec<String> = state
            .verify_locs
            .get(sid)
            .into_iter()
            .flatten()
            .map(|(p, l)| format!("{p}:{l}"))
            .collect();
        rows.push(json!({
            "components": comps_map,
            "id": sid,
            "status": stmt.status,
            "verify": verify,
            "version": stmt.version,
        }));
    }
    if machine {
        let rendered = render_sorted_json(&json!({ "statements": rows }));
        write_io(out.write_all(rendered.as_bytes()))?;
    } else if rows.is_empty() {
        write_io(writeln!(
            out,
            "{}",
            safe(&format!(
                "no statements apply to {}",
                state.cfg.components.join(", ")
            ))
        ))?;
    } else {
        for r in &rows {
            let sid = r["id"].as_str().unwrap_or("");
            let st = r["status"].as_str().unwrap_or("");
            let comps = r["components"]
                .as_object()
                .map(|m| {
                    m.iter()
                        .map(|(k, v)| format!("{k}: {}", v.as_str().unwrap_or("")))
                        .collect::<Vec<_>>()
                        .join("  ")
                })
                .unwrap_or_default();
            let verify_arr = r["verify"].as_array().cloned().unwrap_or_default();
            let where_part = if verify_arr.is_empty() {
                String::new()
            } else {
                let locs: Vec<&str> = verify_arr.iter().filter_map(Value::as_str).collect();
                format!("  verify at {}", locs.join(", "))
            };
            write_io(writeln!(
                out,
                "{}",
                safe(&format!("{sid}  {st}  {comps}{where_part}"))
            ))?;
        }
    }
    Ok(())
}

fn write_term(name: &str, term: &TermEntry, out: &mut impl Write) -> SpecResult<()> {
    write_io(writeln!(
        out,
        "{}",
        safe(&format!(
            "term[{name}]  {} since {}, source {}",
            term.status, term.since, term.source
        ))
    ))?;
    write_io(writeln!(out, "{}", safe(&term.text)))?;
    if !term.was.is_empty() {
        write_io(writeln!(
            out,
            "{}",
            safe(&format!("was: {}", term.was.join(", ")))
        ))?;
    }
    if let Some(ref kept) = term.kept {
        write_io(writeln!(out, "{}", safe(&format!("kept: {kept}"))))?;
    }
    if !term.never.is_empty() {
        write_io(writeln!(
            out,
            "{}",
            safe(&format!("never: {}", term.never.join(", ")))
        ))?;
    }
    for note in &term.note {
        write_io(writeln!(out, "{}", safe(&format!("note: {note}"))))?;
    }
    Ok(())
}

fn write_statement(sid: &str, stmt: &StatementEntry, out: &mut impl Write) -> SpecResult<()> {
    let suffix = if stmt.version == 1 {
        String::new()
    } else {
        format!("+{}", stmt.version)
    };
    write_io(writeln!(
        out,
        "{}",
        safe(&format!(
            "spec[{sid}{suffix}]  {}, source {}",
            stmt.status, stmt.source
        ))
    ))?;
    write_io(writeln!(out, "{}", safe(&stmt.text)))?;
    write_io(writeln!(
        out,
        "{}",
        safe(&format!("applies: {}", stmt.applies.join(", ")))
    ))?;
    write_io(writeln!(
        out,
        "{}",
        safe(&format!("evidence: {}", stmt.evidence.join(", ")))
    ))?;
    if stmt.critical {
        write_io(writeln!(out, "critical: yes"))?;
    }
    if !stmt.was.is_empty() {
        write_io(writeln!(
            out,
            "{}",
            safe(&format!("was: {}", stmt.was.join(", ")))
        ))?;
    }
    if let Some(ref rb) = stmt.replaced_by {
        write_io(writeln!(out, "{}", safe(&format!("replaced by: {rb}"))))?;
    }
    for note in &stmt.note {
        write_io(writeln!(out, "{}", safe(&format!("note: {note}"))))?;
    }
    write_io(writeln!(
        out,
        "{}",
        safe(&format!("defined at {}:{}", stmt.file, stmt.line))
    ))?;
    Ok(())
}

fn cmd_show(cwd: &Path, what: &str, machine: bool, out: &mut impl Write) -> SpecResult<()> {
    let (root, kind) = need(None, cwd)?;
    let index = current_index(&root, kind)?;
    let query = what.trim();
    let sid = query.split('+').next().unwrap_or(query);

    if let Some(stmt) = index.statements.get(sid) {
        if machine {
            let rendered = render_sorted_json(&json!({
                "entry": stmt,
                "id": sid,
                "kind": "statement",
            }));
            write_io(out.write_all(rendered.as_bytes()))?;
        } else {
            write_statement(sid, stmt, out)?;
        }
        return Ok(());
    }
    if let Some(new_id) = renamed_to(&index, sid) {
        let stmt = &index.statements[new_id];
        if machine {
            let rendered = render_sorted_json(&json!({
                "entry": stmt,
                "id": new_id,
                "kind": "statement",
                "renamed_from": sid,
            }));
            write_io(out.write_all(rendered.as_bytes()))?;
        } else {
            write_io(writeln!(
                out,
                "{}",
                safe(&format!("{sid} was renamed to {new_id}"))
            ))?;
            write_statement(new_id, stmt, out)?;
        }
        return Ok(());
    }
    let query_lower = query.to_lowercase();
    for (name, term) in &index.terms {
        if name.to_lowercase() == query_lower {
            if machine {
                let rendered = render_sorted_json(&json!({
                    "entry": term,
                    "kind": "term",
                    "name": name,
                }));
                write_io(out.write_all(rendered.as_bytes()))?;
            } else {
                write_term(name, term, out)?;
            }
            return Ok(());
        }
    }
    for (name, term) in &index.terms {
        if term.was.iter().any(|w| w == &query_lower) {
            if machine {
                let rendered = render_sorted_json(&json!({
                    "entry": term,
                    "kind": "term",
                    "name": name,
                    "retired_name": query,
                }));
                write_io(out.write_all(rendered.as_bytes()))?;
            } else {
                write_io(writeln!(
                    out,
                    "{}",
                    safe(&format!(
                        "\"{query}\" is a retired name; the term is {name}"
                    ))
                ))?;
                write_term(name, term, out)?;
            }
            return Ok(());
        }
    }
    Err(Fatal::usage(
        format!("no term or statement named \"{query}\""),
        "list terms with cumulus spec terms, or search with cumulus spec find",
    ))
}

fn cmd_find(
    cwd: &Path,
    words_arg: &[String],
    machine: bool,
    out: &mut impl Write,
) -> SpecResult<()> {
    let (root, kind) = need(None, cwd)?;
    let index = current_index(&root, kind)?;
    let wanted: Vec<String> = words_arg.iter().map(|w| w.to_lowercase()).collect();
    let mut matches_json = Vec::new();
    let mut text_hits = 0usize;

    for (name, term) in sorted_terms(&index) {
        let mut parts = vec![
            name.as_str(),
            term.text.as_str(),
            term.kept.as_deref().unwrap_or(""),
        ];
        parts.extend(term.was.iter().map(String::as_str));
        parts.extend(term.never.iter().map(String::as_str));
        parts.extend(term.note.iter().map(String::as_str));
        let hay = parts.join(" ").to_lowercase();
        if wanted.iter().all(|w| hay.contains(w)) {
            if machine {
                matches_json.push(json!({
                    "id": name,
                    "kind": "term",
                    "text": term.text,
                }));
            } else {
                text_hits += 1;
                write_io(writeln!(
                    out,
                    "{}",
                    safe(&format!("term[{name}]  {}", term.text))
                ))?;
            }
        }
    }
    for (sid, stmt) in &index.statements {
        let mut parts = vec![sid.as_str(), stmt.text.as_str()];
        parts.extend(stmt.note.iter().map(String::as_str));
        parts.extend(stmt.was.iter().map(String::as_str));
        let hay = parts.join(" ").to_lowercase();
        if wanted.iter().all(|w| hay.contains(w)) {
            if machine {
                matches_json.push(json!({
                    "id": sid,
                    "kind": "statement",
                    "text": stmt.text,
                }));
            } else {
                text_hits += 1;
                write_io(writeln!(
                    out,
                    "{}",
                    safe(&format!("spec[{sid}]  {}", stmt.text))
                ))?;
            }
        }
    }

    if machine {
        let rendered = render_sorted_json(&json!({ "matches": matches_json }));
        write_io(out.write_all(rendered.as_bytes()))?;
    } else if text_hits == 0 {
        write_io(writeln!(out, "no matches"))?;
    }
    Ok(())
}

fn cmd_sync(
    cwd: &Path,
    index_arg: &str,
    commit: &str,
    machine: bool,
    out: &mut impl Write,
) -> SpecResult<()> {
    let root = std::fs::canonicalize(cwd).unwrap_or_else(|_| cwd.to_path_buf());
    if is_spec_repository(&root) {
        return Err(Fatal::usage(
            "sync runs in a product repository, not the spec repository",
            "change to the product repository",
        ));
    }
    let index_path = cwd.join(index_arg);
    let lock = sync(&root, &index_path, commit, None, index_arg)?;
    if machine {
        let rendered = render_sorted_json(&serde_json::to_value(&lock).unwrap());
        write_io(out.write_all(rendered.as_bytes()))?;
    } else {
        let short = prefix12(&lock.sha256);
        write_io(writeln!(
            out,
            "{}",
            safe(&format!(
                "pinned spec {commit} in .spec/index.json (sha256 {short})"
            ))
        ))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn render(problems: &[Problem], rows: &[Value], detail: Detail) -> (u8, Value) {
        let mut bytes = Vec::new();
        let mut status = 0;
        emit(
            problems.to_vec(),
            rows,
            None,
            true,
            "spec",
            detail,
            &mut bytes,
            &mut status,
        )
        .unwrap();
        (status, serde_json::from_slice(&bytes).unwrap())
    }

    proptest! {
        #[test]
        fn counts_never_hide_or_reclassify_a_failure(
            failures in prop::collection::vec((any::<bool>(), any::<char>(), 1..50usize), 0..10),
            items in prop::collection::vec(0..6u8, 0..40),
        ) {
            let problems: Vec<_> = failures.iter().map(|&(malformed, c, line)| {
                let mut problem = Problem::new("manual.md", line, format!("changed {c}"), "read the rule");
                problem.malformed = malformed;
                problem
            }).collect();
            let rows: Vec<_> = items.iter().map(|&n| {
                if n == 0 {
                    json!({"message": "unclassified note"})
                } else {
                    json!({"kind": format!("group-{n}"), "message": "note"})
                }
            }).collect();
            let (full_code, full) = render(&problems, &rows, Detail::All);
            let (code, short) = render(&problems, &rows, Detail::Summary);
            let want = failures.iter().map(|(malformed, _, _)| if *malformed { 2 } else { 1 }).max().unwrap_or(0);
            prop_assert_eq!(code, want);
            prop_assert_eq!(code, full_code);
            prop_assert_eq!(short["exit"].as_u64(), Some(u64::from(want)));
            prop_assert_eq!(short["ok"].as_bool(), Some(want == 0));
            prop_assert_eq!(short["errors"].as_array().unwrap().len(), failures.len());
            prop_assert_eq!(&short["errors"], &full["errors"]);
            prop_assert!(short.get("report").is_none());
            let counts = short["reportCounts"].as_object().unwrap();
            for n in 0..6 {
                let key = if n == 0 { "other".to_owned() } else { format!("group-{n}") };
                let actual = counts.get(&key).and_then(Value::as_u64).unwrap_or_default();
                prop_assert_eq!(actual, items.iter().filter(|&&v| v == n).count() as u64);
            }
        }
    }
}
