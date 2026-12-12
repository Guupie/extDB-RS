/* extDB-RS
 * Copyright (C) 2026 Luke Grandke
 * SPDX-License-Identifier: GPL-3.0-or-later
 * See LICENSE and NOTICE in the repository root. */
//! Byte-based port of `sqfparser.cpp`.
//!
//! Behaviour (matching the original):
//! - Input must start with `[` and end with `]`, otherwise nothing is parsed.
//! - Top-level elements are extracted: quoted strings (`'…'` / `"…"`, with
//!   doubled-quote escapes producing a single quote), numbers, and
//!   `<…>` specials emitted verbatim.
//! - Nested arrays are skipped entirely (no tokens produced for their
//!   contents).
//! - Number characters are `[0-9e+\-.]` for continuation; a number token
//!   only *starts* with `-`, a digit, or `.` (as in the original dispatch).
//! - On failure, tokens extracted so far remain in `out` (the original
//!   mutated the output vector as it went).
//!
//! Deliberate fix vs the original: all indexing is bounds-checked (the
//! original read `pos + 1` past the end on a trailing quote), and nested
//! arrays are skipped iteratively-recursively instead of the original's
//! non-advancing recursion.

/// Number-start characters per the original `sqf_extract_array` dispatch.
fn is_number_start(b: u8) -> bool {
    b == b'-' || b.is_ascii_digit() || b == b'.'
}

/// Number-continuation characters per the original `sqf_extract_number`.
fn is_number_char(b: u8) -> bool {
    b == b'e' || b == b'+' || b == b'-' || b.is_ascii_digit() || b == b'.'
}

/// Scan a quoted string starting at `input[*pos] == quote`, advancing
/// `pos` past the closing quote (or to end of input for an unterminated
/// string, matching the original partial-token behavior). With `build`,
/// returns the decoded contents: borrowed slice when there are no doubled
/// quotes, owned only when collapsing is needed. With `build == false`
/// (skipping), returns `None` and never allocates.
fn scan_quoted<'a>(
    input: &'a [u8],
    pos: &mut usize,
    quote: u8,
    build: bool,
) -> Option<std::borrow::Cow<'a, [u8]>> {
    *pos += 1;
    let start = *pos;
    let mut i = start;
    let mut first_double: Option<usize> = None;
    let mut close: Option<usize> = None;
    while i < input.len() {
        if input[i] == quote {
            if i + 1 < input.len() && input[i + 1] == quote {
                if first_double.is_none() {
                    first_double = Some(i);
                }
                i += 2;
            } else {
                close = Some(i);
                break;
            }
        } else {
            i += 1;
        }
    }
    let end = close.unwrap_or(input.len());
    *pos = close.map_or(input.len(), |c| c + 1);
    if !build {
        return None;
    }
    match first_double {
        None => Some(std::borrow::Cow::Borrowed(&input[start..end])),
        Some(_) => {
            let mut out: Vec<u8> = Vec::with_capacity(end - start);
            let mut seg_start = start;
            let mut j = start;
            while j < end {
                if input[j] == quote && j + 1 < end && input[j + 1] == quote {
                    out.extend_from_slice(&input[seg_start..j]);
                    out.push(quote);
                    j += 2;
                    seg_start = j;
                } else {
                    j += 1;
                }
            }
            out.extend_from_slice(&input[seg_start..end]);
            Some(std::borrow::Cow::Owned(out))
        }
    }
}

/// Advance `pos` over a number token; returns the token start.
fn scan_number(input: &[u8], pos: &mut usize) -> usize {
    let start = *pos;
    while *pos < input.len() && is_number_char(input[*pos]) {
        *pos += 1;
    }
    start
}

/// Scan a `<…>` special starting at `input[*pos] == '<'`. Returns whether
/// a closing `>` was found; with `build`, also yields the verbatim slice
/// (allocation-free — the caller copies it once, as before).
fn scan_special<'a>(
    input: &'a [u8],
    pos: &mut usize,
    build: bool,
) -> (bool, Option<std::borrow::Cow<'a, [u8]>>) {
    let start = *pos;
    *pos += 1;
    while *pos < input.len() {
        let c = input[*pos];
        *pos += 1;
        if c == b'>' {
            let token = build.then(|| std::borrow::Cow::Borrowed(&input[start..*pos]));
            return (true, token);
        }
    }
    (false, None)
}

/// Skip a nested array iteratively with an explicit depth counter.
/// (The recursive original could overflow the stack — an uncatchable
/// abort — on deeply nested input such as `[[[[…`.)
fn skip_array(input: &[u8], pos: &mut usize) -> bool {
    // input[*pos] == '['
    let mut depth = 1usize;
    *pos += 1;
    while depth > 0 {
        if *pos >= input.len() {
            return false;
        }
        match input[*pos] {
            b'<' => {
                if !scan_special(input, pos, false).0 {
                    return false;
                }
            }
            b'"' => {
                scan_quoted(input, pos, b'"', false);
            }
            b'\'' => {
                scan_quoted(input, pos, b'\'', false);
            }
            b',' | b' ' => {
                *pos += 1;
            }
            b']' => {
                *pos += 1;
                depth -= 1;
            }
            b'[' => {
                *pos += 1;
                depth += 1;
            }
            c if is_number_start(c) => {
                scan_number(input, pos);
            }
            _ => return false,
        }
    }
    true
}

fn extract_array(input: &[u8], out: &mut Vec<Vec<u8>>) -> bool {
    let mut pos: usize = 1;
    loop {
        if pos >= input.len() {
            return false;
        }
        match input[pos] {
            b'<' => {
                let (ok, token) = scan_special(input, &mut pos, true);
                if !ok {
                    return false;
                }
                out.push(token.expect("built special token").into_owned());
            }
            b'"' => {
                // scan_quoted always yields a token when building
                // (partial content for unterminated strings, as before).
                let token = scan_quoted(input, &mut pos, b'"', true).expect("built quoted token");
                out.push(token.into_owned());
            }
            b'\'' => {
                let token = scan_quoted(input, &mut pos, b'\'', true).expect("built quoted token");
                out.push(token.into_owned());
            }
            b',' | b' ' => {
                pos += 1;
            }
            b']' => return true,
            b'[' => {
                // Nested arrays are skipped; the original ignored the
                // skip result. We keep the token stream unaffected.
                let _ = skip_array(input, &mut pos);
            }
            c if is_number_start(c) => {
                let start = scan_number(input, &mut pos);
                out.push(input[start..pos].to_vec());
            }
            _ => return false,
        }
    }
}

/// Port of `sqf::parser`. Appends extracted tokens to `out`.
/// Returns `true` iff the whole input parsed as a single SQF array.
pub fn parse(input: &[u8], out: &mut Vec<Vec<u8>>) -> bool {
    if input.is_empty() {
        return false;
    }
    if input.first() == Some(&b'[') && input.last() == Some(&b']') {
        return extract_array(input, out);
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tokens(s: &[u8]) -> (bool, Vec<Vec<u8>>) {
        let mut out = Vec::new();
        let ok = parse(s, &mut out);
        (ok, out)
    }

    fn as_strings(v: Vec<Vec<u8>>) -> Vec<String> {
        v.iter()
            .map(|t| String::from_utf8_lossy(t).into_owned())
            .collect()
    }

    #[test]
    fn numbers() {
        let (ok, out) = tokens(b"[1,2,3]");
        assert!(ok);
        assert_eq!(as_strings(out), vec!["1", "2", "3"]);
        let (ok, out) = tokens(b"[1e5,-2.5,.5,10]");
        assert!(ok);
        assert_eq!(as_strings(out), vec!["1e5", "-2.5", ".5", "10"]);
        let (ok, out) = tokens(b"[]");
        assert!(ok);
        assert!(out.is_empty());
    }

    #[test]
    fn strings() {
        let (ok, out) = tokens(b"['hello',\"world\"]");
        assert!(ok);
        assert_eq!(as_strings(out), vec!["hello", "world"]);
        // Doubled-quote escapes.
        let (ok, out) = tokens(b"['it''s',\"say \"\"hi\"\"\"]");
        assert!(ok);
        assert_eq!(as_strings(out), vec!["it's", "say \"hi\""]);
        // Brackets inside strings are content.
        let (ok, out) = tokens(b"['a]b[c',1]");
        assert!(ok);
        assert_eq!(as_strings(out), vec!["a]b[c", "1"]);
    }

    #[test]
    fn specials() {
        let (ok, out) = tokens(b"[<objNull>,<something>]");
        assert!(ok);
        assert_eq!(as_strings(out), vec!["<objNull>", "<something>"]);
    }

    #[test]
    fn nested_arrays_skipped() {
        let (ok, out) = tokens(b"[[1,2],[3,4],5]");
        assert!(ok);
        assert_eq!(as_strings(out), vec!["5"]);
        let (ok, out) = tokens(b"['x',[9,9],'y']");
        assert!(ok);
        assert_eq!(as_strings(out), vec!["x", "y"]);
        // Nested array containing tricky strings.
        let (ok, out) = tokens(b"[['a]b'],7]");
        assert!(ok);
        assert_eq!(as_strings(out), vec!["7"]);
    }

    #[test]
    fn not_array() {
        let (ok, out) = tokens(b"hello");
        assert!(!ok);
        assert!(out.is_empty());
        let (ok, out) = tokens(b"[1,2");
        assert!(!ok);
        assert!(out.is_empty());
        let (ok, out) = tokens(b"");
        assert!(!ok);
        assert!(out.is_empty());
    }

    #[test]
    fn invalid_char_fails_with_partial_tokens() {
        let (ok, out) = tokens(b"[1,@,2]");
        assert!(!ok);
        assert_eq!(as_strings(out), vec!["1"]);
    }

    #[test]
    fn trailing_quote_at_eof_is_bounds_checked() {
        // Last char is ']' (parser gate), but a quote right before it must
        // not read past the buffer.
        let (ok, out) = tokens(b"['a']");
        assert!(ok);
        assert_eq!(as_strings(out), vec!["a"]);
        let (ok, out) = tokens(b"['a]");
        // Unterminated string: original still extracts the partial string
        // token, but the array never closes so parsing reports failure.
        assert!(!ok);
        assert_eq!(as_strings(out), vec!["a]"]);
    }

    #[test]
    fn spaces_and_commas() {
        let (ok, out) = tokens(b"[ 1 , 'x' , 2 ]");
        assert!(ok);
        assert_eq!(as_strings(out), vec!["1", "x", "2"]);
    }

    #[test]
    fn deep_nesting_does_not_overflow_stack() {
        // 100k nested arrays: the recursive skip would abort the process;
        // the iterative skip must parse (nested content yields no tokens).
        let depth = 100_000usize;
        let mut input: Vec<u8> = Vec::with_capacity(2 * depth + 3);
        input.push(b'[');
        input.resize(1 + depth, b'[');
        input.resize(1 + 2 * depth, b']');
        input.extend_from_slice(b",7]");
        let (ok, out) = tokens(&input);
        assert!(ok);
        assert_eq!(as_strings(out), vec!["7"]);
        // Unbalanced deep nesting fails cleanly instead of crashing.
        let mut bad: Vec<u8> = Vec::new();
        bad.push(b'[');
        bad.resize(1 + depth, b'[');
        bad.push(b']');
        let (ok2, _) = tokens(&bad);
        assert!(!ok2);
    }
}
