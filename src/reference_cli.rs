//! Render offline citation reports without reading or changing review state.
use crate::{json, safe};
use anyhow::Result;
use cumulus::Project;
use serde::Serialize;
use std::io::Write;

#[derive(clap::Args)]
pub(crate) struct ReferenceArgs {
    /// Trace this URL to passages and dependents. With no lookup, list URLs.
    #[arg(group = "lookup")]
    url: Option<String>,
    /// Trace a repository alias, including sources without a URL
    #[arg(long = "in", value_name = "NAME", group = "lookup")]
    repository: Option<String>,
    /// Export every citation and its dependents in one document scan
    #[arg(long, group = "lookup")]
    graph: bool,
    /// Match the full spelling, including the fragment
    #[arg(long, requires = "url", conflicts_with_all = ["graph", "repository"])]
    exact: bool,
    /// Read only cumulus.json. Report passages as unscanned.
    #[arg(long, requires = "lookup", conflicts_with = "summary")]
    registry_only: bool,
    /// Return the source indices, dependencies, and passage counts
    #[arg(long, requires = "lookup")]
    summary: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ReferenceSummary<'a, U> {
    id: &'a str,
    direct: &'a [cumulus::SourceCitation<U>],
    via: &'a [String],
    occurrence_count: usize,
}

type Url<U> = fn(&U) -> Option<&str>;

fn print_citations<U>(
    out: &mut impl Write,
    citations: &[cumulus::SourceCitation<U>],
    url: Url<U>,
) -> Result<()> {
    for c in citations {
        write!(out, "  sources[{}]  ", c.index)?;
        if let Some(value) = url(&c.url) {
            write!(out, "{}  ", value.escape_debug())?;
        }
        if let Some(repo) = &c.repository {
            write!(out, "{repo}:")?;
        }
        writeln!(out, "{}", c.path.escape_debug())?;
    }
    Ok(())
}

pub(crate) fn references(
    project: &Project,
    args: &ReferenceArgs,
    out: &mut impl Write,
    machine: bool,
    status: &mut u8,
) -> Result<()> {
    if args.url.is_none() && args.repository.is_none() && !args.graph {
        let groups = project.references()?;
        if machine {
            return json(out, &groups);
        }
        for group in groups {
            writeln!(out, "{}", group.id)?;
            print_citations(out, &group.direct, |url| Some(url))?;
        }
        return Ok(());
    }
    let mode = if args.exact {
        cumulus::ReferenceMode::Exact
    } else {
        cumulus::ReferenceMode::Resource
    };
    let mut report_miss = |empty: bool| -> Result<()> {
        if empty && !args.graph {
            *status = 1;
            if !machine {
                let key = if args.repository.is_some() {
                    "repository"
                } else {
                    "source URL"
                };
                writeln!(out, "No registered {key} matched.")?;
            }
        }
        Ok(())
    };
    if let Some(name) = &args.repository {
        if args.registry_only {
            let rows = project.repository_plan(name)?;
            report_miss(rows.is_empty())?;
            return print_plan(out, machine, &rows, Option::as_deref);
        }
        let rows = project.repository_references(name)?;
        report_miss(rows.is_empty())?;
        return print_rows(out, machine, &rows, args.summary, Option::as_deref);
    }
    if args.registry_only {
        let rows = project.registry_references(args.url.as_deref().map(|url| (url, mode)))?;
        report_miss(rows.is_empty())?;
        return print_plan(out, machine, &rows, |url| Some(url));
    }
    let rows = match args.url.as_deref() {
        Some(url) => project.referencing(url, mode)?,
        None => project.reference_graph()?,
    };
    report_miss(rows.is_empty())?;
    print_rows(out, machine, &rows, args.summary, |url| Some(url))
}

fn print_plan<U: Serialize>(
    out: &mut impl Write,
    machine: bool,
    rows: &[cumulus::SourceImpact<cumulus::Unscanned, U>],
    url: Url<U>,
) -> Result<()> {
    if machine {
        return json(out, &rows);
    }
    for row in rows {
        write!(out, "{}  passages=unscanned", row.id)?;
        print_claim(out, row, false, url)?;
    }
    Ok(())
}

fn print_rows<U: Serialize>(
    out: &mut impl Write,
    machine: bool,
    rows: &[cumulus::SourceImpact<Vec<cumulus::Occurrence>, U>],
    summary: bool,
    url: Url<U>,
) -> Result<()> {
    if machine && summary {
        return json(
            out,
            &rows
                .iter()
                .map(|row| ReferenceSummary {
                    id: &row.id,
                    direct: &row.direct,
                    via: &row.via,
                    occurrence_count: row.occurrences.len(),
                })
                .collect::<Vec<_>>(),
        );
    }
    if machine {
        return json(out, &rows);
    }
    for row in rows {
        write!(out, "{}  occurrences={}", row.id, row.occurrences.len())?;
        print_claim(out, row, summary, url)?;
        if !summary {
            for occurrence in &row.occurrences {
                write!(
                    out,
                    "  {}:{}",
                    occurrence.path.escape_debug(),
                    occurrence.line
                )?;
                if let cumulus::Anchor::Quote { scene, pointer, .. } = &occurrence.anchor {
                    if let Some(label) = scene {
                        write!(out, "  scene={label:?}")?;
                    }
                    if let Some(pointer) = pointer {
                        write!(out, "  pointer={pointer:?}")?;
                    }
                }
                writeln!(out, "  {}", safe(&occurrence.text))?;
            }
        }
    }
    Ok(())
}

fn print_claim<T, U>(
    out: &mut impl Write,
    row: &cumulus::SourceImpact<T, U>,
    summary: bool,
    url: Url<U>,
) -> Result<()> {
    if !row.via.is_empty() {
        write!(out, "  via {}", row.via.join(", "))?;
    }
    writeln!(out)?;
    print_citations(out, &row.direct, url)?;
    if !summary {
        writeln!(out, "  {}", safe(&row.statement))?;
        writeln!(out, "  {}", safe(&row.review))?;
    }
    Ok(())
}
