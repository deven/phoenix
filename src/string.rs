// -*- Rust -*-
//
// String support functions.
//
// Copyright 1992-2026 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

// The C++ String class is replaced by the standard String type.  The server
// speaks ISO Latin-1 on the wire, so every character in a string is in the
// range U+0000 to U+00FF and corresponds to exactly one byte of the original
// data.  The conversions are done at the edges: when reading from or writing
// to a connection or a file.
//
// The other functions are for what the standard library does differently.

use std::io;

// Is this whitespace?  (Only in ASCII, and with the vertical tab, which char::is_ascii_whitespace() leaves out.)
pub fn isspace(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\x0b' | '\x0c' | '\r')
}

// Parse a leading integer like sscanf("%d"), returning None if there isn't one.
pub fn scan_int(s: &str) -> Option<i32> {
    let mut chars = s.chars().skip_while(|&c| isspace(c)).peekable();
    let negative = match chars.peek() {
        Some('-') => {
            chars.next();
            true
        }
        Some('+') => {
            chars.next();
            false
        }
        _ => false,
    };
    let mut value: i64 = 0;
    let mut digits = 0;
    for c in chars.take_while(char::is_ascii_digit) {
        value = value.saturating_mul(10).saturating_add(c as i64 - '0' as i64);
        digits += 1;
    }
    if digits == 0 {
        return None;
    }
    Some(if negative { value.saturating_neg() } else { value } as i32)
}

// Encode a string as ISO Latin-1 bytes.
pub fn latin1(s: &str) -> Vec<u8> {
    s.chars().map(|c| c as u8).collect()
}

// Decode ISO Latin-1 bytes as a string.
pub fn from_latin1(bytes: &[u8]) -> String {
    bytes.iter().map(|&byte| byte as char).collect()
}

// Get the system error message for an I/O error, like strerror(errno).
pub fn strerror(err: &io::Error) -> String {
    let msg = err.to_string();
    match msg.find(" (os error ") {
        Some(pos) => msg[..pos].to_string(),
        None => msg,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_scan_int() {
        assert_eq!(scan_int("42"), Some(42));
        assert_eq!(scan_int("  -17abc"), Some(-17));
        assert_eq!(scan_int("+5"), Some(5));
        assert_eq!(scan_int("abc"), None);
        assert_eq!(scan_int(""), None);
        assert_eq!(scan_int(" 30 seconds"), Some(30));
    }

    #[test]
    fn test_latin1() {
        let s = from_latin1(&[b'a', 0xe9, 0xff, 0x80]);
        assert_eq!(s, "a\u{e9}\u{ff}\u{80}");
        assert_eq!(latin1(&s), vec![b'a', 0xe9, 0xff, 0x80]);
    }

    #[test]
    fn test_strerror() {
        assert_eq!(strerror(&io::Error::from_raw_os_error(2)), "No such file or directory");
    }
}
