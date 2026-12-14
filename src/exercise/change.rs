//! Resolve a test or probe into the byte span used by both evaluators.
use super::{Edit, EditProblem, Limits};
use crate::{
    json,
    policy::{edit_span, pointers_overlap, valid_pointer},
    registry::Selector,
    storage::{self, MAX_FILE},
};
use anyhow::{Context, Result, ensure};
use serde_json::Value;

#[derive(Clone, Eq, PartialEq)]
enum Anchor {
    Literal(String),
    Field { pointer: String, digest: String },
}

#[derive(Clone, Eq, PartialEq)]
pub(super) struct Change {
    anchor: Anchor,
    after: String,
}

impl Change {
    pub(super) fn literal(before: String, after: String) -> Result<Self> {
        let before = storage::normalize(before);
        let after = storage::normalize(after);
        ensure!(!before.is_empty(), "before must be nonempty");
        ensure!(before != after, "replacement has no effect");
        Ok(Self {
            anchor: Anchor::Literal(before),
            after,
        })
    }

    pub(super) fn field(pointer: String, value: Value) -> Result<Self> {
        ensure!(valid_pointer(pointer.as_bytes()), "invalid JSON pointer");
        let after = serde_json::to_string(&value)?;
        ensure!(after.len() as u64 <= MAX_FILE, "replacement exceeds 8 MiB");
        Ok(Self {
            anchor: Anchor::Field {
                pointer,
                digest: json::digest(&value),
            },
            after,
        })
    }

    pub(super) fn replacement_len(&self) -> usize {
        self.after.len()
    }

    pub(super) fn edit<'a>(
        &'a self,
        text: &'a str,
        original: Option<&Value>,
        limits: &mut Limits,
    ) -> Result<Edit<'a>> {
        let (start, last, len) = match &self.anchor {
            Anchor::Literal(before) => {
                let first = text.find(before).context(EditProblem("before is absent"))?;
                (first, text.rfind(before), before.len())
            }
            Anchor::Field { pointer, digest } => {
                // Resolve against the decoded baseline first. This also rejects
                // duplicate keys and noncanonical indices such as /00.
                let root = original.context(EditProblem("missing JSON baseline"))?;
                let prior = root
                    .pointer(pointer)
                    .context(EditProblem("JSON pointer did not resolve"))?;
                ensure!(
                    json::digest(prior) != *digest,
                    EditProblem("replacement has no effect")
                );
                let span = json::token_span(text, pointer, &mut limits.work)?;
                (span.start, Some(span.start), span.len())
            }
        };
        let span = edit_span(
            text.len(),
            Some(start),
            last,
            len,
            self.after.len(),
            MAX_FILE as usize,
        )
        .context(EditProblem(if Some(start) == last {
            "edited file over 8 MiB"
        } else {
            "before matches more than once"
        }))?;
        Ok(Edit {
            prefix: &text[..span.start],
            before: &text[span.clone()],
            after: &self.after,
            suffix: &text[span.end..],
        })
    }

    // Both the baseline and replacement must pass validation first. A
    // literal splice can change the JSON structure, and a text selector
    // observes bytes, so neither can use the pointer shortcut.
    pub(super) fn can_affect(
        &self,
        selector: &Selector,
        file_bytes: usize,
        work: &mut storage::Budget,
    ) -> Result<bool> {
        let (Anchor::Field { pointer, .. }, Selector::Pointer { path, .. }) =
            (&self.anchor, selector)
        else {
            return Ok(true);
        };
        // File::select already charges a full pass. Bill a comparison
        // instead only when it saves that pass. A heavily escaped key
        // can make its pointer longer than the encoded file.
        let cost = pointer.len().min(path.len());
        if cost >= file_bytes || pointers_overlap(pointer.as_bytes(), path.as_bytes()) {
            return Ok(true);
        }
        work.charge(cost, "pointer comparison")?;
        Ok(false)
    }

    pub(super) fn is_field(&self) -> bool {
        matches!(self.anchor, Anchor::Field { .. })
    }

    // A probe can exercise two roles of the same edit. Count the decoded
    // input and result once each, even at the per-file value limit.
    pub(super) fn checked_result<'a>(
        &self,
        edit: &Edit<'_>,
        cache: &'a mut Option<(Change, Value)>,
        limits: &mut Limits,
    ) -> Result<Option<&'a Value>> {
        if !self.is_field() {
            return Ok(None);
        }
        if cache.as_ref().is_none_or(|(prior, _)| prior != self) {
            // The splice can exceed either the depth or the value limit
            // even when the two inputs fit separately.
            let value = json::bounded(&edit.apply(), &mut limits.values)
                .context(EditProblem("invalid or oversized JSON result"))?;
            *cache = Some((self.clone(), value));
        }
        Ok(cache.as_ref().map(|(_, v)| v))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::Budget;
    use proptest::prelude::*;
    use serde_json::json;

    #[test]
    fn related_pointers_pay_only_for_the_selection() {
        let mut budget = Budget::new(64);
        let field = Change::field("/items/10".into(), json!(null)).unwrap();
        for path in ["", "/items", "/items/10", "/items/10/price"] {
            let watch = Selector::Pointer {
                path: path.into(),
                each: None,
                expected: None,
            };
            assert!(field.can_affect(&watch, 64, &mut budget).unwrap());
            // File::select charges the full pass for every true result.
            assert_eq!(budget.remaining(), 64);
        }
    }

    #[test]
    fn an_escaped_key_never_costs_more_than_a_file_pass() {
        let text = r#"{"~~~~~~~~~~~~~~~~~~~~":{"a":1,"b":2}}"#;
        let prefix = format!("/{}", "~0".repeat(20));
        let field = Change::field(format!("{prefix}/a"), json!(2)).unwrap();
        let sibling = Selector::Pointer {
            path: format!("{prefix}/b"),
            each: None,
            expected: None,
        };
        let mut work = Budget::new(text.len() + 1);
        assert!(field.can_affect(&sibling, text.len(), &mut work).unwrap());
        assert_eq!(work.remaining(), text.len() + 1);
    }

    #[test]
    fn comparing_long_sibling_paths_is_bounded_even_when_they_are_skipped() {
        let prefix = "/same".repeat(500);
        let field = Change::field(format!("{prefix}/left"), json!(null)).unwrap();
        let selector = Selector::Pointer {
            path: format!("{prefix}/right"),
            each: None,
            expected: None,
        };
        let mut short = Budget::new(prefix.len());
        assert!(field.can_affect(&selector, 4096, &mut short).is_err());
        let mut enough = Budget::new(prefix.len() + "/left".len());
        assert!(!field.can_affect(&selector, 4096, &mut enough).unwrap());
        assert_eq!(enough.remaining(), 0);
        let literal = Change::literal("left".into(), "right".into()).unwrap();
        assert!(literal.can_affect(&selector, 4096, &mut enough).unwrap());
        assert!(
            field
                .can_affect(&Selector::File, 4096, &mut enough)
                .unwrap()
        );
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(224))]

        #[test]
        fn a_token_edit_matches_pointer_mut_and_preserves_all_other_bytes(
            name in prop_oneof![Just(String::new()), Just("a~/~1/β".to_owned()), ".{0,30}"],
            caption in ".{0,60}",
            gap in "[ \\t\\n]{0,15}",
            old in 0u8..5,
            num in any::<i64>(),
            new in 0u8..5,
        ) {
            // A deliberately unsorted object, nested arrays, escaped keys
            // and repeated data on either side of the selected token.
            let key = serde_json::to_string(&name).unwrap();
            let tokens = ["null","-37.50e+2",r#""\u0041\/B""#,"[ true , 1 ]",r#"{ "a": 9 }"#];
            let current = tokens[old as usize];
            let prefix = format!(r#" {{ "z": {current}, "items"{gap}:[{{{key} :[ {current} ,{gap}"#);
            let suffix = format!(r#"{gap}, {current} ]}}], "a": 0 }} "#);
            let text = format!("{prefix}{current}{suffix}");
            let pointer = format!("/items/0/{}/1",name.replace('~',"~0").replace('/',"~1"));
            let next = match new {
                0 => Value::Null,
                1 => json!(num),
                2 => json!(caption),
                3 => json!([caption, num]),
                _ => json!({"y":num,"x":caption}),
            };
            let mut expected = json::parse(&text).unwrap();
            let change = Change::field(pointer.clone(),next.clone()).unwrap();
            let mut limits=Limits{work:Budget::new(1 << 20),values:1_000,bytes:Budget::new(1 << 20)};
            let result=change.edit(&text, Some(&expected), &mut limits);
            let prior = expected.pointer_mut(&pointer).unwrap();
            if prior == &next {
                prop_assert!(result.is_err());
            } else {
                *prior = next.clone();
                let edit = result.unwrap();
                prop_assert_eq!(edit.prefix,prefix);
                prop_assert_eq!(edit.suffix,suffix);
                prop_assert_eq!(edit.before,current);
                let mut cache = None;
                let out=change.checked_result(&edit,&mut cache,&mut limits).unwrap().unwrap();
                prop_assert_eq!(out, &expected);
                let remaining=limits.values;
                let second=change.checked_result(&edit,&mut cache,&mut limits).unwrap().unwrap();
                prop_assert_eq!(second,&expected);
                prop_assert_eq!(limits.values,remaining);
            }
        }
    }
}
