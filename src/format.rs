/* extDB-RS — based on extDB3 (Torndeco) */
//! Pure SQF formatters and SQL_CUSTOM option transforms (unit-testable
//! without a database).
//!
//! Unified cell formatting (deliberate fixes vs the original's three
//! separate implementations):
//! - `DATE → [Y,M,D]`, `DATETIME/TIMESTAMP → [Y,M,D,H,M,S]`,
//!   `TIME → [H,M,S]`, all unpadded ints; zero dates → `[]`.
//! - FLOAT/DOUBLE → shortest round-trip decimal (Rust `{}`).
//! - DECIMAL stays as server bytes.
//! - NULL and empty string are distinguished (empty → `""` always).

use crate::beguid::{beguid_from_str, parse_leading_i64};
use crate::db::ColumnType;
use mysql::Value;

/// Shared `sql_option` struct (port of `mariaDB/abstract.h`).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct SqlOption {
    pub beguid_convert: bool,
    pub bool_convert: bool,
    pub null_convert: bool,
    pub time_convert: bool,
    pub stringify: bool,
    pub stringify2: bool,
    pub string_add_escape_quotes: bool,
    pub string_remove_escape_quotes: bool,
    pub string_remove_quotes: bool,
    pub mysql_escape: bool,
    pub strip: bool,
    pub value_number: i32,
}

#[derive(Debug, Clone, PartialEq)]
pub enum TransformError {
    /// Strip-chars mode 2 on input tokens: abort the whole call.
    StripFound,
    /// Generic extDB3Exception (output strip mode 2, invalid time token…).
    Ext(String),
}

/// Result of an input transform.
#[derive(Debug, Clone, PartialEq)]
pub enum InputValue {
    /// Text-mode substitution bytes / prepared VARCHAR bytes.
    Text(Vec<u8>),
    /// Prepared NULL bind.
    Null,
    /// Prepared DATETIME bind: (year, month, day, hour, minute, second).
    DateTime(u16, u8, u8, u8, u8, u8),
}

// ---------------------------------------------------------------------------
// Byte helpers
// ---------------------------------------------------------------------------

/// Non-overlapping left-to-right replace (Boost `replace_all` semantics).
pub fn replace_all_bytes(haystack: &[u8], needle: &[u8], replacement: &[u8]) -> Vec<u8> {
    if needle.is_empty() {
        return haystack.to_vec();
    }
    let mut out = Vec::with_capacity(haystack.len());
    let mut i = 0;
    while i < haystack.len() {
        if haystack[i..].starts_with(needle) {
            out.extend_from_slice(replacement);
            i += needle.len();
        } else {
            out.push(haystack[i]);
            i += 1;
        }
    }
    out
}

pub fn erase_all_bytes(haystack: &[u8], needle: &[u8]) -> Vec<u8> {
    if needle.is_empty() {
        return haystack.to_vec();
    }
    let mut out = haystack.to_vec();
    for &b in needle {
        out.retain(|x| *x != b);
    }
    out
}

pub fn contains_any_byte(haystack: &[u8], needle_set: &[u8]) -> bool {
    haystack.iter().any(|b| needle_set.contains(b))
}

/// Manual byte escaping for utf8mb4 text queries:
/// `\0 \n \r \\ \' \" \Z` (all ASCII, safe for multibyte UTF-8 content).
pub fn mysql_escape_bytes(input: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(input.len() + 8);
    for &b in input {
        match b {
            0 => out.extend_from_slice(b"\\0"),
            b'\n' => out.extend_from_slice(b"\\n"),
            b'\r' => out.extend_from_slice(b"\\r"),
            b'\\' => out.extend_from_slice(b"\\\\"),
            b'\'' => out.extend_from_slice(b"\\'"),
            b'"' => out.extend_from_slice(b"\\\""),
            0x1A => out.extend_from_slice(b"\\Z"),
            _ => out.push(b),
        }
    }
    out
}

fn wrap(data: &[u8], quote: u8) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + 2);
    out.push(quote);
    out.extend_from_slice(data);
    out.push(quote);
    out
}

// ---------------------------------------------------------------------------
// Input transforms (SQL_CUSTOM)
// ---------------------------------------------------------------------------

/// Parse an SQF time-array token (`[Y,M,D,H,M,S]`, possibly quote-wrapped
/// by a preceding `string`/`string2` transform) into components.
/// Validates ranges the way MySQL DATETIME would accept.
pub fn parse_time_token(token: &[u8]) -> Result<(u16, u8, u8, u8, u8, u8), TransformError> {
    let mut s: &[u8] = token;
    while !s.is_empty() && matches!(s[0], b'"' | b'\'' | b'[') {
        s = &s[1..];
    }
    while !s.is_empty() && matches!(s[s.len() - 1], b'"' | b'\'' | b']') {
        s = &s[..s.len() - 1];
    }
    let mut parts: Vec<i64> = Vec::new();
    for part in s.split(|b| *b == b',') {
        if part.is_empty() {
            return Err(TransformError::Ext("Invalid Time Format".into()));
        }
        parts.push(parse_leading_i64(part).ok_or_else(|| {
            TransformError::Ext(format!(
                "Invalid Time Format: {}",
                String::from_utf8_lossy(token)
            ))
        })?);
    }
    if parts.len() != 6 {
        return Err(TransformError::Ext("Invalid Time Format".into()));
    }
    let (y, mo, d, h, mi, se) = (parts[0], parts[1], parts[2], parts[3], parts[4], parts[5]);
    let valid = (1000..=9999).contains(&y)
        && (1..=12).contains(&mo)
        && (1..=31).contains(&d)
        && (0..=23).contains(&h)
        && (0..=59).contains(&mi)
        && (0..=59).contains(&se);
    if !valid {
        return Err(TransformError::Ext(format!(
            "Invalid Time Format: {}",
            String::from_utf8_lossy(token)
        )));
    }
    Ok((y as u16, mo as u8, d as u8, h as u8, mi as u8, se as u8))
}

fn format_time_literal(dt: (u16, u8, u8, u8, u8, u8)) -> Vec<u8> {
    format!(
        "'{:04}-{:02}-{:02} {:02}:{:02}:{:02}'",
        dt.0, dt.1, dt.2, dt.3, dt.4, dt.5
    )
    .into_bytes()
}

/// Apply an input option to a token. Transform order matches the original
/// (strip → beguid → bool → null → remove/add escape quotes → remove quotes
/// → stringify → time → mysql_escape), with the deliberate fixes:
/// text `null` emits SQL `NULL`; text `time` emits a validated
/// `'YYYY-MM-DD HH:MM:SS'` literal; prepared `mysql_escape` is a no-op;
/// strip mode 2 on input aborts in both modes.
pub fn transform_input(
    token: &[u8],
    opt: &SqlOption,
    strip_chars: &[u8],
    strip_mode: i32,
    prepared: bool,
) -> Result<InputValue, TransformError> {
    let mut buf = token.to_vec();
    if opt.strip {
        let stripped = erase_all_bytes(&buf, strip_chars);
        if stripped != buf {
            if strip_mode == 2 {
                return Err(TransformError::StripFound);
            }
            buf = stripped;
        }
    }
    if opt.beguid_convert {
        buf = beguid_from_str(&buf).into_bytes();
    }
    if opt.bool_convert {
        // Directionality is intentional in the original and preserved:
        // text mode "1"->true / else false; prepared mode "true"->1 / else 0.
        buf = if prepared {
            if buf.eq_ignore_ascii_case(b"true") {
                b"1".to_vec()
            } else {
                b"0".to_vec()
            }
        } else if buf == b"1" {
            b"true".to_vec()
        } else {
            b"false".to_vec()
        };
    }
    let mut is_null = false;
    if opt.null_convert && buf.is_empty() {
        is_null = true;
        if !prepared {
            buf = b"NULL".to_vec();
        }
    }
    if opt.string_remove_escape_quotes {
        buf = replace_all_bytes(&buf, b"\"\"", b"\"");
    }
    if opt.string_add_escape_quotes {
        buf = replace_all_bytes(&buf, b"\"", b"\"\"");
    }
    if opt.string_remove_quotes {
        buf = erase_all_bytes(&buf, b"\"'");
    }
    if opt.stringify {
        buf = wrap(&buf, b'"');
    }
    if opt.stringify2 {
        buf = wrap(&buf, b'\'');
    }
    if opt.time_convert {
        let dt = parse_time_token(&buf)?;
        return Ok(if prepared {
            InputValue::DateTime(dt.0, dt.1, dt.2, dt.3, dt.4, dt.5)
        } else {
            InputValue::Text(format_time_literal(dt))
        });
    }
    if !prepared && opt.mysql_escape {
        buf = mysql_escape_bytes(&buf);
    }
    if prepared && is_null {
        return Ok(InputValue::Null);
    }
    Ok(InputValue::Text(buf))
}

// ---------------------------------------------------------------------------
// Output transforms (SQL_CUSTOM)
// ---------------------------------------------------------------------------

/// Apply an output option to a raw cell text. Order matches the original:
/// strip → beguid → bool → remove/add escape quotes → remove quotes
/// (deliberate fix: actually applied) → stringify. `time`/`mysql_escape`
/// in OUTPUT lists are recognised in the config but ignored here.
pub fn transform_output(
    raw: &[u8],
    opt: &SqlOption,
    strip_chars: &[u8],
    strip_mode: i32,
) -> Result<Vec<u8>, TransformError> {
    let mut buf = raw.to_vec();
    if opt.strip {
        let stripped = erase_all_bytes(&buf, strip_chars);
        if stripped != buf {
            if strip_mode == 2 {
                return Err(TransformError::Ext(
                    "Bad Character detected from database query".into(),
                ));
            }
            buf = stripped;
        }
    }
    if opt.beguid_convert {
        buf = beguid_from_str(&buf).into_bytes();
    }
    if opt.bool_convert {
        buf = if buf == b"1" {
            b"true".to_vec()
        } else {
            b"false".to_vec()
        };
    }
    if opt.string_remove_escape_quotes {
        buf = replace_all_bytes(&buf, b"\"\"", b"\"");
    }
    if opt.string_add_escape_quotes {
        buf = replace_all_bytes(&buf, b"\"", b"\"\"");
    }
    if opt.string_remove_quotes {
        buf = erase_all_bytes(&buf, b"\"'");
    }
    if opt.stringify {
        buf = wrap(&buf, b'"');
    }
    if opt.stringify2 {
        buf = wrap(&buf, b'\'');
    }
    Ok(buf)
}

// ---------------------------------------------------------------------------
// Cell formatting (unified)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub enum CellKind {
    Null,
    /// Already-formatted SQF array text, e.g. `[2024,1,2]` or `[]`.
    Array(Vec<u8>),
    /// Raw text (server bytes / shortest decimal / decoded binary value).
    Text(Vec<u8>),
}

fn fmt_ints(vals: &[i64]) -> Vec<u8> {
    let mut s = String::from("[");
    for (i, v) in vals.iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        s.push_str(&v.to_string());
    }
    s.push(']');
    s.into_bytes()
}

fn parse_leading_u32(bytes: &[u8]) -> Option<u32> {
    let v = parse_leading_i64(bytes)?;
    if v < 0 || v > u32::MAX as i64 {
        return None;
    }
    Some(v as u32)
}

fn parse_date_text(bytes: &[u8]) -> Vec<u8> {
    let parts: Vec<&[u8]> = bytes.split(|b| *b == b'-').collect();
    if parts.len() != 3 {
        return b"[]".to_vec();
    }
    let (y, m, d) = match (
        parse_leading_u32(parts[0]),
        parse_leading_u32(parts[1]),
        parse_leading_u32(parts[2]),
    ) {
        (Some(y), Some(m), Some(d)) => (y, m, d),
        _ => return b"[]".to_vec(),
    };
    if y == 0 && m == 0 && d == 0 {
        return b"[]".to_vec();
    }
    fmt_ints(&[y as i64, m as i64, d as i64])
}

fn parse_datetime_text(bytes: &[u8]) -> Vec<u8> {
    let mut split = bytes.splitn(2, |b| *b == b' ' || *b == b'T');
    let date_part = split.next().unwrap_or(&[]);
    let time_part = match split.next() {
        Some(t) => t,
        None => return b"[]".to_vec(),
    };
    let dparts: Vec<&[u8]> = date_part.split(|b| *b == b'-').collect();
    let tparts: Vec<&[u8]> = time_part.split(|b| *b == b':').collect();
    if dparts.len() != 3 || tparts.len() < 3 {
        return b"[]".to_vec();
    }
    let parsed = (
        parse_leading_u32(dparts[0]),
        parse_leading_u32(dparts[1]),
        parse_leading_u32(dparts[2]),
        parse_leading_u32(tparts[0]),
        parse_leading_u32(tparts[1]),
        parse_leading_u32(tparts[2]),
    );
    let (y, m, d, h, mi, se) = match parsed {
        (Some(y), Some(m), Some(d), Some(h), Some(mi), Some(se)) => (y, m, d, h, mi, se),
        _ => return b"[]".to_vec(),
    };
    if y == 0 && m == 0 && d == 0 {
        return b"[]".to_vec();
    }
    fmt_ints(&[y as i64, m as i64, d as i64, h as i64, mi as i64, se as i64])
}

fn parse_time_text(bytes: &[u8]) -> Vec<u8> {
    let (neg, rest) = match bytes.first() {
        Some(b'-') => (true, &bytes[1..]),
        _ => (false, bytes),
    };
    let parts: Vec<&[u8]> = rest.split(|b| *b == b':').collect();
    if parts.len() != 3 {
        return b"[]".to_vec();
    }
    let (h, m, s) = match (
        parse_leading_u32(parts[0]),
        parse_leading_u32(parts[1]),
        parse_leading_u32(parts[2]),
    ) {
        (Some(h), Some(m), Some(s)) => (h, m, s),
        _ => return b"[]".to_vec(),
    };
    time_array_impl(neg, h as i64, m as i64, s as i64)
}

fn time_array_impl(neg: bool, total_hours: i64, minutes: i64, seconds: i64) -> Vec<u8> {
    let (mut h, mut m, mut s) = (total_hours, minutes, seconds);
    if neg {
        if h != 0 {
            h = -h;
        } else if m != 0 {
            m = -m;
        } else if s != 0 {
            s = -s;
        }
    }
    fmt_ints(&[h, m, s])
}

/// Unified raw cell classification from a driver value + column type.
pub fn cell_kind(col: ColumnType, value: &Value) -> CellKind {
    use ColumnType::*;
    match value {
        Value::NULL => CellKind::Null,
        Value::Date(y, mo, d, h, mi, se, _us) => {
            let zero_date = *y == 0 && *mo == 0 && *d == 0;
            match col {
                MYSQL_TYPE_DATE | MYSQL_TYPE_NEWDATE => {
                    if zero_date {
                        CellKind::Array(b"[]".to_vec())
                    } else {
                        CellKind::Array(fmt_ints(&[*y as i64, *mo as i64, *d as i64]))
                    }
                }
                MYSQL_TYPE_TIME | MYSQL_TYPE_TIME2 => {
                    CellKind::Array(time_array_impl(false, *h as i64, *mi as i64, *se as i64))
                }
                _ => {
                    if zero_date {
                        CellKind::Array(b"[]".to_vec())
                    } else if col == MYSQL_TYPE_YEAR {
                        CellKind::Text(y.to_string().into_bytes())
                    } else {
                        CellKind::Array(fmt_ints(&[
                            *y as i64, *mo as i64, *d as i64, *h as i64, *mi as i64, *se as i64,
                        ]))
                    }
                }
            }
        }
        Value::Time(neg, days, h, m, s, _us) => CellKind::Array(time_array_impl(
            *neg,
            (*days as i64) * 24 + *h as i64,
            *m as i64,
            *s as i64,
        )),
        Value::Float(f) => CellKind::Text(format!("{f}").into_bytes()),
        Value::Double(f) => CellKind::Text(format!("{f}").into_bytes()),
        Value::Int(i) => CellKind::Text(i.to_string().into_bytes()),
        Value::UInt(u) => CellKind::Text(u.to_string().into_bytes()),
        Value::Bytes(b) => match col {
            MYSQL_TYPE_DATE | MYSQL_TYPE_NEWDATE => CellKind::Array(parse_date_text(b)),
            MYSQL_TYPE_DATETIME
            | MYSQL_TYPE_DATETIME2
            | MYSQL_TYPE_TIMESTAMP
            | MYSQL_TYPE_TIMESTAMP2 => CellKind::Array(parse_datetime_text(b)),
            MYSQL_TYPE_TIME | MYSQL_TYPE_TIME2 => CellKind::Array(parse_time_text(b)),
            MYSQL_TYPE_FLOAT => match String::from_utf8_lossy(b).parse::<f32>() {
                Ok(f) => CellKind::Text(format!("{f}").into_bytes()),
                Err(_) => CellKind::Text(b.clone()),
            },
            MYSQL_TYPE_DOUBLE => match String::from_utf8_lossy(b).parse::<f64>() {
                Ok(f) => CellKind::Text(format!("{f}").into_bytes()),
                Err(_) => CellKind::Text(b.clone()),
            },
            _ => CellKind::Text(b.clone()),
        },
    }
}

/// SQL-protocol cell formatting. `string_mode`: 1 → `"`-quote VAR_STRING,
/// 2 → `'`-quote VAR_STRING, 0 → raw. NULL → `objNull` iff `null_obj`,
/// else `""`. Empty strings are always `""` (never conflated with NULL).
pub fn format_sql_cell(col: ColumnType, value: &Value, string_mode: u8, null_obj: bool) -> Vec<u8> {
    match cell_kind(col, value) {
        CellKind::Null => {
            if null_obj {
                b"objNull".to_vec()
            } else {
                b"\"\"".to_vec()
            }
        }
        CellKind::Array(a) => a,
        CellKind::Text(t) => {
            if t.is_empty() {
                return b"\"\"".to_vec();
            }
            if col == ColumnType::MYSQL_TYPE_VAR_STRING {
                match string_mode {
                    1 => wrap(&t, b'"'),
                    2 => wrap(&t, b'\''),
                    _ => t,
                }
            } else {
                t
            }
        }
    }
}

/// SQL_CUSTOM cell formatting with output options. NULL handling first,
/// date/time arrays pass through untransformed (as in the original),
/// text runs through the output transforms.
pub fn format_custom_cell(
    col: ColumnType,
    value: &Value,
    opt: &SqlOption,
    strip_chars: &[u8],
    strip_mode: i32,
) -> Result<Vec<u8>, TransformError> {
    match cell_kind(col, value) {
        CellKind::Null => Ok(if opt.null_convert {
            b"objNull".to_vec()
        } else {
            b"\"\"".to_vec()
        }),
        CellKind::Array(a) => Ok(a),
        CellKind::Text(t) => transform_output(&t, opt, strip_chars, strip_mode),
    }
}

// ---------------------------------------------------------------------------
// Result assembly
// ---------------------------------------------------------------------------

/// Streams formatted rows into a `[1,[`-opened output buffer.
pub struct RowWriter<'a> {
    out: &'a mut Vec<u8>,
    first: bool,
}

impl<'a> RowWriter<'a> {
    pub fn new(out: &'a mut Vec<u8>) -> RowWriter<'a> {
        RowWriter { out, first: true }
    }

    pub fn row(&mut self, fields: &[Vec<u8>]) {
        if !self.first {
            self.out.push(b',');
        }
        self.first = false;
        self.out.push(b'[');
        for (i, field) in fields.iter().enumerate() {
            if i > 0 {
                self.out.push(b',');
            }
            if field.is_empty() {
                self.out.extend_from_slice(b"\"\"");
            } else {
                self.out.extend_from_slice(field);
            }
        }
        self.out.push(b']');
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opt() -> SqlOption {
        SqlOption::default()
    }

    #[test]
    fn sql_cell_null_vs_empty() {
        // NULL + null mode -> objNull; NULL without -> ""
        assert_eq!(
            format_sql_cell(ColumnType::MYSQL_TYPE_VAR_STRING, &Value::NULL, 1, true),
            b"objNull"
        );
        assert_eq!(
            format_sql_cell(ColumnType::MYSQL_TYPE_VAR_STRING, &Value::NULL, 1, false),
            b"\"\""
        );
        // Empty string + null mode -> "" (deliberate fix, no conflation)
        assert_eq!(
            format_sql_cell(
                ColumnType::MYSQL_TYPE_VAR_STRING,
                &Value::Bytes(vec![]),
                1,
                true
            ),
            b"\"\""
        );
        // VAR_STRING quoting modes
        let v = Value::Bytes(b"abc".to_vec());
        assert_eq!(
            format_sql_cell(ColumnType::MYSQL_TYPE_VAR_STRING, &v, 1, false),
            b"\"abc\""
        );
        assert_eq!(
            format_sql_cell(ColumnType::MYSQL_TYPE_VAR_STRING, &v, 2, false),
            b"'abc'"
        );
        assert_eq!(
            format_sql_cell(ColumnType::MYSQL_TYPE_VAR_STRING, &v, 0, false),
            b"abc"
        );
        // Non-VAR_STRING types are not quoted even in TEXT mode.
        assert_eq!(
            format_sql_cell(ColumnType::MYSQL_TYPE_STRING, &v, 1, false),
            b"abc"
        );
        assert_eq!(
            format_sql_cell(ColumnType::MYSQL_TYPE_JSON, &v, 1, false),
            b"abc"
        );
    }

    #[test]
    fn sql_cell_dates_and_zero() {
        let d = Value::Date(2024, 2, 29, 0, 0, 0, 0);
        assert_eq!(
            format_sql_cell(ColumnType::MYSQL_TYPE_DATE, &d, 0, false),
            b"[2024,2,29]"
        );
        let dt = Value::Date(2024, 2, 29, 1, 2, 3, 0);
        assert_eq!(
            format_sql_cell(ColumnType::MYSQL_TYPE_DATETIME, &dt, 0, false),
            b"[2024,2,29,1,2,3]"
        );
        let zero = Value::Date(0, 0, 0, 0, 0, 0, 0);
        assert_eq!(
            format_sql_cell(ColumnType::MYSQL_TYPE_DATE, &zero, 0, false),
            b"[]"
        );
        assert_eq!(
            format_sql_cell(ColumnType::MYSQL_TYPE_DATETIME, &zero, 0, false),
            b"[]"
        );
        // Text-protocol bytes.
        assert_eq!(
            format_sql_cell(
                ColumnType::MYSQL_TYPE_DATE,
                &Value::Bytes(b"2024-02-29".to_vec()),
                0,
                false
            ),
            b"[2024,2,29]"
        );
        assert_eq!(
            format_sql_cell(
                ColumnType::MYSQL_TYPE_DATE,
                &Value::Bytes(b"0000-00-00".to_vec()),
                0,
                false
            ),
            b"[]"
        );
        assert_eq!(
            format_sql_cell(
                ColumnType::MYSQL_TYPE_TIMESTAMP,
                &Value::Bytes(b"2024-02-29 01:02:03".to_vec()),
                0,
                false
            ),
            b"[2024,2,29,1,2,3]"
        );
        assert_eq!(
            format_sql_cell(
                ColumnType::MYSQL_TYPE_TIME,
                &Value::Bytes(b"838:59:59".to_vec()),
                0,
                false
            ),
            b"[838,59,59]"
        );
        assert_eq!(
            format_sql_cell(
                ColumnType::MYSQL_TYPE_TIME,
                &Value::Bytes(b"00:00:00".to_vec()),
                0,
                false
            ),
            b"[0,0,0]"
        );
    }

    #[test]
    fn sql_cell_numbers() {
        // Shortest round-trip (deliberate fix vs std::to_string "1.500000").
        assert_eq!(
            format_sql_cell(ColumnType::MYSQL_TYPE_FLOAT, &Value::Float(1.5), 0, false),
            b"1.5"
        );
        assert_eq!(
            format_sql_cell(ColumnType::MYSQL_TYPE_DOUBLE, &Value::Double(1.5), 0, false),
            b"1.5"
        );
        assert_eq!(
            format_sql_cell(ColumnType::MYSQL_TYPE_DOUBLE, &Value::Double(0.1), 0, false),
            b"0.1"
        );
        // Text FLOAT bytes re-formatted shortest.
        assert_eq!(
            format_sql_cell(
                ColumnType::MYSQL_TYPE_FLOAT,
                &Value::Bytes(b"1.500000".to_vec()),
                0,
                false
            ),
            b"1.5"
        );
        // DECIMAL stays as server bytes in both paths.
        assert_eq!(
            format_sql_cell(
                ColumnType::MYSQL_TYPE_NEWDECIMAL,
                &Value::Bytes(b"123.4500".to_vec()),
                0,
                false
            ),
            b"123.4500"
        );
        assert_eq!(
            format_sql_cell(
                ColumnType::MYSQL_TYPE_LONGLONG,
                &Value::UInt(u64::MAX),
                0,
                false
            ),
            b"18446744073709551615"
        );
        assert_eq!(
            format_sql_cell(
                ColumnType::MYSQL_TYPE_TIME,
                &Value::Time(true, 0, 1, 2, 3, 0),
                0,
                false
            ),
            b"[-1,2,3]"
        );
        assert_eq!(
            format_sql_cell(
                ColumnType::MYSQL_TYPE_TIME,
                &Value::Time(false, 2, 3, 4, 5, 0),
                0,
                false
            ),
            b"[51,4,5]"
        );
    }

    #[test]
    fn input_transforms() {
        // bool text mode: "1" -> true, anything else -> false
        let mut o = opt();
        o.bool_convert = true;
        o.value_number = 1;
        assert_eq!(
            transform_input(b"1", &o, b"", 0, false),
            Ok(InputValue::Text(b"true".to_vec()))
        );
        assert_eq!(
            transform_input(b"0", &o, b"", 0, false),
            Ok(InputValue::Text(b"false".to_vec()))
        );
        // bool prepared mode directionality: "true"->1, else 0 (original).
        let mut o = opt();
        o.bool_convert = true;
        assert_eq!(
            transform_input(b"true", &o, b"", 0, true),
            Ok(InputValue::Text(b"1".to_vec()))
        );
        assert_eq!(
            transform_input(b"1", &o, b"", 0, true),
            Ok(InputValue::Text(b"0".to_vec()))
        );
        // null text -> SQL NULL; prepared -> Null value
        let mut o = opt();
        o.null_convert = true;
        assert_eq!(
            transform_input(b"", &o, b"", 0, false),
            Ok(InputValue::Text(b"NULL".to_vec()))
        );
        assert_eq!(transform_input(b"", &o, b"", 0, true), Ok(InputValue::Null));
        assert_eq!(
            transform_input(b"x", &o, b"", 0, false),
            Ok(InputValue::Text(b"x".to_vec()))
        );
        // stringify/stringify2
        let mut o = opt();
        o.stringify = true;
        assert_eq!(
            transform_input(b"abc", &o, b"", 0, false),
            Ok(InputValue::Text(b"\"abc\"".to_vec()))
        );
        let mut o = opt();
        o.stringify2 = true;
        assert_eq!(
            transform_input(b"abc", &o, b"", 0, false),
            Ok(InputValue::Text(b"'abc'".to_vec()))
        );
        // remove/add escape quotes + remove_quotes
        let mut o = opt();
        o.string_remove_escape_quotes = true;
        assert_eq!(
            transform_input(b"a\"\"b", &o, b"", 0, false),
            Ok(InputValue::Text(b"a\"b".to_vec()))
        );
        let mut o = opt();
        o.string_add_escape_quotes = true;
        assert_eq!(
            transform_input(b"a\"b", &o, b"", 0, false),
            Ok(InputValue::Text(b"a\"\"b".to_vec()))
        );
        let mut o = opt();
        o.string_remove_quotes = true;
        assert_eq!(
            transform_input(b"a'b\"c", &o, b"", 0, false),
            Ok(InputValue::Text(b"abc".to_vec()))
        );
        // beguid on garbage -> "ERROR"
        let mut o = opt();
        o.beguid_convert = true;
        assert_eq!(
            transform_input(b"xyz", &o, b"", 0, false),
            Ok(InputValue::Text(b"ERROR".to_vec()))
        );
        assert_eq!(
            transform_input(b"76561197960287930", &o, b"", 0, false),
            Ok(InputValue::Text(
                b"a357f31c8335a5263e0d816e64445b6a".to_vec()
            ))
        );
    }

    #[test]
    fn input_strip_modes() {
        let mut o = opt();
        o.strip = true;
        // mode 0 and 1: silently stripped / logged-only semantics -> stripped value
        assert_eq!(
            transform_input(b"a;b;c", &o, b";", 0, false),
            Ok(InputValue::Text(b"abc".to_vec()))
        );
        assert_eq!(
            transform_input(b"a;b;c", &o, b";", 1, false),
            Ok(InputValue::Text(b"abc".to_vec()))
        );
        // mode 2 aborts in both modes (deliberate fix)
        assert_eq!(
            transform_input(b"a;b", &o, b";", 2, false),
            Err(TransformError::StripFound)
        );
        assert_eq!(
            transform_input(b"a;b", &o, b";", 2, true),
            Err(TransformError::StripFound)
        );
        // no strip chars present -> no error even in mode 2
        assert_eq!(
            transform_input(b"abc", &o, b";", 2, false),
            Ok(InputValue::Text(b"abc".to_vec()))
        );
    }

    #[test]
    fn input_time_and_escape() {
        let mut o = opt();
        o.time_convert = true;
        // prepared -> DateTime value
        assert_eq!(
            transform_input(b"[2024,1,2,3,4,5]", &o, b"", 0, true),
            Ok(InputValue::DateTime(2024, 1, 2, 3, 4, 5))
        );
        // text -> validated literal (deliberate fix)
        assert_eq!(
            transform_input(b"[2024,1,2,3,4,5]", &o, b"", 0, false),
            Ok(InputValue::Text(b"'2024-01-02 03:04:05'".to_vec()))
        );
        // invalid -> Ext error
        assert!(matches!(
            transform_input(b"[2024,13,2,3,4,5]", &o, b"", 0, true),
            Err(TransformError::Ext(_))
        ));
        assert!(matches!(
            transform_input(b"notatime", &o, b"", 0, false),
            Err(TransformError::Ext(_))
        ));
        // mysql_escape text manual escaping; prepared no-op
        let mut o = opt();
        o.mysql_escape = true;
        assert_eq!(
            transform_input(b"a'b\"c\\d\ne", &o, b"", 0, false),
            Ok(InputValue::Text(b"a\\'b\\\"c\\\\d\\ne".to_vec()))
        );
        assert_eq!(
            transform_input(b"a'b", &o, b"", 0, true),
            Ok(InputValue::Text(b"a'b".to_vec()))
        );
    }

    #[test]
    fn output_transforms() {
        let mut o = opt();
        o.bool_convert = true;
        assert_eq!(transform_output(b"1", &o, b"", 0), Ok(b"true".to_vec()));
        assert_eq!(transform_output(b"0", &o, b"", 0), Ok(b"false".to_vec()));
        // remove_quotes actually applied (deliberate fix)
        let mut o = opt();
        o.string_remove_quotes = true;
        assert_eq!(transform_output(b"a'b\"c", &o, b"", 0), Ok(b"abc".to_vec()));
        // strip mode 2 on output -> Ext error
        let mut o = opt();
        o.strip = true;
        assert!(matches!(
            transform_output(b"a;b", &o, b";", 2),
            Err(TransformError::Ext(_))
        ));
        assert_eq!(transform_output(b"a;b", &o, b";", 1), Ok(b"ab".to_vec()));
        // custom cell: NULL vs empty
        let mut o = opt();
        o.null_convert = true;
        assert_eq!(
            format_custom_cell(ColumnType::MYSQL_TYPE_VAR_STRING, &Value::NULL, &o, b"", 0),
            Ok(b"objNull".to_vec())
        );
        assert_eq!(
            format_custom_cell(
                ColumnType::MYSQL_TYPE_VAR_STRING,
                &Value::Bytes(vec![]),
                &o,
                b"",
                0
            ),
            Ok(vec![])
        );
    }

    #[test]
    fn row_writer_joins() {
        let mut out = b"[1,[".to_vec();
        {
            let mut w = RowWriter::new(&mut out);
            w.row(&[b"1".to_vec(), b"\"x\"".to_vec()]);
            w.row(&[b"".to_vec()]);
        }
        out.extend_from_slice(b"]]");
        assert_eq!(out, b"[1,[[1,\"x\"],[\"\"]]]");
    }
}
