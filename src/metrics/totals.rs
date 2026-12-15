use anyhow::{Result, ensure};
use cumulus::{ReviewTrigger, Row};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, io::Write};

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Timing {
    pub runs: u64,
    pub exit1: u64,
    pub errors: u64,
    pub elapsed_micros: u64,
}

#[derive(Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Outcomes {
    pub samples: u64,
    pub active_seconds: u64,
    pub corrections: u64,
    pub zero_correction_samples: u64,
    pub unnecessary: u64,
    pub misses: u64,
}

impl Outcomes {
    fn add(&mut self, other: &Self) {
        self.samples = self.samples.saturating_add(other.samples);
        self.active_seconds = self.active_seconds.saturating_add(other.active_seconds);
        self.corrections = self.corrections.saturating_add(other.corrections);
        self.zero_correction_samples = self
            .zero_correction_samples
            .saturating_add(other.zero_correction_samples);
        self.unnecessary = self.unnecessary.saturating_add(other.unnecessary);
        self.misses = self.misses.saturating_add(other.misses);
    }
    fn empty(&self) -> bool {
        *self == Self::default()
    }
    fn summary(&self) -> serde_json::Value {
        serde_json::json!({
            "samples":self.samples, "activeMinutes":self.minutes(),
            "corrections":self.corrections, "zeroCorrectionSamples":self.zero_correction_samples,
            "minutesPerCorrection":self.minutes_per_correction(), "unnecessary":self.unnecessary,
            "misses":self.misses,
        })
    }
    fn minutes(&self) -> f64 {
        self.active_seconds as f64 / 60.0
    }
    fn minutes_per_correction(&self) -> Option<f64> {
        (self.corrections != 0).then(|| self.minutes() / self.corrections as f64)
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Claim {
    reports: u64,
    triggers: BTreeMap<ReviewTrigger, u64>,
    #[serde(default, skip_serializing_if = "Outcomes::empty")]
    outcomes: Outcomes,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Totals {
    commands: BTreeMap<String, Timing>,
    claims: BTreeMap<String, Claim>,
    outcomes: Outcomes,
}

impl Totals {
    pub fn observe(&mut self, rows: &[&Row]) {
        for row in rows {
            let item = self.claims.entry(row.id.clone()).or_default();
            item.reports = 1;
            for trigger in row.review_triggers() {
                item.triggers.insert(trigger, 1);
            }
        }
    }

    pub fn command(&mut self, name: &str, elapsed_micros: u64, status: u8) {
        self.commands.insert(
            name.into(),
            Timing {
                runs: 1,
                exit1: u64::from(status == 1),
                errors: u64::from(status == 2),
                elapsed_micros,
            },
        );
    }

    pub fn outcome(&mut self, claim: Option<&str>, outcome: Outcomes) {
        if let Some(id) = claim {
            self.claims
                .entry(id.into())
                .or_default()
                .outcomes
                .add(&outcome);
        }
        self.outcomes.add(&outcome);
    }

    pub fn add(&mut self, other: &Self) {
        for (name, item) in &other.commands {
            let cmd = self.commands.entry(name.clone()).or_default();
            cmd.runs = cmd.runs.saturating_add(item.runs);
            cmd.exit1 = cmd.exit1.saturating_add(item.exit1);
            cmd.errors = cmd.errors.saturating_add(item.errors);
            cmd.elapsed_micros = cmd.elapsed_micros.saturating_add(item.elapsed_micros);
        }
        for (id, item) in &other.claims {
            let claim = self.claims.entry(id.clone()).or_default();
            claim.reports = claim.reports.saturating_add(item.reports);
            for (&trigger, count) in &item.triggers {
                let n = claim.triggers.entry(trigger).or_default();
                *n = n.saturating_add(*count);
            }
            claim.outcomes.add(&item.outcomes);
        }
        self.outcomes.add(&other.outcomes);
    }

    pub fn validate(&self) -> Result<()> {
        use clap::Subcommand;
        ensure!(
            self.commands
                .keys()
                .all(|name| super::Command::has_subcommand(name))
                && self.claims.keys().all(|id| cumulus::valid_claim_id(id)),
            "invalid local metrics"
        );
        Ok(())
    }

    pub fn summary(&self) -> Result<serde_json::Value> {
        let mut report = self.outcomes.summary();
        report["commands"] = serde_json::to_value(&self.commands)?;
        report["reports"] = self
            .claims
            .values()
            .fold(0u64, |sum, c| sum.saturating_add(c.reports))
            .into();
        Ok(report)
    }

    pub fn report(&self) -> Result<serde_json::Value> {
        let mut report = self.summary()?;
        let mut claims = serde_json::Map::new();
        for (id, claim) in &self.claims {
            let mut row = claim.outcomes.summary();
            row["reports"] = claim.reports.into();
            row["triggers"] = serde_json::to_value(&claim.triggers)?;
            claims.insert(id.clone(), row);
        }
        report["claims"] = claims.into();
        Ok(report)
    }

    pub fn print(&self, out: &mut impl Write, enabled: bool, days: u8) -> Result<()> {
        writeln!(
            out,
            "Local metrics {}  ·  {} UTC day{}",
            if enabled { "on" } else { "off" },
            days,
            if days == 1 { "" } else { "s" }
        )?;
        let r = &self.outcomes;
        if self.commands.is_empty() && self.claims.is_empty() && r.empty() {
            if enabled {
                writeln!(
                    out,
                    "No measurements in this period. Run a review command to start."
                )?;
            } else {
                writeln!(
                    out,
                    "Run 'cumulus metrics enable' to collect local metrics here."
                )?;
            }
            return Ok(());
        }
        writeln!(
            out,
            "Samples {}  ·  active minutes {:.2}  ·  corrections {}  ·  misses {}",
            r.samples,
            r.minutes(),
            r.corrections,
            r.misses
        )?;
        writeln!(
            out,
            "Samples with no corrections {}  ·  marked unnecessary {}",
            r.zero_correction_samples, r.unnecessary
        )?;
        match r.minutes_per_correction() {
            Some(n) => writeln!(out, "Minutes per correction {n:.2}")?,
            None => writeln!(out, "Minutes per correction unavailable")?,
        }
        if !self.claims.is_empty() {
            let mut claims: Vec<_> = self.claims.iter().collect();
            claims.sort_by_key(|(_, c)| std::cmp::Reverse(c.reports));
            writeln!(
                out,
                "\nClaims include repeat runs. Use --json for all claims and daily totals."
            )?;
            for (id, c) in claims.into_iter().take(10) {
                write!(
                    out,
                    "{id}  reports={}  samples={}  corrections={}  misses={}",
                    c.reports, c.outcomes.samples, c.outcomes.corrections, c.outcomes.misses
                )?;
                for (trigger, count) in &c.triggers {
                    let label = serde_json::to_value(trigger)?;
                    write!(out, "  {}={count}", label.as_str().unwrap_or("trigger"))?;
                }
                writeln!(out)?;
            }
        }
        if !self.commands.is_empty() {
            writeln!(
                out,
                "\nCommand time includes output and excludes saving metrics."
            )?;
            for (name, t) in &self.commands {
                writeln!(
                    out,
                    "{name}  runs={}  mean={:.2} ms  exit1={}  errors={}",
                    t.runs,
                    t.elapsed_micros as f64 / t.runs.max(1) as f64 / 1000.0,
                    t.exit1,
                    t.errors
                )?;
            }
        }
        Ok(())
    }
}
