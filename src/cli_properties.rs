use super::*;
use proptest::prelude::*;
use std::collections::BTreeSet;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(192))]

    #[test]
    fn all_bindings_survive_the_subcommand_boundary(
        entries in prop::collection::vec((0u8..10, any::<bool>(), any::<bool>()), 0..10),
        inspect in any::<bool>(),
        json_first in any::<bool>(),
    ) {
        let mut start = vec!["cumulus".to_owned()];
        let mut end = Vec::new();
        let mut distinct = BTreeSet::new();
        if json_first { start.push("--json".into()); }
        for (i, &(alias, before, equals)) in entries.iter().enumerate() {
            let args = if before { &mut start } else { &mut end };
            let pair = format!("r{alias}=folder {i}=value");
            distinct.insert(alias);
            if equals {
                args.push(format!("--repo={pair}"));
            } else {
                args.extend(["--repo".into(), pair]);
            }
        }
        start.push(if inspect { "references" } else { "check" }.into());
        start.extend(end);
        if !json_first { start.push("--json".into()); }
        if inspect { start.extend(["--".into(), "--repo=r1=data".into()]); }
        let cli = parse_cli(start).unwrap();
        prop_assert!(cli.json);
        let raw = &cli.repositories.repo;
        prop_assert_eq!(raw.len(), entries.len());
        let parsed = cumulus::repository_bindings(raw.iter().map(String::as_str));
        prop_assert_eq!(parsed.is_ok(), entries.len() == distinct.len());
        if let Ok(paths) = parsed {
            for (i, (alias, _, _)) in entries.iter().enumerate() {
                let name = format!("r{alias}");
                let value = format!("folder {i}=value");
                prop_assert_eq!(paths[name.as_str()], std::path::Path::new(&value));
            }
        }
    }

    #[test]
    fn each_report_field_stays_on_one_line(value in any::<String>()) {
        let escaped = safe(&value);
        prop_assert!(!escaped.chars().any(char::is_control));
        prop_assert!(!escaped.contains(['\u{2028}', '\u{2029}', '\u{202e}', '\u{2069}']), "unescaped layout control");
    }
}

// Exercise the parser alone. A missing document would also exit 2 and
// could mask an invalid combination that reached the scanner.
#[test]
fn reference_options_obey_the_lookup_and_report_contract() {
    let words = [
        "https://example.org/fees",
        "--in=app",
        "--graph",
        "--exact",
        "--registry-only",
        "--summary",
    ];
    for mask in 0..1u8 << words.len() {
        let selected = |bit: usize| mask & (1 << bit) != 0;
        let permitted = match mask & 0b111 {
            0 => mask == 0,        // inventory
            1 => true,             // URL
            2 | 4 => !selected(3), // repository or graph
            _ => false,            // more than one lookup
        } && !(selected(4) && selected(5));
        let mut args: Vec<_> = (0..words.len())
            .filter(|&i| selected(i))
            .map(|i| words[i])
            .collect();
        for _ in 0..2 {
            let input = ["cumulus", "references"]
                .into_iter()
                .chain(args.iter().copied());
            assert_eq!(parse_cli(input).is_ok(), permitted, "{args:?}");
            args.reverse();
        }
    }
}
