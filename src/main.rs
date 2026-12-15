#[cfg(test)]
mod cli_properties;
mod metrics;
mod probe_cli;
mod reference_cli;
mod spec_cli;

use anyhow::{Result, ensure};
use clap::{Args, CommandFactory, FromArgMatches, Parser, Subcommand, ValueEnum, error::ErrorKind};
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
#[command(
    version,
    about = "Find instructions to review when their sources change.\n\n\
        Start with one decision, such as which build to download.\n  \
        cumulus demo                   Try a release change in memory\n  \
        cumulus affected --since HEAD  Review local source changes with cumulus.json\n\n\
        Require evidence when a mistake would change what a reader does."
)]
struct Cli {
    #[command(flatten)]
    repositories: Repositories,
    /// Print machine-readable output
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Args)]
struct Repositories {
    /// Bind a local checkout. The references command checks only the spelling.
    #[arg(long, value_name = "NAME=PATH")]
    repo: Vec<String>,
}

// A global repeatable option in clap can replace all values before
// the subcommand with the list after it. Parse the same typed option
// on each side, then validate every binding together.
fn parse_cli(
    args: impl IntoIterator<Item = impl Into<std::ffi::OsString> + Clone>,
) -> clap::error::Result<Cli> {
    let mut matches = Cli::command()
        .mut_subcommands(Repositories::augment_args)
        .mut_subcommand("metrics", |cmd| cmd.mut_arg("repo", |arg| arg.hide(true)))
        .try_get_matches_from(args)?;
    let after = matches
        .subcommand()
        .map(|(_, args)| Repositories::from_arg_matches(args))
        .transpose()?;
    let mut cli = Cli::from_arg_matches_mut(&mut matches)?;
    if let Some(after) = after {
        cli.repositories.repo.extend(after.repo);
    }
    Ok(cli)
}

#[derive(clap::Args, Clone, Copy, Default)]
struct ReportView {
    /// Replace passage text with counts
    #[arg(long)]
    summary: bool,
    /// Summarize with source indices for changed or broken selectors
    #[arg(long)]
    selectors: bool,
    /// Group identical source findings and keep a summary of every claim
    #[arg(long, conflicts_with = "selectors")]
    by_source: bool,
}

#[derive(Subcommand)]
enum Command {
    /// Replay the removal of a Linux build in memory
    ///
    /// One release list controls two instructions. Check whether the Linux
    /// build shipped before changing the README or the download step.
    Demo,
    /// List changed sources and pending reviews without failing on findings.
    ///
    /// Read the affected passages before deciding whether to change them.
    /// A report with findings exits 0. Invalid input or a missing revision exits 2.
    Affected {
        /// Compare working files with this local Git revision
        #[arg(long)]
        since: String,
        /// Show only changes to selected sources and their dependents, including breakage
        #[arg(long)]
        changes_only: bool,
        /// Compare a bound repository instead of this checkout
        #[arg(long = "in", value_name = "NAME")]
        repository: Option<String>,
        #[command(flatten)]
        view: ReportView,
    },
    /// Try a literal or JSON edit in memory. Exit 1 if it would reopen no claims.
    Probe(probe_cli::ProbeArgs),
    /// Check glossary terms, retired names, versioned spec statements, and evidence pointers
    Spec(spec_cli::SpecArgs),
    /// Replay source and document edits from cumulus.tests.json and check the exact affected claims
    Test,
    /// Measure local review time, corrections, and missed mistakes. Off by default.
    ///
    /// Run 'cumulus metrics enable' once in a directory to keep daily totals on
    /// this machine. Cumulus counts reported claims and times commands.
    /// You choose which reviews to time. Include reviews with no corrections.
    /// Here is a sample for three active minutes.
    ///
    ///   cumulus metrics sample --minutes 3 --corrections 0
    ///
    /// Run 'cumulus metrics' for a 30-day summary or add --json for daily totals.
    Metrics(metrics::Args),
    /// Exit 1 for failed checks or pending reviews
    ///
    /// Start with `cumulus affected --since HEAD` to inspect local changes.
    /// Use `check` to enforce source checks, saved reviews, and deadlines.
    /// Set maxAgeDays on a claim to require its first review and renewals.
    /// A saved review without a deadline expires after 30 UTC days.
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
    /// Find surviving text that lost its review markers or selectors
    Coverage {
        /// Compare the current passages with those at a local commit
        #[arg(
            long,
            value_name = "REF",
            conflicts_with = "against",
            required_unless_present = "against"
        )]
        since: Option<String>,
        /// Use a directory with its own registry and earlier documents
        #[arg(long, value_name = "DIR")]
        against: Option<std::path::PathBuf>,
        /// Exit 1 when a matching passage lost coverage
        #[arg(long)]
        fail_on_loss: bool,
        /// Exit 1 if a former document stays tracked outside the registry, including an exact move
        #[arg(long, conflicts_with = "against")]
        fail_on_exclusion: bool,
        /// Show changed term matches outside all selected passages, including deleted text
        #[arg(long)]
        candidates: bool,
    },
    /// List every claim with its occurrences
    Scan {
        #[command(flatten)]
        view: ReportView,
    },
    /// Export passages for retrieval, one JSON object per line or an array with --json
    Chunks {
        /// Limit the output to one claim
        id: Option<String>,
        /// Withhold all passages and exit 1 if any claim lacks current support
        #[arg(long)]
        require_reviews: bool,
        /// Emit one object per line (default)
        #[arg(long)]
        jsonl: bool,
    },
    /// List URLs or trace a URL or repository to passages offline
    References(ReferenceArgs),
    /// Search registered documents, including unmarked lines
    Find { text: String },
    /// Find possible mentions without requiring a review
    ///
    /// Use terms on a related claim for wording worth finding. A match
    /// alone leaves the line unmarked. Both claim and watch markers
    /// attach passages to the review.
    Candidates {
        /// Skip complete passages. A JSON pointer leaves its line searchable.
        #[arg(long)]
        uncovered: bool,
    },
    /// Show a claim and its review instructions
    Explain { id: String },
    /// Prepare review decisions for specific claim IDs
    ///
    /// Pass one or more IDs, as in `cumulus prepare cli.platforms`. Without IDs,
    /// include every claim due under `check --require-reviews`, even when `check` passes.
    Prepare { ids: Vec<String> },
    /// Read completed decisions on stdin. Print the full review map as JSON on success.
    RecordBatch,
    /// Print updated reviews as JSON for inspection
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
        // Registry values and passages must stay on the report line that
        // owns them. Preserve the original strings in machine output.
        if c.is_control()
            || matches!(c, '\u{061c}' | '\u{200e}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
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

#[derive(Serialize)]
struct BySource<'a> {
    sources: Vec<cumulus::SourceGroup<'a>>,
    claims: Vec<Summary<'a>>,
}

fn print_sources(out: &mut impl Write, sources: Vec<cumulus::SourceGroup<'_>>) -> Result<()> {
    // Collapse repeated diagnostics within one claim for display. Shared
    // selectors keep their exact owners. JSON always keeps each definition.
    let mut lines: Vec<cumulus::SourceGroup<'_>> = Vec::new();
    let mut positions = IndexMap::new();
    for mut source in sources {
        if source.uses.len() == 1 {
            let (&id, indices) = source.uses.first_mut().unwrap();
            let key = (
                source.repository,
                source.path,
                source.kind,
                source.changed,
                source.problem,
                id,
            );
            let pos = *positions.entry(key).or_insert(lines.len());
            if let Some(first) = lines.get_mut(pos) {
                first.uses[id].append(indices);
                continue;
            }
        }
        lines.push(source);
    }
    for source in lines {
        if let Some(name) = source.repository {
            write!(out, "{name}:")?;
        }
        write!(out, "{}  {}", safe(source.path), source.kind)?;
        if source.changed {
            write!(out, "  changed")?;
        }
        if let Some(problem) = source.problem {
            write!(out, "  {problem}")?;
        }
        for (id, mut indices) in source.uses {
            indices.sort_unstable();
            write!(out, "  {id}[")?;
            for (n, index) in indices.iter().enumerate() {
                if n != 0 {
                    write!(out, ",")?;
                }
                write!(out, "{index}")?;
            }
            write!(out, "]")?;
        }
        writeln!(out)?;
    }
    Ok(())
}

fn report(out: &mut impl Write, rows: &[&Row], machine: bool, view: ReportView) -> Result<()> {
    let summary = view.summary || view.selectors || view.by_source;
    let sources = view
        .by_source
        .then(|| cumulus::group_sources(rows))
        .transpose()?;
    if machine && summary {
        let claims = rows
            .iter()
            .map(|r| Summary {
                id: &r.id,
                status: r.status,
                reasons: &r.reasons,
                occurrence_count: r.occurrences.len(),
                source_findings: view.selectors.then_some(&r.source_findings),
                fingerprint: &r.fingerprint,
            })
            .collect::<Vec<_>>();
        return match sources {
            Some(sources) => json(out, &BySource { sources, claims }),
            None => json(out, &claims),
        };
    }
    if machine {
        return json(out, &rows);
    }
    if let Some(sources) = sources {
        print_sources(out, sources)?;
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
            for (i, reason) in row.reasons.iter().enumerate() {
                if view.by_source && row.is_source_reason(i) {
                    continue;
                }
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
    let mut measurement = metrics::Measurement::start(&cli.command);
    let result = execute(cli, out, status, &mut measurement).and_then(|()| Ok(out.flush()?));
    if result.is_err() && *status == 0 {
        *status = 2;
    }
    measurement.finish(*status, result.is_ok());
    result
}

fn execute(
    cli: Cli,
    out: &mut impl Write,
    status: &mut u8,
    metrics: &mut metrics::Measurement,
) -> Result<()> {
    use Command::*;
    let bindings = cumulus::repository_bindings(cli.repositories.repo.iter().map(String::as_str))?;
    ensure!(
        !(cli.json && matches!(cli.command, Chunks { jsonl: true, .. })),
        "choose --json or --jsonl"
    );
    if let Metrics(args) = &cli.command {
        ensure!(
            bindings.is_empty(),
            "metrics apply to the current directory"
        );
        return args.run(cli.json, out);
    }
    if matches!(cli.command, Demo) {
        report(
            out,
            &cumulus::demo()?.rows().collect::<Vec<_>>(),
            cli.json,
            ReportView::default(),
        )?;
        return Ok(());
    }
    if let Spec(args) = &cli.command {
        return args.run(cli.json, out, status);
    }
    let require_reviews = match &cli.command {
        Prepare { .. } => true,
        Check {
            require_reviews, ..
        }
        | Chunks {
            require_reviews, ..
        } => *require_reviews,
        _ => false,
    };
    let mut project = Project::open(".")?.require_reviews(require_reviews);
    if let Coverage {
        since,
        against,
        fail_on_loss,
        fail_on_exclusion,
        candidates,
    } = &cli.command
    {
        let project = project.coverage_candidates(*candidates);
        let report = match (since, against) {
            (Some(reference), None) => project.coverage_since(reference)?,
            (None, Some(dir)) => project.coverage_against(&Project::open(dir)?)?,
            _ => anyhow::bail!("choose --since REF or --against DIR"),
        };
        let exclusions = report.exclusions.as_deref().unwrap_or_default();
        if cli.json {
            json(out, &report)?;
        } else {
            for gap in &report.gaps {
                let place = |p: &cumulus::CoverageLocation| {
                    let mut text = format!("{}:{}", safe(&p.path), p.start_line);
                    if p.end_line != p.start_line {
                        text.push_str(&format!("-{}", p.end_line));
                    }
                    if let Some(pointer) = &p.pointer {
                        text.push_str(&format!(" [{}]", safe(pointer)));
                    }
                    text
                };
                writeln!(
                    out,
                    "{}  {} {} without a claim  {} at {}{}",
                    place(&gap.current),
                    gap.words,
                    if gap.words == 1 { "word" } else { "words" },
                    gap.claims.join(", "),
                    place(&gap.previous),
                    if gap.ambiguous {
                        " (repeated text)"
                    } else {
                        ""
                    }
                )?;
            }
            if let Some(candidates) = report.candidates.as_deref() {
                for candidate in candidates {
                    let pointer = candidate
                        .pointer
                        .as_ref()
                        .map(|p| format!(" [{}]", safe(p)))
                        .unwrap_or_default();
                    writeln!(
                        out,
                        "candidate  {}{}  {}  {} {}  previous {:?}  current {:?}",
                        safe(&candidate.path),
                        pointer,
                        candidate.matches.join(", "),
                        candidate.change.label(),
                        candidate.count,
                        candidate.previous_lines,
                        candidate.current_lines
                    )?;
                }
            }
            let mut known = exclusions.iter().peekable();
            for path in &report.unregistered {
                match known.next_if(|item| item.previous == *path) {
                    Some(item) if item.current != *path => writeln!(
                        out,
                        "identical file outside the registry  {}  from {}",
                        safe(&item.current),
                        safe(path)
                    )?,
                    Some(_) => writeln!(out, "tracked outside the registry  {}", safe(path))?,
                    None => writeln!(out, "outside the current registry  {}", safe(path))?,
                }
            }
            let plural = |n| if n == 1 { "" } else { "s" };
            if !exclusions.is_empty() {
                write!(
                    out,
                    "{} excluded document{}, ",
                    exclusions.len(),
                    plural(exclusions.len())
                )?;
            }
            writeln!(
                out,
                "{} possible gap{} in {} document{} since {} ({}-word windows, whole lines, and splits)",
                report.gaps.len(),
                plural(report.gaps.len()),
                report.current_documents,
                plural(report.current_documents),
                report.base.as_deref().unwrap_or("the previous snapshot"),
                report.window_words
            )?;
        }
        // A coverage finding requires a complete report, including buffered bytes.
        out.flush()?;
        let finding = (*fail_on_loss && !report.gaps.is_empty())
            || (*fail_on_exclusion && !exclusions.is_empty());
        *status = u8::from(finding);
        return Ok(());
    }
    if let References(args) = &cli.command {
        return references(&project, args, out, cli.json, status);
    }
    for (name, path) in bindings {
        project.bind(name, path)?;
    }
    if let Probe(args) = &cli.command {
        return args.run(&project, cli.json, out, status);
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
            // Check the complete analysis before filtering or writing the first byte.
            if require_reviews && analysis.pending().next().is_some() {
                if let Some(id) = id {
                    analysis.row(id)?;
                }
                *status = 1;
                anyhow::bail!(
                    "passages withheld. Run `cumulus check --require-reviews` to see which claims need review"
                );
            }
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
            let changed: Vec<_> = analysis.changes().collect();
            report(out, &changed, cli.json, *view)?;
            metrics.observe(&changed);
        }
        Check { view, .. } | Affected { view, .. } => {
            let pending: Vec<_> = analysis.pending().collect();
            // Establish the decision before writing either buffered or streamed
            // output. A closed reader cannot turn a failed check into a pass.
            if !pending.is_empty() && matches!(cli.command, Check { .. }) {
                *status = 1;
            }
            report(out, &pending, cli.json, *view)?;
            metrics.observe(&pending);
        }
        Demo
        | Metrics(_)
        | Spec(_)
        | Coverage { .. }
        | RecordBatch
        | Test
        | Probe(_)
        | References(_) => {
            unreachable!()
        }
    }
    Ok(())
}

fn main() -> ExitCode {
    let cli = parse_cli(std::env::args_os()).unwrap_or_else(|e| {
        if e.kind() == ErrorKind::DisplayVersion {
            println!("{}", env!("CARGO_PKG_VERSION"));
            std::process::exit(0);
        }
        e.exit()
    });
    let mut out = io::BufWriter::new(io::stdout().lock());
    let mut status = 0;
    if let Err(err) = run(cli, &mut out, &mut status) {
        let _ = writeln!(
            io::stderr().lock(),
            "cumulus: {}",
            safe(&format!("{err:#}"))
        );
    }
    ExitCode::from(status)
}
