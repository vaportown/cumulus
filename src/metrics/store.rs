//! Keep one private file per checkout. A lock on the directory covers
//! reading, updating, and replacing the file, never the command itself.
use super::totals::{Outcomes, Totals};
use anyhow::{Context, Result, ensure};
use rustix::{
    fs::{self, AtFlags, Mode, OFlags},
    io::Errno,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    env,
    fs::{DirBuilder, File, TryLockError},
    io::{Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt},
    path::PathBuf,
    time::{Duration, Instant},
};
use time::{Date, macros::format_description};

const LIMIT: u64 = 4 << 20;
const LOCK_WAIT: Duration = Duration::from_secs(1);
const READ: OFlags = OFlags::RDONLY
    .union(OFlags::CLOEXEC)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::NONBLOCK);

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct History {
    // Each opt-in has a different local generation. A command spanning
    // disable or clear must not write into a subsequent collection.
    pub generation: Option<u64>,
    days: BTreeMap<String, Totals>,
}

impl History {
    pub fn add(&mut self, date: Date, update: &Totals) {
        self.days.entry(date.to_string()).or_default().add(update);
    }

    pub fn record(&mut self, date: Date, claim: Option<&str>, outcome: Outcomes) -> Result<()> {
        ensure!(
            self.generation.is_some(),
            "run 'cumulus metrics enable' in this directory first"
        );
        self.days
            .entry(date.to_string())
            .or_default()
            .outcome(claim, outcome);
        Ok(())
    }

    pub fn print(&self, date: Date, days: u8, machine: bool, out: &mut impl Write) -> Result<()> {
        let start = (date - time::Duration::days(i64::from(days) - 1)).to_string();
        let mut totals = Totals::default();
        let mut daily = serde_json::Map::new();
        for (key, day) in self.days.range(start..=date.to_string()) {
            totals.add(day);
            if machine {
                daily.insert(key.clone(), day.summary()?);
            }
        }
        if machine {
            let mut report = totals.report()?;
            report["enabled"] = self.generation.is_some().into();
            report["days"] = days.into();
            report["daily"] = daily.into();
            crate::json(out, &report)
        } else {
            totals.print(out, self.generation.is_some(), days)
        }
    }

    fn retain(&mut self, today: Date) -> Result<()> {
        for (key, day) in &self.days {
            Date::parse(key, format_description!("[year]-[month]-[day]"))?;
            day.validate()?;
        }
        let start = (today - time::Duration::days(29)).to_string();
        self.days.retain(|date, _| date >= &start);
        Ok(())
    }
}

pub(super) struct Location {
    dir: PathBuf,
    name: String,
}

impl Location {
    pub fn here() -> Result<Self> {
        let cwd = env::current_dir()?;
        let root = env::var_os("XDG_STATE_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| {
                env::var_os("HOME")
                    .map(PathBuf::from)
                    .filter(|p| p.is_absolute())
                    .map(|p| p.join(".local/state"))
            })
            .context("set HOME or XDG_STATE_HOME to an absolute directory")?;
        let dir = root.join("cumulus/metrics");
        ensure!(
            !dir.starts_with(&cwd)
                && !dir
                    .components()
                    .any(|part| part == std::path::Component::ParentDir),
            "choose a state directory outside the project"
        );
        let digest = Sha256::digest(cwd.as_os_str().as_encoded_bytes());
        Ok(Self {
            dir,
            name: format!("{digest:x}.json"),
        })
    }

    pub fn present(&self) -> bool {
        self.dir.join(&self.name).try_exists().unwrap_or(false)
    }

    pub fn open(&self, create: bool) -> Result<Option<Store>> {
        if create || self.dir.exists() {
            let base = self
                .dir
                .ancestors()
                .find(|dir| dir.exists())
                .context("missing state directory")?;
            ensure!(
                !base.canonicalize()?.starts_with(env::current_dir()?),
                "choose a state directory outside the project"
            );
        }
        if create {
            DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(&self.dir)?;
        }
        let dir = match fs::open(&self.dir, READ | OFlags::DIRECTORY, Mode::empty()) {
            Ok(fd) => File::from(fd),
            Err(Errno::NOENT) if !create => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        let meta = dir.metadata()?;
        ensure!(
            meta.uid() == rustix::process::geteuid().as_raw() && meta.mode() & 0o077 == 0,
            "Cumulus needs a private state directory (0700)"
        );
        // A suspended writer must not hold up a review indefinitely, but a
        // busy machine can delay a brief update by much longer than a few
        // milliseconds. Back off up to one second in total.
        let deadline = Instant::now() + LOCK_WAIT;
        let mut pause = Duration::from_millis(2);
        loop {
            match dir.try_lock() {
                Ok(()) => break,
                Err(TryLockError::WouldBlock) if Instant::now() < deadline => {
                    std::thread::sleep(pause);
                    pause = (pause * 2).min(Duration::from_millis(50));
                }
                Err(e) => return Err(e.into()),
            }
        }
        Ok(Some(Store {
            dir,
            name: self.name.clone(),
        }))
    }
}

pub(super) struct Store {
    dir: File,
    name: String,
}

impl Store {
    pub fn read(&self, today: Date) -> Result<History> {
        let file = match fs::openat(&self.dir, self.name.as_str(), READ, Mode::empty()) {
            Ok(fd) => File::from(fd),
            Err(Errno::NOENT) => return Ok(History::default()),
            Err(e) => return Err(e.into()),
        };
        let meta = file.metadata()?;
        ensure!(
            meta.is_file()
                && meta.nlink() == 1
                && meta.uid() == rustix::process::geteuid().as_raw()
                && meta.mode() & 0o077 == 0,
            "expected a private metrics file"
        );
        let mut data = Vec::new();
        file.take(LIMIT + 1).read_to_end(&mut data)?;
        ensure!(data.len() as u64 <= LIMIT, "local metrics exceed 4 MiB");
        let mut history: History =
            serde_json::from_slice(&data).context("invalid local metrics")?;
        history.retain(today)?;
        Ok(history)
    }

    fn remove(&self, name: &str) -> Result<()> {
        match fs::unlinkat(&self.dir, name, AtFlags::empty()) {
            Ok(()) | Err(Errno::NOENT) => Ok(()),
            Err(e) => Err(e.into()),
        }
    }

    pub fn clear(&self) -> Result<()> {
        self.remove(&format!("{}.next", self.name))?;
        self.remove(&self.name)
    }

    pub fn save(&self, history: &History) -> Result<()> {
        let data = serde_json::to_vec(history)?;
        ensure!(data.len() as u64 <= LIMIT, "local metrics exceed 4 MiB");
        // Reuse a single staging name even after process interruption.
        let next = format!("{}.next", self.name);
        self.remove(&next)?;
        let flags =
            OFlags::CREATE | OFlags::EXCL | OFlags::WRONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW;
        let mut file = File::from(fs::openat(
            &self.dir,
            next.as_str(),
            flags,
            Mode::from_raw_mode(0o600),
        )?);
        let result = (|| -> Result<()> {
            file.write_all(&data)?;
            drop(file);
            fs::renameat(&self.dir, next.as_str(), &self.dir, self.name.as_str())?;
            Ok(())
        })();
        if result.is_err() {
            let _ = self.remove(&next);
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use time::macros::date;

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]

        #[test]
        fn daily_totals_roundtrip_and_include_every_timed_review(
            samples in prop::collection::vec((0i64..45,1u64..10000,0u64..4),0..80),
            days in 1u8..=30,
        ) {
            let today=date!(2028-03-01);
            let mut history=History { generation:Some(1),..Default::default() };
            let mut seconds=0;
            let mut corrections=0;
            let mut zeros=0;
            for (age,active_seconds,n) in samples {
                let date=today-time::Duration::days(age);
                history.record(date,None,Outcomes{
                    samples:1, active_seconds,corrections:n,zero_correction_samples:u64::from(n==0),
                    ..Default::default()
                }).unwrap();
                if age<i64::from(days) {
                    seconds+=active_seconds;
                    corrections+=n;
                    zeros+=u64::from(n==0);
                }
            }
            let mut saved:History=serde_json::from_slice(&serde_json::to_vec(&history).unwrap()).unwrap();
            saved.retain(today).unwrap();
            prop_assert!(saved.days.len()<=30);
            let mut bytes=Vec::new();
            saved.print(today,days,true,&mut bytes).unwrap();
            let report:serde_json::Value=serde_json::from_slice(&bytes).unwrap();
            prop_assert_eq!(report["zeroCorrectionSamples"].as_u64(),Some(zeros));
            prop_assert_eq!(report["corrections"].as_u64(),Some(corrections));
            prop_assert!((report["activeMinutes"].as_f64().unwrap()*60.-seconds as f64).abs()<0.00001);
            if corrections==0 {
                prop_assert!(report["minutesPerCorrection"].is_null());
            } else {
                let observed=report["minutesPerCorrection"].as_f64().unwrap();
                prop_assert!((observed*corrections as f64*60.-seconds as f64).abs()<0.00001);
            }
        }

        #[test]
        fn duration_parser_only_accepts_bounded_positive_time(input in ".{0,128}"){
            if let Ok(seconds)=super::super::seconds(&input){
                prop_assert!((1..=86400).contains(&seconds));
                prop_assert!(input.parse::<f64>().unwrap().is_finite());
            }
        }
    }
}
