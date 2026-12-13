use anyhow::{Result, ensure};
use cumulus::Project;
use std::io::{self, Read, Write};

#[derive(clap::Args)]
pub(crate) struct ProbeArgs {
    /// A registered source or document, relative to the selected repository
    pub(crate) path: String,
    /// Text that occurs exactly once
    #[arg(
        long,
        value_name = "TEXT",
        required_unless_present = "stdin",
        conflicts_with = "stdin"
    )]
    pub(crate) before: Option<String>,
    /// Replacement text. Pass an empty string to delete the match.
    #[arg(
        long,
        value_name = "TEXT",
        required_unless_present = "stdin",
        conflicts_with = "stdin"
    )]
    pub(crate) after: Option<String>,
    /// Read one JSON object with before and after strings from standard input
    #[arg(long)]
    pub(crate) stdin: bool,
    /// Select a source in a bound repository
    #[arg(long = "in", value_name = "NAME")]
    pub(crate) repository: Option<String>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Edit {
    before: String,
    after: String,
}

impl Edit {
    const LIMIT: u64 = 8 << 20;

    fn read(input: impl Read) -> Result<Self> {
        let mut bytes = Vec::new();
        input.take(Self::LIMIT + 1).read_to_end(&mut bytes)?;
        ensure!(
            bytes.len() as u64 <= Self::LIMIT,
            "probe stdin exceeds 8 MiB"
        );
        // Struct deserializers also accept positional arrays. The named
        // form prevents swapping a deletion and its anchor by accident.
        let message = "probe stdin needs one JSON object with before and after strings";
        ensure!(bytes.trim_ascii_start().starts_with(b"{"), message);
        serde_json::from_slice(&bytes).map_err(|_| anyhow::anyhow!(message))
    }
}

impl ProbeArgs {
    pub(crate) fn run(
        &self,
        project: &Project,
        machine: bool,
        out: &mut impl Write,
        status: &mut u8,
    ) -> Result<()> {
        let edit;
        let (before, after) = match (&self.before, &self.after, self.stdin) {
            (Some(before), Some(after), false) => (before, after),
            (None, None, true) => {
                edit = Edit::read(io::stdin().lock())?;
                (&edit.before, &edit.after)
            }
            _ => anyhow::bail!("choose --stdin or both --before and --after"),
        };
        let result = project.probe(&self.path, before, after, self.repository.as_deref())?;
        if machine {
            super::json(out, &result)?;
        } else {
            print_probe(out, &result)?;
        }
        *status = u8::from(result.affected.is_empty());
        Ok(())
    }
}

fn print_probe(out: &mut impl Write, result: &cumulus::Probe) -> Result<()> {
    if result.affected.is_empty() {
        writeln!(out, "No claim would reopen for this edit.")?;
    }
    for id in result.source.iter().flatten() {
        let label = if result.broken.binary_search(id).is_ok() {
            "broken"
        } else {
            "source"
        };
        writeln!(out, "{label}  {id}")?;
    }
    for id in result.document.iter().flatten() {
        writeln!(out, "document  {id}")?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn read_exactly_the_stdin_budget_and_stop_after_one_excess_byte() {
        let mut json = br#"{"before":"--repo","after":""}"#.to_vec();
        json.resize(Edit::LIMIT as usize, b' ');
        assert_eq!(Edit::read(json.as_slice()).unwrap().before, "--repo");
        json.extend_from_slice(b"   ");
        let mut stream = json.as_slice();
        assert!(Edit::read(&mut stream).is_err());
        assert_eq!(stream, b"  ");
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(192))]

        #[test]
        fn named_edits_round_trip_and_reject_duplicate_keys(
            before in any::<String>(),
            after in any::<String>(),
        ) {
            let a = serde_json::to_string(&before).unwrap();
            let b = serde_json::to_string(&after).unwrap();
            let text = format!(r#"{{"after":{b},"before":{a}}}"#);
            let edit = Edit::read(text.as_bytes()).unwrap();
            prop_assert_eq!(edit.before, before);
            prop_assert_eq!(edit.after, after);
            let duplicate = format!(r#"{{"before":{a},"after":{b},"b\u0065fore":{b}}}"#);
            prop_assert!(Edit::read(duplicate.as_bytes()).is_err());
        }
    }
}
