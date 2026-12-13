mod reference_cli;

use anyhow::{Context, Result, ensure};
use clap::{Parser, Subcommand, ValueEnum, error::ErrorKind};
use cumulus::{Assessment, Comparison, Project, Row, Status};
use indexmap::IndexMap;
use reference_cli::{ReferenceArgs, references};
use serde::Serialize;
use std::{
    io::{self, Write},
    process::ExitCode,
};
use time::OffsetDateTime;

#[derive(Parser)]
#[command(version, about)]
/// Find passages to review when their sources change
struct Cli {
    /// Bind a trusted local checkout. Repeat for each repository.
    #[arg(long, global = true, value_name = "NAME=PATH")]
    repo: Vec<String>,
    /// Print machine-readable output
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(clap::Args, Clone, Copy, Default)]
struct ReportView {
    /// Replace passage text with counts
    #[arg(long)]
    summary: bool,
    /// Summarize with source indices for changed or broken selectors
    #[arg(long)]
    selectors: bool,
}

#[derive(Subcommand)]
enum Command {
    /// Replay the removal of a Linux build in memory
    Demo,
    /// Replay source and document edits from cumulus.tests.json and check the exact affected claims
    Test,
    /// Check sources, passages, and evidence. Exit 1 for pending work.
    Check {
        /// Require a current supporting review for every claim
        #[arg(long)]
        require_reviews: bool,
        /// Also require review for inputs changed since this local Git revision
        #[arg(long)]
        since: Option<String>,
        /// Compare a bound repository instead of this checkout
        #[arg(long = "in", requires = "since", value_name = "NAME")]
        repository: Option<String>,
        #[command(flatten)]
        view: ReportView,
    },
    /// List changed inputs, their dependents, and other pending reviews
    Affected {
        #[arg(long)]
        since: String,
        /// Show only changes to selected sources and their dependents, including breakage
        #[arg(long)]
        changes_only: bool,
        #[arg(long = "in", value_name = "NAME")]
        repository: Option<String>,
        #[command(flatten)]
        view: ReportView,
    },
    /// List every claim with its occurrences
    Scan {
        #[command(flatten)]
        view: ReportView,
    },
    /// Export passages for retrieval, one JSON object per line or an array with --json
    Chunks {
        /// Limit the export to one claim
        id: Option<String>,
        /// Emit one object per line (default)
        #[arg(long, conflicts_with = "json")]
        jsonl: bool,
    },
    /// List source URLs or trace a reference to passages offline
    References(ReferenceArgs),
    /// Search registered documents, including unmarked lines
    Find { text: String },
    /// Find lines matching claim terms outside their starting lines
    Candidates {
        /// Skip complete passages. A JSON pointer leaves its line searchable.
        #[arg(long)]
        uncovered: bool,
    },
    /// Show a claim and its review instructions
    Explain { id: String },
    /// Print blank decisions for the named claims, or all pending reviews
    Prepare { ids: Vec<String> },
    /// Read completed decisions on stdin. Print the full review map on success.
    RecordBatch,
    /// Print updated reviews to stdout for inspection
    Record {
        id: String,
        #[arg(value_enum)]
        assessment: Verdict,
        #[arg(long)]
        evidence: String,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum Verdict {
    Supported,
    Contradicted,
    Inconclusive,
}

impl From<Verdict> for Assessment {
    fn from(v: Verdict) -> Self {
        match v {
            Verdict::Supported => Self::Supported,
            Verdict::Contradicted => Self::Contradicted,
            Verdict::Inconclusive => Self::Inconclusive,
        }
    }
}

fn safe(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        if (c.is_control() && !matches!(c, '\n' | '\t'))
            || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        {
            out.extend(c.escape_default());
        } else {
            out.push(c);
        }
    }
    out
}

fn json(out: &mut impl Write, value: &impl Serialize) -> Result<()> {
    serde_json::to_writer_pretty(&mut *out, value)?;
    writeln!(out)?;
    Ok(())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Summary<'a> {
    id: &'a str,
    status: Status,
    reasons: &'a [String],
    occurrence_count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    source_findings: Option<&'a [cumulus::SourceFinding]>,
    fingerprint: &'a str,
}

fn report(out: &mut impl Write, rows: &[&Row], machine: bool, view: ReportView) -> Result<()> {
    let summary = view.summary || view.selectors;
    if machine && summary {
        return json(
            out,
            &rows
                .iter()
                .map(|r| Summary {
                    id: &r.id,
                    status: r.status,
                    reasons: &r.reasons,
                    occurrence_count: r.occurrences.len(),
                    source_findings: view.selectors.then_some(&r.source_findings),
                    fingerprint: &r.fingerprint,
                })
                .collect::<Vec<_>>(),
        );
    }
    if machine {
        return json(out, &rows);
    }
    for row in rows {
        let status = match row.status {
            Status::Ok => "ok",
            Status::Review => "review",
            Status::Failed => "failed",
        };
        write!(out, "{status}  {}", row.id)?;
        if summary {
            let mut counts = IndexMap::<_, usize>::new();
            for reason in &row.reasons {
                *counts.entry(reason).or_default() += 1;
            }
            for (reason, n) in counts {
                write!(out, "  {}", safe(reason))?;
                if n > 1 {
                    write!(out, " ×{n}")?;
                }
            }
            writeln!(out, "  occurrences={}", row.occurrences.len())?;
            if view.selectors {
                for hit in &row.source_findings {
                    write!(out, "  sources[{}]  {}  ", hit.index, hit.kind)?;
                    if let Some(name) = &hit.repository {
                        write!(out, "{name}:")?;
                    }
                    write!(out, "{}", safe(&hit.path))?;
                    if hit.changed {
                        write!(out, "  changed")?;
                    }
                    if let Some(problem) = hit.problem {
                        write!(out, "  {problem}")?;
                    }
                    writeln!(out)?;
                }
            }
            continue;
        }
        for reason in &row.reasons {
            write!(out, "  {}", safe(reason))?;
        }
        writeln!(out)?;
        let mut seen = IndexMap::<_, Vec<String>>::new();
        for target in &row.occurrences {
            seen.entry((&target.path, &target.text))
                .or_default()
                .push(target.line.to_string());
        }
        for ((path, text), lines) in seen {
            writeln!(out, "  {}:{}  {}", safe(path), lines.join(","), safe(text))?;
        }
    }
    Ok(())
}

fn run(cli: Cli, out: &mut impl Write, status: &mut u8) -> Result<()> {
    use Command::*;
    if matches!(cli.command, Demo) {
        report(
            out,
            &cumulus::demo()?.rows().collect::<Vec<_>>(),
            cli.json,
            ReportView::default(),
        )?;
        return Ok(());
    }
    let mut project = Project::open(".")?.require_reviews(matches!(
        cli.command,
        Prepare { .. }
            | Check {
                require_reviews: true,
                ..
            }
    ));
    for binding in &cli.repo {
        let (name, path) = binding
            .split_once('=')
            .context("use --repo NAME=PATH once per repository")?;
        project.bind(name, path)?;
    }
    if let References(args) = &cli.command {
        return references(&project, args, out, cli.json, status);
    }
    if matches!(cli.command, Test) {
        let rows = project.test_cases()?;
        let failed = rows.iter().filter(|row| !row.passed).count();
        if failed != 0 {
            *status = 1;
        }
        if cli.json {
            return json(out, &rows);
        }
        for row in rows.iter().filter(|row| !row.passed) {
            let location = match &row.repository {
                Some(name) => format!("{name}/{}", row.path),
                None => row.path.clone(),
            };
            let label = if row.kind == cumulus::CaseKind::Document {
                "document "
            } else {
                ""
            };
            writeln!(out, "{}  {label}{}", row.id, safe(&location))?;
            for id in &row.expect {
                if row.affected.binary_search(id).is_err() {
                    writeln!(out, "  missed {id}")?;
                }
            }
            for id in &row.affected {
                if row.expect.binary_search(id).is_err() {
                    writeln!(out, "  unexpected {id}")?;
                }
            }
            if let (Some(expected), Some(broken)) = (&row.expect_broken, &row.broken) {
                for id in expected {
                    if broken.binary_search(id).is_err() {
                        writeln!(out, "  expected failure for {id}")?;
                    }
                }
                for id in broken {
                    if expected.binary_search(id).is_err() {
                        writeln!(out, "  unexpected failure for {id}")?;
                    }
                }
            }
        }
        writeln!(
            out,
            "{} of {} cases passed",
            rows.len() - failed,
            rows.len()
        )?;
        return Ok(());
    }
    if matches!(cli.command, RecordBatch) {
        ensure!(!cli.json, "record-batch emits JSON by default");
        let batch = cumulus::ReviewBatch::read(io::stdin().lock())?;
        let reviews = project.record_batch(OffsetDateTime::now_utc().date(), batch)?;
        out.write_all(&cumulus::review_json(&reviews)?)?;
        return Ok(());
    }
    let mode = match &cli.command {
        Affected {
            since, repository, ..
        } => Comparison::Affected {
            since,
            repository: repository.as_deref(),
        },
        Check {
            since: Some(since),
            repository,
            ..
        } => Comparison::Check {
            since,
            repository: repository.as_deref(),
        },
        _ => Comparison::Current,
    };
    let analysis = project.analyze(OffsetDateTime::now_utc().date(), mode)?;
    match &cli.command {
        Chunks { id, .. } => {
            let chunks = analysis.chunks(id.as_deref())?;
            if cli.json {
                json(out, &chunks)?;
            } else {
                for chunk in chunks {
                    serde_json::to_writer(&mut *out, &chunk)?;
                    writeln!(out)?;
                }
            }
        }
        Find { .. } | Candidates { .. } => {
            let hits = if let Find { text } = &cli.command {
                analysis.find(text)?
            } else if matches!(cli.command, Candidates { uncovered: true }) {
                analysis.uncovered_candidates()?
            } else {
                analysis.candidates()?
            };
            if cli.json {
                json(out, &hits)?;
            } else {
                for hit in hits {
                    writeln!(out, "{}:{}  {}", safe(&hit.path), hit.line, safe(&hit.text))?;
                }
            }
        }
        Explain { id } => {
            let row = analysis.row(id)?;
            if !cli.json {
                writeln!(out, "{}", safe(row.claim["statement"].as_str().unwrap()))?;
            }
            report(out, &[row], cli.json, ReportView::default())?;
            if !cli.json {
                writeln!(out, "{}", safe(row.claim["review"].as_str().unwrap()))?;
            }
        }
        Prepare { ids } => {
            out.write_all(&cumulus::review_json(&analysis.prepare(ids)?)?)?;
        }
        Record {
            id,
            assessment,
            evidence,
        } => {
            ensure!(!cli.json, "record emits JSON by default");
            out.write_all(&cumulus::review_json(&analysis.record(
                id,
                (*assessment).into(),
                evidence,
            )?)?)?;
        }
        Scan { view } => report(out, &analysis.rows().collect::<Vec<_>>(), cli.json, *view)?,
        Affected {
            view,
            changes_only: true,
            ..
        } => {
            report(
                out,
                &analysis.changes().collect::<Vec<_>>(),
                cli.json,
                *view,
            )?;
        }
        Check { view, .. } | Affected { view, .. } => {
            let pending: Vec<_> = analysis.pending().collect();
            // Establish the decision before writing either buffered or streamed
            // output. A closed reader cannot turn a failed check into a pass.
            if !pending.is_empty() && matches!(cli.command, Check { .. }) {
                *status = 1;
            }
            report(out, &pending, cli.json, *view)?;
        }
        Demo | RecordBatch | Test | References(_) => unreachable!(),
    }
    Ok(())
}

fn main() -> ExitCode {
    let cli = Cli::try_parse().unwrap_or_else(|e| {
        if e.kind() == ErrorKind::DisplayVersion {
            println!("{}", env!("CARGO_PKG_VERSION"));
            std::process::exit(0);
        }
        e.exit()
    });
    let mut out = io::BufWriter::new(io::stdout().lock());
    let mut status = 0;
    if let Err(err) = run(cli, &mut out, &mut status).and_then(|()| Ok(out.flush()?)) {
        let _ = writeln!(
            io::stderr().lock(),
            "cumulus: {}",
            safe(&format!("{err:#}"))
        );
        if status == 0 {
            status = 2;
        }
    }
    ExitCode::from(status)
}
