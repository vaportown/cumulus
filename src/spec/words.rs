//! Identifier and prose word splitting, plural matching, quote blanking, and rename suggestions.

/// True when `ch` is an uncased or lowercase letter (letters that are not uppercase).
fn is_lower_or_uncased_alpha(ch: char) -> bool {
    ch.is_alphabetic() && !ch.is_uppercase()
}

/// Yield `(byte_start, byte_end)` of each word inside a single letters-and-digits token.
pub fn split_token(token: &str) -> Vec<(usize, usize)> {
    if token.is_ascii() {
        return split_ascii_token(token.as_bytes());
    }
    let chars: Vec<(usize, char)> = token.char_indices().collect();
    let n = chars.len();
    let mut out = Vec::new();
    let mut i = 0;
    while i < n {
        let c = chars[i].1;
        let mut j = i + 1;
        if !c.is_alphabetic() {
            while j < n && !chars[j].1.is_alphabetic() {
                j += 1;
            }
        } else if c.is_uppercase() {
            while j < n && chars[j].1.is_uppercase() {
                j += 1;
            }
            if j < n && is_lower_or_uncased_alpha(chars[j].1) {
                if j - i == 1 {
                    while j < n && is_lower_or_uncased_alpha(chars[j].1) {
                        j += 1;
                    }
                } else {
                    let mut k = j;
                    while k < n && is_lower_or_uncased_alpha(chars[k].1) {
                        k += 1;
                    }
                    let tail_start = chars[j].0;
                    let tail_end = if k < n { chars[k].0 } else { token.len() };
                    let tail = &token[tail_start..tail_end];
                    if tail == "s" || tail == "es" {
                        j = k;
                    } else {
                        j -= 1;
                    }
                }
            }
        } else {
            while j < n && is_lower_or_uncased_alpha(chars[j].1) {
                j += 1;
            }
        }
        let byte_start = chars[i].0;
        let byte_end = if j < n { chars[j].0 } else { token.len() };
        out.push((byte_start, byte_end));
        i = j;
    }
    out
}

fn split_ascii_token(bytes: &[u8]) -> Vec<(usize, usize)> {
    let n = bytes.len();
    let mut out = Vec::new();
    let mut i = 0;
    while i < n {
        let c = bytes[i];
        let mut j = i + 1;
        if c.is_ascii_digit() {
            while j < n && bytes[j].is_ascii_digit() {
                j += 1;
            }
        } else if c.is_ascii_uppercase() {
            while j < n && bytes[j].is_ascii_uppercase() {
                j += 1;
            }
            if j < n && bytes[j].is_ascii_lowercase() {
                if j - i == 1 {
                    while j < n && bytes[j].is_ascii_lowercase() {
                        j += 1;
                    }
                } else {
                    let mut k = j;
                    while k < n && bytes[k].is_ascii_lowercase() {
                        k += 1;
                    }
                    let tail = &bytes[j..k];
                    if tail == b"s" || tail == b"es" {
                        j = k;
                    } else {
                        j -= 1;
                    }
                }
            }
        } else {
            while j < n && bytes[j].is_ascii_lowercase() {
                j += 1;
            }
        }
        out.push((i, j));
        i = j;
    }
    out
}

/// Yield `(lowercased_word, byte_start, byte_end)` for every word in `text[start..end]`.
pub fn words_in_range(text: &str, start: usize, end: usize) -> Vec<(String, usize, usize)> {
    let slice = &text[start..end];
    let mut out = Vec::new();
    let mut token_start: Option<usize> = None;
    for (idx, ch) in slice.char_indices() {
        if ch.is_alphanumeric() {
            if token_start.is_none() {
                token_start = Some(idx);
            }
        } else if let Some(ts) = token_start.take() {
            let token = &slice[ts..idx];
            let base = start + ts;
            for (a, b) in split_token(token) {
                out.push((token[a..b].to_lowercase(), base + a, base + b));
            }
        }
    }
    if let Some(ts) = token_start {
        let token = &slice[ts..];
        let base = start + ts;
        for (a, b) in split_token(token) {
            out.push((token[a..b].to_lowercase(), base + a, base + b));
        }
    }
    out
}

/// Yield `(lowercased_word, byte_start, byte_end)` for every word in `text`.
pub fn words(text: &str) -> Vec<(String, usize, usize)> {
    words_in_range(text, 0, text.len())
}

/// Lowercased words extracted from `text`.
pub fn word_list(text: &str) -> Vec<String> {
    words(text).into_iter().map(|(w, _, _)| w).collect()
}

/// True when a lowercased word equals `name` or its `-s` / `-es` plural.
pub fn matches(word: &str, name: &str) -> bool {
    if word == name {
        return true;
    }
    if let Some(rest) = word.strip_prefix(name) {
        return rest == "s" || rest == "es";
    }
    false
}

/// Byte bounds `(start, end)` of the alphanumeric token around `pos`.
pub fn token_bounds(text: &str, pos: usize) -> (usize, usize) {
    let mut a = pos;
    for (idx, ch) in text[..pos].char_indices().rev() {
        if ch.is_alphanumeric() {
            a = idx;
        } else {
            break;
        }
    }
    let mut b = pos;
    for (offset, ch) in text[pos..].char_indices() {
        if ch.is_alphanumeric() {
            b = pos + offset + ch.len_utf8();
        } else {
            break;
        }
    }
    (a, b)
}

/// Identifier (letters, digits, and underscores) containing `text[start..end]`.
pub fn identifier_at(text: &str, start: usize, end: usize) -> &str {
    let mut a = start;
    for (idx, ch) in text[..start].char_indices().rev() {
        if ch.is_alphanumeric() || ch == '_' {
            a = idx;
        } else {
            break;
        }
    }
    let mut b = end;
    for (offset, ch) in text[end..].char_indices() {
        if ch.is_alphanumeric() || ch == '_' {
            b = end + offset + ch.len_utf8();
        } else {
            break;
        }
    }
    &text[a..b]
}

/// Replace `"..."` and `\u{201c}...\u{201d}` spans with ASCII spaces while keeping
/// newlines and exact UTF-8 byte offsets for all unquoted characters.
pub fn blank_quotes(text: &str) -> String {
    let mut bytes = text.as_bytes().to_vec();
    blank_delimited(&mut bytes, "\"", "\"");
    blank_delimited(&mut bytes, "\u{201c}", "\u{201d}");
    String::from_utf8(bytes).expect("blanking complete UTF-8 spans preserves UTF-8")
}

fn blank_delimited(bytes: &mut [u8], open: &str, close: &str) {
    let ob = open.as_bytes();
    let cb = close.as_bytes();
    let mut i = 0;
    while i + ob.len() <= bytes.len() {
        if &bytes[i..i + ob.len()] == ob {
            let search_from = i + ob.len();
            if let Some(rel_end) = find_subslice(&bytes[search_from..], cb) {
                let end = search_from + rel_end + cb.len();
                for b in &mut bytes[i..end] {
                    if *b != b'\n' {
                        *b = b' ';
                    }
                }
                i = end;
                continue;
            }
            break;
        }
        i += 1;
    }
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// English regular plural used when suggesting identifier renames.
pub fn plural(word: &str) -> String {
    if word.ends_with('s')
        || word.ends_with("sh")
        || word.ends_with("ch")
        || word.ends_with('x')
        || word.ends_with('z')
    {
        format!("{word}es")
    } else {
        format!("{word}s")
    }
}

/// Rename every word matching `old` in `identifier` to `new`, preserving case and plural.
///
/// Returns an empty string when `new` is not a single lowercase alphanumeric word.
pub fn suggest(identifier: &str, old: &str, new: &str) -> String {
    if new.is_empty()
        || !new
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    {
        return String::new();
    }
    let old_chars = old.chars().count();
    let mut out = String::new();
    let mut last = 0;
    for (word, a, b) in words(identifier) {
        if !matches(&word, old) {
            continue;
        }
        let original = &identifier[a..b];
        let mut replacement = if word == old {
            new.to_owned()
        } else {
            plural(new)
        };
        let stem: String = original.chars().take(old_chars).collect();
        let orig_all_upper =
            original.chars().any(char::is_alphabetic) && original.chars().all(char::is_uppercase);
        let stem_all_upper = stem.chars().count() > 1 && stem.chars().all(char::is_uppercase);
        if orig_all_upper || stem_all_upper {
            replacement = replacement.to_uppercase();
        } else if original.chars().next().is_some_and(char::is_uppercase) {
            let mut chs = replacement.chars();
            if let Some(first) = chs.next() {
                let mut cap = first.to_uppercase().to_string();
                cap.push_str(chs.as_str());
                replacement = cap;
            }
        }
        out.push_str(&identifier[last..a]);
        out.push_str(&replacement);
        last = b;
    }
    out.push_str(&identifier[last..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn split_table_matches_reference() {
        let table: &[(&str, &[&str])] = &[
            ("AccountRecord", &["account", "record"]),
            ("account_id", &["account", "id"]),
            ("ACCOUNT_ID", &["account", "id"]),
            ("accounts", &["accounts"]),
            ("account-id", &["account", "id"]),
            ("/v1/accounts", &["v", "1", "accounts"]),
            ("VAPOR_ACCOUNT_ID", &["vapor", "account", "id"]),
            ("vapor.account.id", &["vapor", "account", "id"]),
            ("HTTPServer", &["http", "server"]),
            ("parseHTTPResponse", &["parse", "http", "response"]),
            ("IDs", &["ids"]),
            ("ACCOUNTs", &["accounts"]),
            ("account2", &["account", "2"]),
            ("v2Accounts", &["v", "2", "accounts"]),
            ("MultiTask", &["multi", "task"]),
            ("multitask", &["multitask"]),
            ("subtasks", &["subtasks"]),
            ("sub_tasks", &["sub", "tasks"]),
            ("account's", &["account", "s"]),
            ("", &[]),
        ];
        for &(input, expected) in table {
            assert_eq!(word_list(input), expected, "{input}");
        }
    }

    #[test]
    fn blank_quotes_preserves_byte_offsets_across_curly_quotes() {
        let text = "the \"account\" and \u{201c}accounts\u{201d} stay, account goes";
        let blanked = blank_quotes(text);
        assert_eq!(blanked.len(), text.len());
        let hits: Vec<_> = words(&blanked)
            .into_iter()
            .filter(|(w, _, _)| matches(w, "account"))
            .collect();
        assert_eq!(hits.len(), 1);
        let (_, a, b) = hits[0];
        assert_eq!(&text[a..b], "account");
    }

    #[test]
    fn suggest_preserves_case_and_plurals() {
        let cases = [
            ("AccountRecord", "HarnessRecord"),
            ("account_id", "harness_id"),
            ("ACCOUNT_ID", "HARNESS_ID"),
            ("accounts", "harnesses"),
            ("Accounts", "Harnesses"),
            ("ACCOUNTs", "HARNESSES"),
            ("accountsByAccount", "harnessesByHarness"),
        ];
        for (old, want) in cases {
            assert_eq!(suggest(old, "account", "harness"), want, "{old}");
        }
        assert_eq!(suggest("tasks", "task", "session"), "sessions");
        assert_eq!(suggest("waitState", "wait", "needs you"), "");
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(192))]

        #[test]
        fn words_partition_every_alphanumeric_token_cleanly(s in ".*") {
            let extracted = words(&s);
            let mut prev_end = 0;
            for (word, a, b) in extracted {
                prop_assert!(a < b);
                prop_assert!(a >= prev_end);
                prop_assert!(s.is_char_boundary(a));
                prop_assert!(s.is_char_boundary(b));
                prop_assert_eq!(word, s[a..b].to_lowercase());
                prop_assert!(s[a..b].chars().all(char::is_alphanumeric));
                prev_end = b;
            }
        }

        #[test]
        fn blank_quotes_always_preserves_byte_len_and_newlines(s in ".*") {
            let blanked = blank_quotes(&s);
            prop_assert_eq!(blanked.len(), s.len());
            for (i, (orig, masked)) in s.bytes().zip(blanked.bytes()).enumerate() {
                if orig == b'\n' {
                    prop_assert_eq!(masked, b'\n', "newline lost at {}", i);
                } else {
                    prop_assert!(masked == orig || masked == b' ');
                }
            }
        }
    }
}
