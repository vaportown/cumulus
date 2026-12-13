//! Render offline citation reports without reading or changing review state.
use crate::{json, safe};
use anyhow::Result;
use cumulus::Project;
use serde::Serialize;
use std::io::Write;

#[derive(clap::Args)]
pub(crate) struct ReferenceArgs {
    /// Trace this URL to passages and dependents. Omit to list citations.
    #[arg(group = "lookup")]
    url: Option<String>,
    /// Export every citation and its dependents in one document scan
    #[arg(long, group = "lookup")]
    graph: bool,
    /// Match the full spelling, including the fragment
    #[arg(long, requires = "url", conflicts_with = "graph")]
    exact: bool,
    /// Return the source indices, dependencies, and passage counts
    #[arg(long, requires = "lookup")]
    summary: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ReferenceSummary<'a> {
    id: &'a str,
    direct: &'a [cumulus::Citation],
    via: &'a [String],
    occurrence_count: usize,
}

fn print_citations(out: &mut impl Write, citations: &[cumulus::Citation]) -> Result<()> {
    for c in citations {
        write!(out, "  sources[{}]  {}  ", c.index, c.url.escape_debug())?;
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
    let rows = if let Some(url) = args.url.as_deref() {
        let mode = if args.exact {
            cumulus::ReferenceMode::Exact
        } else {
            cumulus::ReferenceMode::Resource
        };
        project.referencing(url, mode)?
    } else if args.graph {
        project.reference_graph()?
    } else {
        let groups = project.references()?;
        if machine {
            return json(out, &groups);
        }
        for group in groups {
            writeln!(out, "{}", group.id)?;
            print_citations(out, &group.direct)?;
        }
        return Ok(());
    };
    if rows.is_empty() && args.url.is_some() {
        *status = 1;
    }
    if machine && args.summary {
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
    if *status == 1 {
        writeln!(out, "No registered source URL matched.")?;
    }
    for row in rows {
        write!(out, "{}  occurrences={}", row.id, row.occurrences.len())?;
        if !row.via.is_empty() {
            write!(out, "  via {}", row.via.join(", "))?;
        }
        writeln!(out)?;
        print_citations(out, &row.direct)?;
        if !args.summary {
            writeln!(out, "  {}", safe(&row.statement))?;
            writeln!(out, "  {}", safe(&row.review))?;
            for occurrence in row.occurrences {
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
