//! Optional local measurements. Recording a verdict says nothing about
//! whether the reviewer found a mistake. Only explicit samples count.
mod store;
mod totals;

use super::Command;
use anyhow::{Result, ensure};
use clap::Subcommand;
use cumulus::Row;
use std::{
    io::{self, Write},
    time::Instant,
};
use store::{History, Location};
use time::OffsetDateTime;
use totals::{Outcomes, Totals};

#[derive(clap::Args)]
pub(super) struct Args {
    /// Include today and the preceding UTC days, up to 30 days in total
    #[arg(long, value_parser = clap::value_parser!(u8).range(1..=30))]
    days: Option<u8>,
    #[command(subcommand)]
    action: Option<Action>,
}

#[derive(Subcommand)]
enum Action {
    /// Collect daily command times and claim counts for this directory
    Enable,
    /// Stop collecting and keep the local sample
    Disable,
    /// Delete this directory's local metrics and stop collecting
    Clear,
    /// Record one timed review, even if it found no mistakes
    Sample {
        /// Active minutes, excluding builds and interruptions. Fractions are allowed.
        #[arg(long = "minutes", value_parser = seconds, value_name = "MINUTES")]
        active_seconds: u32,
        /// Distinct reader mistakes corrected across all formats. Use 0 for none.
        #[arg(long)]
        corrections: u32,
        /// Attribute a single-claim review to this ID
        #[arg(long, value_parser = claim_id)]
        claim: Option<String>,
        /// Mark this review as avoidable. Requires zero corrections.
        #[arg(long)]
        unnecessary: bool,
    },
    /// Count one mistake the report missed, including an unmarked passage
    Miss {
        /// Attribute the miss to a claim when known
        #[arg(long, value_parser = claim_id)]
        claim: Option<String>,
    },
}

fn claim_id(id: &str) -> Result<String, String> {
    cumulus::valid_claim_id(id)
        .then(|| id.to_owned())
        .ok_or_else(|| "expected a claim ID".to_owned())
}

fn seconds(minutes: &str) -> Result<u32, String> {
    let seconds = minutes.parse::<f64>().unwrap_or_default() * 60.0;
    if !(1.0..=86400.0).contains(&seconds) {
        return Err("enter an active duration from one second to 24 hours".into());
    }
    Ok(seconds.round() as u32)
}

impl Args {
    pub fn run(&self, machine: bool, out: &mut impl Write) -> Result<()> {
        ensure!(
            self.action.is_none() || self.days.is_none(),
            "use --days with the metrics report"
        );
        let today = OffsetDateTime::now_utc().date();
        let location = Location::here()?;
        let store = location.open(matches!(self.action, Some(Action::Enable)))?;
        if let Some(Action::Clear) = self.action
            && let Some(store) = &store
        {
            store.clear()?;
        }
        let mut history = match &store {
            Some(store) => store.read(today)?,
            None => History::default(),
        };
        let message = match &self.action {
            Some(Action::Enable) => {
                if history.generation.is_none() {
                    history.generation =
                        Some(getrandom::u64().map_err(|_| {
                            anyhow::anyhow!("cannot start a new metrics collection")
                        })?);
                }
                "Local metrics on for this directory."
            }
            Some(Action::Disable) => {
                history.generation = None;
                "Local metrics off. Saved totals retained."
            }
            Some(Action::Clear) => "Local metrics off. Saved totals deleted.",
            Some(Action::Miss { claim }) => {
                history.record(
                    today,
                    claim.as_deref(),
                    Outcomes {
                        misses: 1,
                        ..Default::default()
                    },
                )?;
                "Recorded one mistake the report missed."
            }
            Some(Action::Sample {
                active_seconds,
                corrections,
                claim,
                unnecessary,
            }) => {
                ensure!(
                    !unnecessary || *corrections == 0,
                    "an unnecessary review must have zero corrections"
                );
                history.record(
                    today,
                    claim.as_deref(),
                    Outcomes {
                        samples: 1,
                        active_seconds: u64::from(*active_seconds),
                        corrections: u64::from(*corrections),
                        zero_correction_samples: u64::from(*corrections == 0),
                        unnecessary: u64::from(*unnecessary),
                        misses: 0,
                    },
                )?;
                "Recorded one review sample."
            }
            None => "",
        };
        if let Some(store) = store
            && !matches!(self.action, None | Some(Action::Clear))
            && (history.generation.is_some() || location.present())
        {
            store.save(&history)?;
        }
        if self.action.is_some() && !machine {
            writeln!(out, "{message}")?;
            return Ok(());
        }
        history.print(today, self.days.unwrap_or(30), machine, out)
    }
}

struct Active {
    location: Location,
    generation: u64,
    name: &'static str,
    start: Instant,
}

fn warn() {
    let _ = writeln!(
        io::stderr().lock(),
        "cumulus: skipped a local measurement. Run 'cumulus metrics' to inspect the totals."
    );
}

#[derive(Default)]
pub(super) struct Measurement {
    active: Option<Active>,
    data: Totals,
}

impl Measurement {
    pub fn start(command: &Command) -> Self {
        let name = match command {
            Command::Affected { .. } => "affected",
            Command::Check { .. } => "check",
            Command::Coverage { .. } => "coverage",
            Command::Test => "test",
            Command::Scan { .. } => "scan",
            Command::Explain { .. } => "explain",
            Command::Find { .. } => "find",
            Command::Candidates { .. } => "candidates",
            Command::Prepare { .. } => "prepare",
            Command::Record { .. } => "record",
            Command::RecordBatch => "record-batch",
            Command::Probe(_) => "probe",
            Command::References(_) => "references",
            Command::Chunks { .. } => "chunks",
            Command::Spec(_) | Command::Demo | Command::Metrics(_) => return Self::default(),
        };
        let active = Location::here()
            .ok()
            .filter(Location::present)
            .and_then(|location| {
                let today = OffsetDateTime::now_utc().date();
                let generation = match location.open(false) {
                    Ok(Some(store)) => store.read(today).map(|h| h.generation),
                    Ok(None) => return None,
                    Err(err) => Err(err),
                };
                match generation {
                    Ok(Some(generation)) => Some(Active {
                        location,
                        generation,
                        name,
                        start: Instant::now(),
                    }),
                    Ok(None) => None,
                    Err(_) => {
                        warn();
                        None
                    }
                }
            });
        Self {
            active,
            ..Default::default()
        }
    }

    pub fn observe(&mut self, rows: &[&Row]) {
        if self.active.is_some() {
            self.data.observe(rows);
        }
    }

    pub fn finish(mut self, status: u8, complete: bool) {
        let Some(Active {
            location,
            generation,
            name,
            start,
        }) = self.active
        else {
            return;
        };
        // A closed output pipe can fail during the report or the final flush.
        // Time the command in either case, but count only complete reports.
        if !complete {
            self.data = Totals::default();
        }
        let elapsed = start.elapsed().as_micros().try_into().unwrap_or(u64::MAX);
        self.data.command(name, elapsed, status);
        let today = OffsetDateTime::now_utc().date();
        let save = || -> Result<()> {
            if let Some(store) = location.open(false)? {
                let mut history = store.read(today)?;
                if history.generation == Some(generation) {
                    history.add(today, &self.data);
                    store.save(&history)?;
                }
            }
            Ok(())
        };
        // An optional measurement can never change the command's exit code.
        if save().is_err() {
            warn();
        }
    }
}
