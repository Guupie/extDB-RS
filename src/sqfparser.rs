/* extDB-RS — based on extDB3 (Torndeco) */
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

fn extract_string(input: &[u8], pos: &mut usize, quote: u8, out: &mut Vec<Vec<u8>>) -> bool {
    // input[*pos] == quote
    *pos += 1;
    if *pos > input.len() {
        return false;
    }
    let mut s: Vec<u8> = Vec::new();
    while *pos < input.len() {
        let c = input[*pos];
        if c == quote {
            if *pos + 1 < input.len() && input[*pos + 1] == quote {
                s.push(quote);
                *pos += 2;
            } else {
                *pos += 1;
                break;
            }
        } else {
            s.push(c);
            *pos += 1;
        }
    }
    out.push(s);
    true
}

fn skip_string(input: &[u8], pos: &mut usize, quote: u8) -> bool {
    *pos += 1;
    if *pos > input.len() {
        return false;
    }
    while *pos < input.len() {
        let c = input[*pos];
        if c == quote {
            if *pos + 1 < input.len() && input[*pos + 1] == quote {
                *pos += 2;
            } else {
                *pos += 1;
                break;
            }
        } else {
            *pos += 1;
        }
    }
    true
}

fn extract_number(input: &[u8], pos: &mut usize, out: &mut Vec<Vec<u8>>) -> bool {
    let start = *pos;
    while *pos < input.len() && is_number_char(input[*pos]) {
        *pos += 1;
    }
    out.push(input[start..*pos].to_vec());
    true
}

fn skip_number(input: &[u8], pos: &mut usize) -> bool {
    while *pos < input.len() && is_number_char(input[*pos]) {
        *pos += 1;
    }
    true
}

fn extract_special(input: &[u8], pos: &mut usize, out: &mut Vec<Vec<u8>>) -> bool {
    // input[*pos] == '<'
    *pos += 1;
    let mut s: Vec<u8> = vec![b'<'];
    while *pos < input.len() {
        let c = input[*pos];
        *pos += 1;
        if c == b'>' {
            s.push(b'>');
            out.push(s);
            return true;
        }
        s.push(c);
    }
    false
}

fn skip_special(input: &[u8], pos: &mut usize) -> bool {
    *pos += 1;
    while *pos < input.len() {
        let c = input[*pos];
        *pos += 1;
        if c == b'>' {
            return true;
        }
    }
    false
}

fn skip_array(input: &[u8], pos: &mut usize) -> bool {
    // input[*pos] == '['
    *pos += 1;
    loop {
        if *pos >= input.len() {
            return false;
        }
        match input[*pos] {
            b'<' => {
                if !skip_special(input, pos) {
                    return false;
                }
            }
            b'"' => {
                if !skip_string(input, pos, b'"') {
                    return false;
                }
            }
            b'\'' => {
                if !skip_string(input, pos, b'\'') {
                    return false;
                }
            }
            b',' | b' ' => {
                *pos += 1;
            }
            b']' => {
                *pos += 1;
                return true;
            }
            b'[' => {
                if !skip_array(input, pos) {
                    return false;
                }
            }
            c if is_number_start(c) => {
                skip_number(input, pos);
            }
            _ => return false,
        }
    }
}

fn extract_array(input: &[u8], out: &mut Vec<Vec<u8>>) -> bool {
    let mut pos: usize = 1;
    loop {
        if pos >= input.len() {
            return false;
        }
        match input[pos] {
            b'<' => {
                if !extract_special(input, &mut pos, out) {
                    return false;
                }
            }
            b'"' => {
                if !extract_string(input, &mut pos, b'"', out) {
                    return false;
                }
            }
            b'\'' => {
                if !extract_string(input, &mut pos, b'\'', out) {
                    return false;
                }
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
                extract_number(input, &mut pos, out);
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
}
