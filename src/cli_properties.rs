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
