//! Match only staged names and object IDs. Never open a newly excluded
//! path or ask Git to guess at a similarity score for edited content.
use super::{MAX_TRACKED_BYTES, git, oid, output_bytes};
use crate::{CoverageExclusion, policy::move_pair::Pair, storage::Budget};
use anyhow::{Context, Result, ensure};
use std::{collections::BTreeMap, path::Path};

pub(crate) fn exclusions(
    root: &Path,
    base: &str,
    unregistered: &[String],
    registered: impl Fn(&str) -> bool,
) -> Result<Vec<CoverageExclusion>> {
    if unregistered.is_empty() {
        return Ok(Vec::new());
    }
    // The base reader already proved every former document was a file in
    // this commit. A path without a staged deletion is still in the index.
    let changes = output_bytes(
        git(root).args([
            "diff-index",
            "--cached",
            // A draft added with git add -N has no staged content. Git
            // otherwise presents it as a new file with the empty blob ID.
            "--ita-invisible-in-index",
            "--no-renames",
            "--no-relative",
            "--no-color",
            "--raw",
            "-z",
            "--no-ext-diff",
            "--no-textconv",
            "--no-abbrev",
            "--ignore-submodules=none",
            base,
            "--",
        ]),
        MAX_TRACKED_BYTES,
    )
    .context("compare document names with the Git index")?;
    classify(&changes, unregistered, registered)
}

fn classify(
    changes: &[u8],
    unregistered: &[String],
    registered: impl Fn(&str) -> bool,
) -> Result<Vec<CoverageExclusion>> {
    let mut pairs = BTreeMap::<&str, Pair<&[u8]>>::new();
    let mut outside = BTreeMap::<&str, &str>::new();
    for path in unregistered {
        outside.insert(path, path);
    }
    ensure!(
        changes.is_empty() || changes.ends_with(b"\0"),
        "incomplete Git index comparison"
    );
    // Git paths are bytes. Only a destination we need to report has to be
    // UTF-8. Other names can still rule out an ambiguous match.
    let mut entries = changes
        .split_inclusive(|&b| b == 0)
        .map(|part| &part[..part.len() - 1]);
    while let Some(header) = entries.next() {
        let path = entries
            .next()
            .filter(|s| !s.is_empty())
            .context("missing staged path")?;
        let mut fields = std::str::from_utf8(header)
            .context("invalid staged header")?
            .strip_prefix(':')
            .context("invalid staged change")?
            .split(' ');
        let [
            Some(old),
            Some(new),
            Some(before),
            Some(after),
            Some(kind),
            None,
        ] = std::array::from_fn(|_| fields.next())
        else {
            anyhow::bail!("invalid staged change");
        };
        let valid_mode =
            |mode: &str| matches!(mode, "000000" | "100644" | "100755" | "120000" | "160000");
        ensure!(
            valid_mode(old)
                && valid_mode(new)
                && oid(before)
                && oid(after)
                && before.len() == after.len(),
            "invalid staged metadata"
        );
        let (removed, id, mode) = match (kind, old, new) {
            ("D", _, "000000") if old != "000000" => {
                if let Ok(name) = std::str::from_utf8(path) {
                    outside.remove(name);
                }
                (true, before, old)
            }
            ("A", "000000", _) if new != "000000" => (false, after, new),
            ("M" | "T", _, _) if old != "000000" && new != "000000" => continue,
            _ => anyhow::bail!("unexpected staged change or unresolved merge"),
        };
        // Count every eligible path, even outside the registry. Two
        // additions or two deletions make a single pairing ambiguous.
        if matches!(mode, "100644" | "100755") {
            pairs.entry(id).or_default().observe(removed, path);
        }
    }
    for pair in pairs.into_values() {
        if let Pair::Matched(from, to) = pair
            && let Ok(from) = std::str::from_utf8(from)
            && unregistered
                .binary_search_by(|p| p.as_str().cmp(from))
                .is_ok()
        {
            let to = std::str::from_utf8(to).context("exact move destination is not UTF-8")?;
            if !registered(to) {
                outside.insert(from, to);
            }
        }
    }
    let mut budget = Budget::new(32 << 20);
    outside
        .into_iter()
        .map(|(from, to)| {
            budget.charge(128 + from.len() + to.len(), "coverage exclusions")?;
            Ok(CoverageExclusion {
                previous: from.to_owned(),
                current: to.to_owned(),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use std::collections::BTreeSet;

    fn raw(path: &str, blob: u8, removal: bool, width: usize) -> String {
        let id = format!("{blob:0width$x}");
        let nil = "0".repeat(width);
        if removal {
            format!(":100644 000000 {id} {nil} D\0{path}\0")
        } else {
            format!(":000000 100755 {nil} {id} A\0{path}\0")
        }
    }

    fn paths(diff: &str, missing: &[String], current: &BTreeSet<String>) -> Vec<(String, String)> {
        classify(diff.as_bytes(), missing, |p| current.contains(p))
            .unwrap()
            .into_iter()
            .map(|item| (item.previous, item.current))
            .collect()
    }

    proptest! {
        // Independent quadratic model. Count every regular file on both
        // sides, including paths that never appear in either registry.
        #[test]
        fn staged_identity_depends_on_counts_and_both_registries(
            input in prop::collection::vec((1u8..9,any::<bool>(),any::<bool>()),0..40),
            sha256 in any::<bool>(),
        ) {
            let width = if sha256 {64} else {40};
            let mut records = Vec::new();
            let mut missing=vec!["retained".to_owned()];
            let mut current=BTreeSet::new();
            let mut expected=vec![("retained".to_owned(),"retained".to_owned())];
            let name = |i| format!("file {i}\t雪\n");
            for (i, &(id, removed, registered)) in input.iter().enumerate() {
                let path=name(i);
                records.push(raw(&path,id,removed,width));
                if registered && !removed {current.insert(path.clone());}
                if !(registered && removed) {continue;}
                missing.push(path.clone());
                let occurrences:Vec<_>=input.iter().enumerate().filter(|(_,item)|item.0==id).collect();
                if occurrences.len()==2
                    && let Some(&(j,_))=occurrences.iter().find(|(_,item)| !item.1 && !item.2) {
                    expected.push((path,name(j)));
                }
            }
            missing.sort();
            expected.sort();
            prop_assert_eq!(paths(&records.concat(),&missing,&current),expected.clone());
            records.reverse();
            prop_assert_eq!(paths(&records.concat(),&missing,&current),expected);
        }

        #[test]
        fn malformed_or_truncated_diff_is_an_error(suffix in ".{0,90}", width in prop_oneof![Just(40usize),Just(64)]) {
            let valid=raw("header",1,true,width);
            let diff=format!("{valid}{suffix}?");
            prop_assert!(classify(diff.as_bytes(),&[],|_|false).is_err());
            let _=classify(format!("{valid}{suffix}\0file\0").as_bytes(), &[], |_|false);
        }
    }

    #[test]
    fn malformed_metadata_and_conflict_stages_withhold_the_report() {
        let deletion = raw("p", 1, true, 40);
        for input in [
            "no header\0p\0".to_owned(),
            deletion.replace(" D\0", " U\0"),
            deletion.replace(" D\0", " A\0"),
            deletion.replace("100644", "400644"),
            deletion.replace("00000000", "0000000g"),
            deletion.replace(" D\0", " D extra\0"),
            deletion.replace("p\0", ""),
            deletion.replace("p\0", "\0"),
            deletion.replace("p\0", "p"),
            deletion.replace(" D\0", " M\0"),
        ] {
            assert!(
                classify(input.as_bytes(), &["p".to_owned()], |_| false).is_err(),
                "{input:?}"
            );
        }
    }

    #[test]
    fn nonregular_additions_never_identify_a_document_move() {
        let deletion = raw("old", 1, true, 40);
        for mode in ["120000", "160000"] {
            let diff = deletion.clone() + &raw("new", 1, false, 40).replace("100755", mode);
            assert!(paths(&diff, &["old".into()], &BTreeSet::new()).is_empty());
        }
    }
}
