use once_cell::sync::Lazy;
use regex::Regex;
use std::collections::BTreeSet;

/// Normalize search text: NFKC -> lowercase -> Katakana to Hiragana -> collapse whitespace.
/// Matches `packages/core/src/search-query.ts::normalizeSearch`.
pub fn normalize_search(input: &str) -> String {
    // Simple compatibility folding for fullwidth ASCII/punctuation + Katakana->Hiragana
    let mut folded = String::with_capacity(input.len());
    for ch in input.chars() {
        let c = match ch {
            '\u{FF01}'..='\u{FF5E}' => char::from_u32((ch as u32) - 0xFEE0).unwrap_or(ch),
            '\u{3000}' => ' ',
            '\u{30A1}'..='\u{30F6}' | '\u{30FD}'..='\u{30FE}' => {
                char::from_u32((ch as u32) - 0x60).unwrap_or(ch)
            }
            other => other,
        };
        for lc in c.to_lowercase() {
            folded.push(lc);
        }
    }
    let mut out = String::with_capacity(folded.len());
    let mut prev_ws = true;
    for ch in folded.chars() {
        if ch.is_whitespace() {
            if !prev_ws {
                out.push(' ');
                prev_ws = true;
            }
        } else {
            out.push(ch);
            prev_ws = false;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

static CAMEL_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"([a-z0-9])([A-Z])").unwrap());
static SEP_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"[\p{P}\p{S}_]+").unwrap());

/// Split camelCase/punctuation then `normalize_search`.
pub fn normalize_search_name(input: &str) -> String {
    let step1 = CAMEL_RE.replace_all(input, "$1 $2");
    let step2 = SEP_RE.replace_all(&step1, " ");
    normalize_search(&step2)
}

/// Hex-encode Unicode codepoints as `x` + 6-digit lowercase hex each.
/// Exact match with `apps/server/src/services/search-index.ts::searchToken`.
pub fn search_token(value: &str) -> String {
    let mut out = String::with_capacity(1 + value.chars().count() * 6);
    out.push('x');
    for ch in value.chars() {
        use std::fmt::Write;
        let _ = write!(&mut out, "{:06x}", ch as u32);
    }
    out
}

/// Generate single-char deletion typo keys for lowercase ASCII words (4..=24 chars).
pub fn typo_keys(word: &str) -> Vec<String> {
    let bytes = word.as_bytes();
    if bytes.len() < 4 || bytes.len() > 24 || !bytes[0].is_ascii_lowercase() {
        return Vec::new();
    }
    if !bytes.iter().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()) {
        return Vec::new();
    }
    let mut seen = BTreeSet::new();
    seen.insert(word.to_string());
    for i in 0..bytes.len() {
        let mut del = String::with_capacity(bytes.len() - 1);
        del.push_str(&word[..i]);
        del.push_str(&word[i + 1..]);
        seen.insert(del);
    }
    seen.into_iter().map(|s| search_token(&s)).collect()
}

fn is_cjk_or_kana(c: char) -> bool {
    matches!(c,
        '\u{3040}'..='\u{309F}' // Hiragana
        | '\u{30A0}'..='\u{30FF}' // Katakana
        | '\u{3400}'..='\u{4DBF}' // CJK Ext A
        | '\u{4E00}'..='\u{9FFF}' // CJK Unified
        | '\u{F900}'..='\u{FAFF}' // CJK Compat
    )
}

/// Generate `search_terms_fts` short tokens (CJK unigrams/bigrams + <3-char ASCII).
pub fn short_terms(value: &str) -> String {
    let mut keys = BTreeSet::new();
    let chars: Vec<char> = value.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i].is_ascii_lowercase() || chars[i].is_ascii_digit() {
            let start = i;
            while i < chars.len() && (chars[i].is_ascii_lowercase() || chars[i].is_ascii_digit()) {
                i += 1;
            }
            if i - start < 3 {
                let run: String = chars[start..i].iter().collect();
                keys.insert(search_token(&run));
            }
        } else if is_cjk_or_kana(chars[i]) {
            let start = i;
            while i < chars.len() && is_cjk_or_kana(chars[i]) {
                i += 1;
            }
            for j in start..i {
                let mut u = String::new();
                u.push(chars[j]);
                keys.insert(search_token(&u));
                if j + 1 < i {
                    let mut b = String::new();
                    b.push(chars[j]);
                    b.push(chars[j + 1]);
                    keys.insert(search_token(&b));
                }
            }
        } else {
            i += 1;
        }
    }
    keys.into_iter().collect::<Vec<_>>().join(" ")
}

pub fn variants(text: &str) -> String {
    let slash = text.replace('\\', "/");
    let plain = normalize_search(&slash);
    let split = normalize_search_name(text);
    if plain == split {
        plain
    } else {
        format!("{plain}\n{split}")
    }
}
