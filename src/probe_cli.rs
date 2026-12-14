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
        requires = "after",
        conflicts_with = "pointer"
    )]
    pub(crate) before: Option<String>,
    /// Replacement text. Pass an empty string to delete the match.
    #[arg(long, value_name = "TEXT", requires = "before")]
    pub(crate) after: Option<String>,
    /// JSON pointer to one value. An empty pointer selects the root.
    #[arg(long, requires = "value")]
    pub(crate) pointer: Option<String>,
    /// Replacement JSON including quotes for a string
    #[arg(
        long,
        value_name = "JSON",
        requires = "pointer",
        // JSON permits signed exponents that clap's number grammar rejects.
        allow_hyphen_values = true
    )]
    pub(crate) value: Option<String>,
    /// Read one object with before and after or pointer and value from stdin
    #[arg(long, required_unless_present_any = ["before", "pointer"],
        conflicts_with_all = ["before", "after", "pointer", "value"])]
    pub(crate) stdin: bool,
    /// Select a source in a bound repository
    #[arg(long = "in", value_name = "NAME")]
    pub(crate) repository: Option<String>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Literal {
    before: String,
    after: String,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Field {
    pointer: String,
    value: Box<serde_json::value::RawValue>,
}

enum Edit {
    Text(Literal),
    Json(Field),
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
        let message =
            "probe stdin needs one object with before and after strings or pointer and value";
        ensure!(bytes.trim_ascii_start().starts_with(b"{"), message);
        serde_json::from_slice(&bytes)
            .map(Self::Text)
            .or_else(|_| serde_json::from_slice(&bytes).map(Self::Json))
            .map_err(|_| anyhow::anyhow!(message))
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
        let repo = self.repository.as_deref();
        let result = match (
            &self.before,
            &self.after,
            &self.pointer,
            &self.value,
            self.stdin,
        ) {
            (Some(before), Some(after), None, None, false) => {
                project.probe(&self.path, before, after, repo)?
            }
            (None, None, Some(pointer), Some(value), false) => {
                project.probe_pointer(&self.path, pointer, value, repo)?
            }
            (None, None, None, None, true) => match Edit::read(io::stdin().lock())? {
                Edit::Text(edit) => project.probe(&self.path, &edit.before, &edit.after, repo)?,
                Edit::Json(edit) => {
                    project.probe_pointer(&self.path, &edit.pointer, edit.value.get(), repo)?
                }
            },
            _ => anyhow::bail!("choose --stdin, --before and --after, or --pointer and --value"),
        };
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
        let Edit::Text(edit) = Edit::read(json.as_slice()).unwrap() else {
            panic!()
        };
        assert_eq!(edit.before, "--repo");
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
            let Edit::Text(edit) = Edit::read(text.as_bytes()).unwrap() else { panic!() };
            prop_assert_eq!(edit.before, before);
            prop_assert_eq!(edit.after, after);
            let duplicate = format!(r#"{{"before":{a},"after":{b},"b\u0065fore":{b}}}"#);
            prop_assert!(Edit::read(duplicate.as_bytes()).is_err());
        }
    }
}
