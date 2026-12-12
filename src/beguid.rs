/* extDB-RS
 * Copyright (C) 2026 Luke Grandke
 * SPDX-License-Identifier: GPL-3.0-or-later
 * See LICENSE and NOTICE in the repository root. */
//! SteamID -> BE GUID conversion: MD5("BE" + 8 little-endian bytes of the
//! SteamID64) as lowercase hex. Byte-faithful port of the original
//! `md5(bestring.str())` behaviour (see `sql_custom.cpp` / `statement.cpp`).

use md5::{Digest, Md5};

/// Parse a leading signed decimal integer the way `std::stoll` does:
/// skip leading ASCII whitespace, optional sign, then at least one digit.
/// Trailing garbage is ignored. Returns `None` if there are no digits or
/// the value overflows `i64`.
pub fn parse_leading_i64(bytes: &[u8]) -> Option<i64> {
    let mut i = 0usize;
    while i < bytes.len() && matches!(bytes[i], b' ' | b'\t' | b'\n' | b'\r' | 0x0B | 0x0C) {
        i += 1;
    }
    let mut neg = false;
    if i < bytes.len() && (bytes[i] == b'-' || bytes[i] == b'+') {
        neg = bytes[i] == b'-';
        i += 1;
    }
    if i >= bytes.len() || !bytes[i].is_ascii_digit() {
        return None;
    }
    let mut acc: i128 = 0;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        acc = acc * 10 + i64::from(bytes[i] - b'0') as i128;
        if acc > (i64::MAX as i128) + 1 {
            return None;
        }
        i += 1;
    }
    let v = if neg { -acc } else { acc };
    if v < i64::MIN as i128 || v > i64::MAX as i128 {
        return None;
    }
    Some(v as i64)
}

/// BE GUID for a numeric SteamID64.
pub fn beguid_from_steam_id(steam_id: i64) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut buf = [0u8; 10];
    buf[..2].copy_from_slice(b"BE");
    buf[2..].copy_from_slice(&steam_id.to_le_bytes());
    let digest = Md5::digest(buf);
    let mut out = String::with_capacity(32);
    for byte in digest.iter() {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0F) as usize] as char);
    }
    out
}

/// BE GUID for a textual SteamID. Unparsable input yields `"ERROR"` in all
/// paths (deliberate fix: the original text-input path injected the C++
/// exception text instead).
pub fn beguid_from_str(text: &[u8]) -> String {
    match parse_leading_i64(text) {
        Some(id) => beguid_from_steam_id(id),
        None => "ERROR".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Vectors cross-checked with Python hashlib:
    //   md5(b"BE" + struct.pack("<Q", steamid)).hexdigest()
    #[test]
    fn known_vectors() {
        assert_eq!(
            beguid_from_steam_id(76561197960287930),
            "a357f31c8335a5263e0d816e64445b6a"
        );
        assert_eq!(
            beguid_from_steam_id(76561198000000000),
            "edc48a4a45cdc3e925dc160020c42595"
        );
        assert_eq!(beguid_from_steam_id(0), "da8dca043e0af0ae31dfe3b5a11181ca");
        assert_eq!(beguid_from_steam_id(1), "ddc0ded9724e23cfd4b2082074c3ba68");
    }

    #[test]
    fn string_parsing() {
        assert_eq!(
            beguid_from_str(b"76561197960287930"),
            "a357f31c8335a5263e0d816e64445b6a"
        );
        assert_eq!(
            beguid_from_str(b"  76561197960287930 trailing"),
            "a357f31c8335a5263e0d816e64445b6a"
        );
        assert_eq!(beguid_from_str(b"notanumber"), "ERROR");
        assert_eq!(beguid_from_str(b""), "ERROR");
        assert_eq!(beguid_from_str(b"-"), "ERROR");
    }

    #[test]
    fn leading_parse() {
        assert_eq!(parse_leading_i64(b"42"), Some(42));
        assert_eq!(parse_leading_i64(b"-42x"), Some(-42));
        assert_eq!(parse_leading_i64(b"+7"), Some(7));
        assert_eq!(parse_leading_i64(b" 12"), Some(12));
        assert_eq!(parse_leading_i64(b"x12"), None);
        assert_eq!(parse_leading_i64(b""), None);
        assert_eq!(parse_leading_i64(b"99999999999999999999999"), None);
        assert_eq!(parse_leading_i64(b"-9223372036854775808"), Some(i64::MIN));
    }
}
