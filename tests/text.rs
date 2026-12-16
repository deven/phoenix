// -*- Rust -*-
//
// Phoenix CMC library: tests of the text module
//
// These are the test cases of the Text type from before it had a borrowed
// form.  They are kept as they were, but for this: where a part of a text
// was a &str, it is a &TextStr now, and so are the types written for it.
//
// Copyright 1992-2026 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

#![allow(clippy::approx_constant)] // 3.14 is only a number to parse here.

use bytestring::ByteString;
use phoenix_cmc::text::{Text, TextStr};
use std::collections::HashMap;
use std::sync::Arc;

#[test]
fn test_case_insensitive_equality() {
    let t1 = Text::new("Hello");
    let t2 = Text::new("HELLO");
    let t3 = Text::new("hello");

    assert_eq!(t1, t2);
    assert_eq!(t2, t3);
    assert_eq!(t1, t3);
}

#[test]
fn test_mixed_type_equality() {
    let text = Text::new("Hello");

    // Test all supported types with case-insensitive equality
    assert_eq!(text, "HELLO");
    assert_eq!(text, "hello");
    assert_eq!(text, String::from("HeLLo"));
    assert_eq!(text, Arc::from("hello"));

    // Test ByteString comparison (use Text == ByteString for case-insensitive comparison)
    assert_eq!(text, *ByteString::from("HELLO"));

    // Test symmetric equality
    assert_eq!("HELLO", text);
    assert_eq!(String::from("hello"), text);
    assert_eq!(Arc::from("HeLLo"), text);

    // Test that different content is not equal
    assert_ne!(text, "World");
    assert_ne!(text, String::from("Goodbye"));
}

#[test]
fn test_zero_copy_slicing() {
    let text = Text::new("Hello World");

    let hello = text.slice(0..5);
    let world = text.slice(6..11);

    assert_eq!(hello.as_str(), "Hello");
    assert_eq!(world.as_str(), "World");

    // Test that slices share the same underlying data
    let slice1 = text.slice(0..5);
    let slice2 = text.slice(0..5);
    assert_eq!(slice1, slice2);
}

#[test]
fn test_slice_methods() {
    let text = Text::new("Hello World");

    assert_eq!(text.slice_to(5).as_str(), "Hello");
    assert_eq!(text.slice_from(6).as_str(), "World");

    let (left, right) = text.split_at(6);
    assert_eq!(left.as_str(), "Hello ");
    assert_eq!(right.as_str(), "World");
}

#[test]
fn test_hash_consistency() {
    use std::collections::HashSet;

    let mut set = HashSet::new();
    set.insert(Text::new("Alice"));

    assert!(set.contains(&Text::new("ALICE")));
    assert!(set.contains(&Text::new("alice")));
    assert!(set.contains(&Text::new("AlIcE")));
}

#[test]
fn test_original_casing_preserved() {
    let t1 = Text::new("Hello World");
    let t2 = Text::new("HELLO WORLD");

    assert_eq!(t1, t2); // Equal when compared
    assert_eq!(t1.as_str(), "Hello World"); // But original casing preserved
    assert_eq!(t2.as_str(), "HELLO WORLD");
}

#[test]
fn test_concatenation() {
    let t1 = Text::new("Hello");
    let t2 = Text::new("World");
    let t3 = &t1 + &t2;

    assert_eq!(t3.as_str(), "HelloWorld");
}

#[test]
fn test_case_sensitive_comparison() {
    let t1 = Text::new("Hello");
    let t2 = Text::new("HELLO");

    assert_eq!(t1, t2); // Case-insensitive by default
    assert!(!t1.eq_exact("HELLO")); // Case-sensitive when needed
    assert!(t1.eq_exact("Hello"));
}

#[test]
fn test_borrow_for_hashmap() {
    let mut map = HashMap::new();
    map.insert(Text::new("Alice"), 42);

    // Case-insensitive lookup using Text keys
    assert_eq!(map.get(&Text::new("alice")), Some(&42));
    assert_eq!(map.get(&Text::new("ALICE")), Some(&42));
    assert_eq!(map.get(&Text::new("Alice")), Some(&42));
}

#[test]
fn test_string_patterns() {
    let text = Text::new("Hello World");

    assert!(text.starts_with("HELLO"));
    assert!(text.starts_with("hello"));
    assert!(text.ends_with("WORLD"));
    assert!(text.ends_with("world"));
    assert!(text.contains("LO WO"));
    assert!(text.contains("lo wo"));
}

#[test]
fn test_trim_operations() {
    let text = Text::new("  Hello World  ");

    let trimmed = text.trim();
    assert_eq!(trimmed.as_str(), "Hello World");

    let start_trimmed = text.trim_start();
    assert_eq!(start_trimmed.as_str(), "Hello World  ");

    let end_trimmed = text.trim_end();
    assert_eq!(end_trimmed.as_str(), "  Hello World");
}

#[test]
fn test_find_and_replace() {
    let text = Text::new("Hello World");

    assert_eq!(text.find("WORLD"), Some(6));
    assert_eq!(text.find("world"), Some(6));
    assert_eq!(text.find("xyz"), None);

    let replaced = text.replace("World", "Universe");
    assert_eq!(replaced.as_str(), "Hello Universe");

    let replaced_ci = text.replace_ignore_case("WORLD", "Universe");
    assert_eq!(replaced_ci.as_str(), "Hello Universe");
}

#[test]
fn test_conversions() {
    let text = Text::new("Hello");

    // Into String
    let s: String = text.clone().into();
    assert_eq!(s, "Hello");

    // Into ByteString
    let bs: ByteString = text.into();
    assert_eq!(bs, "Hello");
}

#[test]
fn test_bytestring_compatibility() {
    let bs = ByteString::from("Hello World");
    let text = Text::from(bs);

    assert_eq!(text.as_str(), "Hello World");
    assert_eq!(text, "Hello World");
    assert_eq!(text, "HELLO WORLD"); // Case-insensitive
    assert_eq!(text, String::from("hello world"));

    let bs2 = text.as_bytestring();
    assert_eq!(bs2, "Hello World");
    assert_eq!(*bs2, String::from("Hello World"));

    // Test Text vs ByteString equality (Text has case-insensitive PartialEq<str>)
    let text_hello = Text::new("HELLO WORLD");
    assert_eq!(text_hello, **bs2); // Text == str (case-insensitive via deref)
    // Note: as_str() comparison would be case-sensitive, demonstrating preserved casing
    assert_ne!(text_hello.as_str(), &**bs2); // Different cases
    assert_eq!(text_hello, &**bs2); // But equal case-insensitively
}

#[test]
fn test_slice_ref() {
    let text = Text::new("Hello World");
    let s = text.as_str();
    let hello_ref = &s[0..5]; // "Hello"

    let hello_slice = text.slice_ref(hello_ref);
    assert_eq!(hello_slice, "Hello");
    assert_eq!(hello_slice, "HELLO"); // Case-insensitive

    // Test that it shares the same underlying data
    let hello_direct = text.slice(0..5);
    assert_eq!(hello_slice, hello_direct);
}

#[test]
fn test_string_methods() {
    let text = Text::new("Hello,World,Test");

    // Test &str iterators
    let parts: Vec<&TextStr> = text.split(",").collect();
    assert_eq!(parts, vec!["Hello", "World", "Test"]);

    let (first, rest) = text.split_once(",").unwrap();
    assert_eq!(first, "Hello");
    assert_eq!(rest, "World,Test");

    // Test Text iterators with case-insensitive semantics
    let text_parts: Vec<Text> = text.split_text(",").collect();
    assert_eq!(text_parts.len(), 3);
    assert_eq!(text_parts[0], "HELLO"); // Case-insensitive
    assert_eq!(text_parts[1], "world");
    assert_eq!(text_parts[2], "TEST");
}

#[test]
fn test_lines_and_text_variants() {
    let text = Text::new("Line1\nLine2\nLine3");

    // Test &str lines
    let lines: Vec<&TextStr> = text.lines().collect();
    assert_eq!(lines, vec!["Line1", "Line2", "Line3"]);

    // Test Text lines with case-insensitive semantics
    let text_lines: Vec<Text> = text.lines_text().collect();
    assert_eq!(text_lines.len(), 3);
    assert_eq!(text_lines[0], "LINE1"); // Case-insensitive
    assert_eq!(text_lines[1], "line2");
    assert_eq!(text_lines[2], "LINE3");
}

#[test]
fn test_strip_operations() {
    let text = Text::new("Hello World");

    // Test strip prefix with zero-copy
    let stripped = text.strip_prefix("Hello ").unwrap();
    assert_eq!(stripped, "World");
    assert_eq!(stripped, "WORLD"); // Case-insensitive

    // Test strip suffix with zero-copy
    let stripped_suffix = text.strip_suffix(" World").unwrap();
    assert_eq!(stripped_suffix, "Hello");
    assert_eq!(stripped_suffix, "HELLO");

    // Test failed strips
    assert!(text.strip_prefix("Goodbye").is_none());
    assert!(text.strip_suffix("Universe").is_none());
}

#[test]
fn test_additional_methods() {
    let text = Text::new("Hello World 123");

    // Test get_text for safe slicing
    let hello = text.get_text(0..5).unwrap();
    assert_eq!(hello, "Hello");
    assert_eq!(hello, "HELLO");

    assert!(text.get_text(0..100).is_none()); // Out of bounds

    // Test parsing
    let number_text = Text::new("42");
    let num: i32 = number_text.parse().unwrap();
    assert_eq!(num, 42);

    // Test char_indices
    let indices: Vec<(usize, char)> = text.char_indices().take(3).collect();
    assert_eq!(indices, vec![(0, 'H'), (1, 'e'), (2, 'l')]);

    // Test match_indices
    let matches: Vec<(usize, &TextStr)> = text.match_indices("l").collect();
    assert_eq!(matches.len(), 3); // "Hello World" has 3 'l's
}

#[test]
fn test_slice_ref_pattern() {
    // Document the slice_ref pattern for custom iterators
    let text = Text::new("A,B,C,D");

    // Pattern: use &str iterator then map to Text with slice_ref
    let custom_parts: Vec<Text> = text.split(",").map(|s| text.slice_ref(s)).collect();

    assert_eq!(custom_parts.len(), 4);
    assert_eq!(custom_parts[0], "a"); // Case-insensitive
    assert_eq!(custom_parts[1], "B");
    assert_eq!(custom_parts[2], "c");
    assert_eq!(custom_parts[3], "D");
}

#[test]
fn test_default_and_empty() {
    let empty = Text::default();
    assert_eq!(empty.as_str(), "");
    assert!(empty.is_empty());
    assert_eq!(empty.len(), 0);

    let empty2 = Text::new("");
    assert_eq!(empty, empty2);
    assert_eq!(empty.chars().count(), 0);
}

#[test]
fn test_constructors() {
    // Test new()
    let t1 = Text::new("hello");
    assert_eq!(t1.as_str(), "hello");

    // Test from_arc
    let arc = Arc::from("world");
    let t2 = Text::from(arc);
    assert_eq!(t2.as_str(), "world");

    // Test from_bytestring
    let bs = ByteString::from("test");
    let t3 = Text::from_bytestring(bs);
    assert_eq!(t3.as_str(), "test");
}

#[test]
fn test_bytes_access() {
    let text = Text::new("Hello");

    // Test as_bytes
    let bytes_ref = text.as_bytes();
    assert_eq!(bytes_ref, "Hello".as_bytes());

    // Test into_bytes
    let bytes_owned = text.clone().into_bytes();
    assert_eq!(bytes_owned, "Hello".as_bytes());

    // Test as_bytestring
    let bs_ref = text.as_bytestring();
    assert_eq!(bs_ref, "Hello");

    // Test into_bytestring
    let bs_owned = text.into_bytestring();
    assert_eq!(bs_owned, "Hello");
}

#[test]
fn test_asref_implementations() {
    let text = Text::new("Hello");

    // AsRef<str>
    let s: &str = text.as_ref();
    assert_eq!(s, "Hello");

    // AsRef<[u8]>
    let bytes: &[u8] = text.as_ref();
    assert_eq!(bytes, b"Hello");

    // AsRef<ByteString>
    let bs: &ByteString = text.as_ref();
    assert_eq!(bs, "Hello");

    // AsRef<Bytes>
    use bytes::Bytes;
    let b: &Bytes = text.as_ref();
    assert_eq!(b, "Hello".as_bytes());
}

#[test]
fn test_case_methods() {
    let text = Text::new("Hello World");

    let lower = text.to_lowercase();
    assert_eq!(lower, "hello world");

    let upper = text.to_uppercase();
    assert_eq!(upper, "HELLO WORLD");

    // Original unchanged
    assert_eq!(text.as_str(), "Hello World");
}

#[test]
fn test_utility_methods() {
    let text = Text::new("Hello 123");

    // is_ascii
    assert!(text.is_ascii());
    let unicode = Text::new("Hello 🌍");
    assert!(!unicode.is_ascii());

    // repeat
    let repeated = Text::new("Hi").repeat(3);
    assert_eq!(repeated.as_str(), "HiHiHi");

    // bytes iterator
    let bytes: Vec<u8> = text.bytes().collect();
    assert_eq!(bytes, b"Hello 123".to_vec());

    // chars iterator
    let chars: Vec<char> = text.chars().collect();
    assert_eq!(chars, vec!['H', 'e', 'l', 'l', 'o', ' ', '1', '2', '3']);
}

#[test]
fn test_split_variants() {
    let text = Text::new("a::b::c::d");

    // rsplit
    let parts: Vec<&TextStr> = text.rsplit("::").collect();
    assert_eq!(parts, vec!["d", "c", "b", "a"]);

    // splitn
    let parts: Vec<&TextStr> = text.splitn(2, "::").collect();
    assert_eq!(parts, vec!["a", "b::c::d"]);

    // rsplitn
    let parts: Vec<&TextStr> = text.rsplitn(2, "::").collect();
    assert_eq!(parts, vec!["d", "a::b::c"]);

    // rsplit_once
    let (left, right) = text.rsplit_once("::").unwrap();
    assert_eq!(left, "a::b::c");
    assert_eq!(right, "d");
}

#[test]
fn test_match_indices_variants() {
    let text = Text::new("Hello World Hello");

    // match_indices
    let matches: Vec<(usize, &TextStr)> = text.match_indices("Hello").collect();
    assert_eq!(matches, vec![(0, TextStr::new("Hello")), (12, TextStr::new("Hello"))]);

    // rmatch_indices
    let rmatches: Vec<(usize, &TextStr)> = text.rmatch_indices("Hello").collect();
    assert_eq!(rmatches, vec![(12, TextStr::new("Hello")), (0, TextStr::new("Hello"))]);
}

#[test]
fn test_safe_access() {
    let text = Text::new("Hello");

    // get - valid range
    assert_eq!(text.get(0..3), Some(TextStr::new("Hel")));
    // get - invalid range
    assert_eq!(text.get(0..10), None);

    // get_text - valid range
    let slice = text.get_text(1..4).unwrap();
    assert_eq!(slice, "ell");
    assert_eq!(slice, "ELL"); // Case-insensitive
    // get_text - invalid range
    assert!(text.get_text(0..10).is_none());
}

#[test]
fn test_empty_and_edge_cases() {
    let empty = Text::new("");

    // starts_with/ends_with with empty pattern
    assert!(empty.starts_with(""));
    assert!(empty.ends_with(""));
    assert!(Text::new("hello").starts_with(""));
    assert!(Text::new("hello").ends_with(""));

    // contains with empty pattern
    assert!(empty.contains(""));
    assert!(Text::new("hello").contains(""));

    // find with empty pattern
    assert_eq!(empty.find(""), Some(0));
    assert_eq!(Text::new("hello").find(""), Some(0));

    // trim of already trimmed
    let trimmed = Text::new("hello");
    let result = trimmed.trim();
    assert_eq!(result.as_str(), "hello");

    // split_at at boundaries
    let text = Text::new("abc");
    let (left, right) = text.split_at(0);
    assert_eq!(left.as_str(), "");
    assert_eq!(right.as_str(), "abc");

    let (left, right) = text.split_at(3);
    assert_eq!(left.as_str(), "abc");
    assert_eq!(right.as_str(), "");
}

#[test]
fn test_unicode_handling() {
    let text = Text::new("Hello 🌍 World");

    // Basic operations work with Unicode
    assert_eq!(text.len(), 16); // bytes, not chars (🌍 is 4 bytes)
    assert!(!text.is_ascii());

    // Case operations
    assert!(text.starts_with("hello"));
    assert!(text.ends_with("WORLD"));
    assert!(text.contains("🌍"));

    // Slicing respects UTF-8 boundaries
    let hello = text.slice_to(5);
    assert_eq!(hello.as_str(), "Hello");
}

#[test]
fn test_all_add_operators() {
    let t1 = Text::new("Hello");
    let t2 = Text::new(" World");
    let s = String::from(" Rust");

    // &Text + &Text
    let result1 = &t1 + &t2;
    assert_eq!(result1.as_str(), "Hello World");

    // &Text + &str
    let result2 = &t1 + " World";
    assert_eq!(result2.as_str(), "Hello World");

    // &str + &Text
    let result3 = "Hello" + &t2;
    assert_eq!(result3.as_str(), "Hello World");

    // Text + Text (owned)
    let result4 = t1.clone() + t2.clone();
    assert_eq!(result4.as_str(), "Hello World");

    // Text + String
    let result5 = t1.clone() + s.clone();
    assert_eq!(result5.as_str(), "Hello Rust");

    // String + Text
    let result6 = s.as_str() + t1;
    assert_eq!(result6.as_str(), " RustHello");
}

#[test]
fn test_all_from_into_conversions() {
    // From implementations
    let text1 = Text::from("hello");
    let text2 = Text::from(String::from("world"));
    let text3 = Text::from(Arc::from("test"));
    let text4 = Text::from(ByteString::from("data"));

    assert_eq!(text1, "hello");
    assert_eq!(text2, "world");
    assert_eq!(text3, "test");
    assert_eq!(text4, "data");

    // Into implementations
    let text = Text::new("example");
    let string: String = text.clone().into();
    let bytestring: ByteString = text.into();

    assert_eq!(string, "example");
    assert_eq!(bytestring, "example");
}

#[test]
fn test_all_partial_eq_implementations() {
    let text = Text::new("Hello");

    // Test all PartialEq implementations both ways

    // Text == Text
    assert_eq!(text, Text::new("HELLO"));

    // Text == &str / &str == Text
    assert_eq!(text, "HELLO");
    assert_eq!("hello", text);

    // Text == str / str == Text
    assert_eq!(text, *"HELLO");
    assert_eq!(*"hello", text);

    // Text == String / String == Text
    assert_eq!(text, String::from("HELLO"));
    assert_eq!(String::from("hello"), text);

    // Text == Arc<str> / Arc<str> == Text
    assert_eq!(text, Arc::from("HELLO"));
    assert_eq!(Arc::from("hello"), text);
}

#[test]
fn test_deref_functionality() {
    let text = Text::new("Hello World");

    // Direct method calls via Deref
    assert_eq!(text.len(), 11);
    assert!(text.starts_with("Hello"));
    assert!(text.contains("World"));

    // Can use as &str
    let s: &str = &text;
    assert_eq!(s, "Hello World");

    // Works in functions expecting &str
    fn takes_str(s: &str) -> usize {
        s.len()
    }
    assert_eq!(takes_str(&text), 11);
}

#[test]
fn test_split_whitespace() {
    let text = Text::new("  hello   world  test  ");

    let parts: Vec<&TextStr> = text.split_whitespace().collect();
    assert_eq!(parts, vec!["hello", "world", "test"]);
}

#[test]
fn test_display_trait() {
    let text = Text::new("Hello World");
    assert_eq!(format!("{}", text), "Hello World");
    assert_eq!(format!("{:>15}", text), "    Hello World");
}

#[test]
fn test_debug_trait() {
    let text = Text::new("Hello");
    let debug_str = format!("{:?}", text);
    assert!(debug_str.contains("Hello"));
}

#[test]
fn test_ord_traits() {
    let t1 = Text::new("apple");
    let t2 = Text::new("BANANA");
    let t3 = Text::new("cherry");

    // Test ordering (should be case-insensitive)
    assert!(t1 < t2);
    assert!(t2 < t3);
    assert!(t1 < t3);

    // Test with same content different case
    let t4 = Text::new("APPLE");
    assert_eq!(t1.cmp(&t4), std::cmp::Ordering::Equal);
}

#[test]
fn test_parsing() {
    // Test successful parsing
    let text = Text::new("42");
    let num: i32 = text.parse().unwrap();
    assert_eq!(num, 42);

    let text = Text::new("3.14");
    let float: f32 = text.parse().unwrap();
    assert!((float - 3.14).abs() < f32::EPSILON);

    // Test failed parsing
    let text = Text::new("not a number");
    let result: Result<i32, _> = text.parse();
    assert!(result.is_err());
}

#[test]
#[should_panic]
fn test_slice_ref_panic() {
    let text = Text::new("Hello World");
    let unrelated = "Not a substring";
    // This should panic because unrelated is not a substring of text
    text.slice_ref(unrelated);
}

#[test]
fn test_concat_method() {
    let t1 = Text::new("Hello");
    let t2 = Text::new(" World");
    let result = Text::concat(&t1, &t2);
    assert_eq!(result.as_str(), "Hello World");
}
