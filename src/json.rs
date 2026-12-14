//! The version 1 hash commits to sorted, spaced, ASCII JSON. Output formatting
//! is independent of this byte contract. Never hash a rounded integer.
use anyhow::{Result, ensure};
use serde::{
    Deserialize, Deserializer,
    de::{MapAccess, Visitor},
};
use serde_json::{Map, Value, value::RawValue};
use sha2::{Digest, Sha256};
use std::{fmt, fmt::Write};

struct Object<'a>(Vec<(String, &'a RawValue)>);

impl<'de> Deserialize<'de> for Object<'de> {
    fn deserialize<D: Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        struct Entries;
        impl<'de> Visitor<'de> for Entries {
            type Value = Object<'de>;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a JSON object")
            }
            fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
                let mut entries = Vec::new();
                while let Some(entry) = map.next_entry()? {
                    entries.push(entry);
                }
                Ok(Object(entries))
            }
        }
        de.deserialize_map(Entries)
    }
}

pub(crate) fn parse(text: &str) -> Result<Value> {
    bounded(text, &mut 500_000)
}

pub(crate) fn registry(text: &str) -> Result<Value> {
    // serde_json reserves two object keys when arbitrary precision and raw
    // values are enabled. Do not give either a second interpretation when
    // converting a validated registry into typed fields. Source data can use
    // arbitrary keys because it never crosses that conversion.
    fn check(value: &Value) -> Result<()> {
        match value {
            Value::Object(map) => {
                for (k, v) in map {
                    ensure!(
                        !k.starts_with("$serde_json::private::"),
                        "reserved registry key"
                    );
                    check(v)?;
                }
            }
            Value::Array(values) => {
                for v in values {
                    check(v)?;
                }
            }
            _ => {}
        }
        Ok(())
    }
    let value = parse(text)?;
    check(&value)?;
    Ok(value)
}

pub(crate) fn bounded(text: &str, total: &mut usize) -> Result<Value> {
    // Look at raw tokens before constructing maps. This retains all integer
    // digits, detects duplicate escaped keys and accepts arbitrary user keys.
    fn decode(raw: &RawValue, depth: usize, left: &mut usize) -> Result<Value> {
        ensure!(depth <= 64, "JSON nesting exceeds 64 levels");
        ensure!(*left > 0, "JSON value budget exceeded");
        *left -= 1;
        let token = raw.get();
        Ok(match token.as_bytes().first() {
            Some(b'{') => {
                let mut map = Map::new();
                for (k, v) in serde_json::from_str::<Object>(token)?.0 {
                    ensure!(!map.contains_key(&k), "duplicate JSON key {k:?}");
                    map.insert(k, decode(v, depth + 1, left)?);
                }
                Value::Object(map)
            }
            Some(b'[') => Value::Array(
                serde_json::from_str::<Vec<&RawValue>>(token)?
                    .into_iter()
                    .map(|v| decode(v, depth + 1, left))
                    .collect::<Result<_>>()?,
            ),
            Some(b'-' | b'0'..=b'9') => {
                let number = token.parse::<serde_json::Number>()?;
                if token.contains(['.', 'e', 'E']) {
                    ensure!(
                        number.as_f64().is_some_and(f64::is_finite),
                        "nonfinite number"
                    );
                } else {
                    ensure!(
                        token.trim_start_matches('-').len() <= 4300,
                        "integer exceeds 4,300 digits"
                    );
                }
                Value::Number(number)
            }
            _ => serde_json::from_str(token)?,
        })
    }
    let limit = (*total).min(500_000);
    let mut left = limit;
    let decoded = decode(serde_json::from_str(text)?, 0, &mut left)?;
    *total -= limit - left;
    Ok(decoded)
}

fn float(x: f64) -> String {
    // Ryu rounds ties to even. Move its decimal point to the v1 cutoffs
    // and spell exponents with a sign and at least two digits.
    let mut buf = ryu::Buffer::new();
    let raw = buf.format_finite(x.abs());
    let (mantissa, exponent) = raw.split_once('e').map_or((raw, 0), |(digits, e)| {
        (digits, e.parse::<i32>().expect("Ryu exponent"))
    });
    let mut out = if x.is_sign_negative() {
        String::from("-")
    } else {
        String::new()
    };
    if x == 0.0 {
        out.push_str("0.0");
        return out;
    }
    let point = mantissa.find('.').unwrap_or(mantissa.len()) as i32;
    let digits = mantissa.replace('.', "");
    let offset = digits.len() - digits.trim_start_matches('0').len();
    let digits = digits.trim_matches('0');
    let exp = point - 1 - offset as i32 + exponent;
    if !(-4..16).contains(&exp) {
        out.push_str(&digits[..1]);
        if digits.len() > 1 {
            out.push('.');
            out.push_str(&digits[1..]);
        }
        write!(out, "e{exp:+03}").unwrap();
    } else if exp < 0 {
        out.push_str("0.");
        out.push_str(&"0".repeat((-1 - exp) as usize));
        out.push_str(digits);
    } else {
        let position = (exp + 1) as usize;
        if position >= digits.len() {
            out.push_str(digits);
            out.push_str(&"0".repeat(position - digits.len()));
            out.push_str(".0");
        } else {
            out.push_str(&digits[..position]);
            out.push('.');
            out.push_str(&digits[position..]);
        }
    }
    out
}

#[derive(Default)]
pub(crate) struct Canonical(Sha256);

impl Canonical {
    pub(crate) fn raw(&mut self, text: &str) {
        self.0.update(text);
    }

    pub(crate) fn string(&mut self, text: &str) {
        self.raw("\"");
        let mut start = 0;
        for (i, c) in text.char_indices() {
            if matches!(c, ' '..='~') && !matches!(c, '"' | '\\') {
                continue;
            }
            self.raw(&text[start..i]);
            match c {
                '"' => self.raw("\\\""),
                '\\' => self.raw("\\\\"),
                '\n' => self.raw("\\n"),
                '\r' => self.raw("\\r"),
                '\t' => self.raw("\\t"),
                '\u{8}' => self.raw("\\b"),
                '\u{c}' => self.raw("\\f"),
                _ => {
                    for unit in c.encode_utf16(&mut [0; 2]) {
                        self.raw(&format!("\\u{unit:04x}"));
                    }
                }
            }
            start = i + c.len_utf8();
        }
        self.raw(&text[start..]);
        self.raw("\"");
    }

    pub(crate) fn value(&mut self, value: &Value) {
        match value {
            Value::Null => self.raw("null"),
            Value::Bool(x) => self.raw(if *x { "true" } else { "false" }),
            Value::String(s) => self.string(s),
            Value::Number(n) => {
                let repr = n.as_str();
                if repr.contains(['.', 'e', 'E']) {
                    self.raw(&float(n.as_f64().expect("finite JSON number")));
                } else {
                    self.raw(if repr == "-0" { "0" } else { repr });
                }
            }
            Value::Array(values) => {
                self.array(values, None);
            }
            Value::Object(map) => {
                self.raw("{");
                let mut entries: Vec<_> = map.iter().collect();
                entries.sort_unstable_by_key(|(k, _)| *k);
                for (i, (k, item)) in entries.into_iter().enumerate() {
                    if i > 0 {
                        self.raw(", ");
                    }
                    self.string(k);
                    self.raw(": ");
                    self.value(item);
                }
                self.raw("}");
            }
        }
    }

    /// Stream the selected items in their original order without cloning a
    /// second array. A missing item is distinct from every JSON value.
    pub(crate) fn array(&mut self, values: &[Value], each: Option<&str>) -> bool {
        let mut complete = true;
        self.raw("[");
        for (index, item) in values.iter().enumerate() {
            if index > 0 {
                self.raw(", ");
            }
            match each.map_or(Some(item), |p| item.pointer(p)) {
                Some(selected) => self.value(selected),
                None => {
                    self.raw("\0cumulus/v1/missing-item");
                    complete = false;
                }
            }
        }
        self.raw("]");
        complete
    }

    pub(crate) fn finish(self) -> String {
        format!("{:x}", self.0.finalize())
    }
}

pub(crate) fn digest(v: &Value) -> String {
    let mut hash = Canonical::default();
    hash.value(v);
    hash.finish()
}

/// Locate one raw token after the caller has validated the JSON and
/// resolved the pointer. Preserve the spelling of every surrounding byte.
pub(crate) fn token_span(
    text: &str,
    pointer: &str,
    work: &mut crate::storage::Budget,
) -> Result<std::ops::Range<usize>> {
    use anyhow::Context;
    let mut value = serde_json::from_str::<&RawValue>(text)?;
    // Skip the leading empty part. "" has no tokens and "/" has one empty key.
    for token in pointer.split('/').skip(1) {
        let raw = value.get();
        work.charge(raw.len(), "target pointer traversal")?;
        let key = token.replace("~1", "/").replace("~0", "~");
        value = if raw.starts_with('{') {
            serde_json::from_str::<Object>(raw)?
                .0
                .into_iter()
                .find(|(k, _)| *k == key)
                .context("missing object field")?
                .1
        } else {
            *serde_json::from_str::<Vec<&RawValue>>(raw)?
                .get(key.parse::<usize>()?)
                .context("missing array index")?
        };
    }
    span(text, value.get())
}

fn span(text: &str, token: &str) -> Result<std::ops::Range<usize>> {
    use anyhow::Context;
    let span = crate::policy::token_offsets(
        text.as_ptr().addr(),
        text.len(),
        token.as_ptr().addr(),
        token.len(),
    )
    .context("invalid JSON token offset")?;
    ensure!(
        text.get(span.clone()) == Some(token),
        "invalid JSON token span"
    );
    Ok(span)
}

/// Visit string values in source order with their RFC 6901 address and
/// exact byte range. Reuse the bounded decoder for all validity checks. A
/// single path buffer avoids copying a long common prefix for each sibling.
pub(crate) fn visit_strings(
    text: &str,
    mut visit: impl FnMut(&str, std::ops::Range<usize>) -> Result<()>,
) -> Result<()> {
    fn walk(
        text: &str,
        raw: &RawValue,
        pointer: &mut String,
        visit: &mut impl FnMut(&str, std::ops::Range<usize>) -> Result<()>,
    ) -> Result<()> {
        let token = raw.get();
        let parent = pointer.len();
        match token.as_bytes().first() {
            Some(b'{') => {
                for (key, value) in serde_json::from_str::<Object>(token)?.0 {
                    pointer.push('/');
                    pointer.push_str(&key.replace('~', "~0").replace('/', "~1"));
                    walk(text, value, pointer, visit)?;
                    pointer.truncate(parent);
                }
            }
            Some(b'[') => {
                for (i, value) in serde_json::from_str::<Vec<&RawValue>>(token)?
                    .into_iter()
                    .enumerate()
                {
                    write!(pointer, "/{i}")?;
                    walk(text, value, pointer, visit)?;
                    pointer.truncate(parent);
                }
            }
            Some(b'"') => visit(pointer, span(text, token)?)?,
            _ => {}
        }
        Ok(())
    }
    // The successful pass bounds the recursion depth and number of values
    // before any calls to visit, including for a withdrawn field selector.
    drop(parse(text).map_err(|_| anyhow::anyhow!("invalid JSON document"))?);
    walk(
        text,
        serde_json::from_str(text)?,
        &mut String::new(),
        &mut visit,
    )
}
