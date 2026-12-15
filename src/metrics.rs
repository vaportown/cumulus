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
#[command(args_conflicts_with_subcommands = true)]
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
                history.enabled = true;
                "Local metrics on for this directory."
            }
            Some(Action::Disable) => {
                history.enabled = false;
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
            && (history.enabled || location.present())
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

#[derive(Default)]
pub(super) struct Measurement {
    active: Option<(Location, &'static str, Instant)>,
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
            .map(|location| (location, name, Instant::now()));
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

    pub fn finish(mut self, status: u8) {
        let Some((location, name, start)) = self.active else {
            return;
        };
        let elapsed = start.elapsed().as_micros().try_into().unwrap_or(u64::MAX);
        self.data.command(name, elapsed, status);
        let today = OffsetDateTime::now_utc().date();
        let save = || -> Result<()> {
            if let Some(store) = location.open(false)? {
                let mut history = store.read(today)?;
                if history.enabled {
                    history.add(today, &self.data);
                    store.save(&history)?;
                }
            }
            Ok(())
        };
        // An optional measurement can never change the command's exit code.
        if save().is_err() {
            let _ = writeln!(
                io::stderr().lock(),
                "cumulus: could not save local metrics. Run 'cumulus metrics' to inspect them."
            );
        }
    }
}
