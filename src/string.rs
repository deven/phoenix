// -*- Rust -*-
//
// String support functions.
//
// Copyright 1992-2021 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

// The C++ String class is replaced by the standard String type.  The server
// speaks ISO Latin-1 on the wire, so every character in a string is in the
// range U+0000 to U+00FF and corresponds to exactly one byte of the original
// data.  The conversions are done at the edges: when reading from or writing
// to a connection or a file.
//
// The functions here stand in for the C library functions used by the C++
// code, which were always called in the "C" locale. (ASCII only)

use std::io;

pub fn isspace(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\x0b' | '\x0c' | '\r')
}

pub fn isalpha(c: char) -> bool {
    c.is_ascii_alphabetic()
}

pub fn isdigit(c: char) -> bool {
    c.is_ascii_digit()
}

pub fn isupper(c: char) -> bool {
    c.is_ascii_uppercase()
}

pub fn islower(c: char) -> bool {
    c.is_ascii_lowercase()
}

// Length of a string in characters. (String::length())
pub fn length(s: &str) -> usize {
    s.chars().count()
}

// Parse a leading integer like atoi(), ignoring any trailing garbage.
pub fn atoi(s: &str) -> i32 {
    scan_int(s).unwrap_or(0)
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
    for c in chars.take_while(|&c| isdigit(c)) {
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
    fn test_atoi() {
        assert_eq!(atoi("42"), 42);
        assert_eq!(atoi("  -17abc"), -17);
        assert_eq!(atoi("+5"), 5);
        assert_eq!(atoi("abc"), 0);
        assert_eq!(atoi(""), 0);
        assert_eq!(scan_int("x"), None);
        assert_eq!(scan_int(" 30 seconds"), Some(30));
    }

    #[test]
    fn test_latin1() {
        let s = from_latin1(&[b'a', 0xe9, 0xff, 0x80]);
        assert_eq!(s, "a\u{e9}\u{ff}\u{80}");
        assert_eq!(length(&s), 4);
        assert_eq!(latin1(&s), vec![b'a', 0xe9, 0xff, 0x80]);
    }

    #[test]
    fn test_strerror() {
        assert_eq!(strerror(&io::Error::from_raw_os_error(2)), "No such file or directory");
    }
}
