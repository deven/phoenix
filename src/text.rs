// -*- Rust -*-
//
// Case-insensitive text type.
//
// Copyright 1992-2021 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

use std::borrow::Borrow;
use std::cmp::Ordering;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::ops::{Add, Deref};
use std::sync::{Arc, LazyLock};
use unicase::UniCase;

/// A case-insensitive, reference-counted string type.
///
/// `Text` provides efficient string sharing with case-insensitive comparison
/// and hashing. Perfect for user names, channel names, and other human-facing
/// text in chat systems.
///
/// # Examples
/// ```
/// use phoenix_cmc::text::Text;
///
/// let name1 = Text::new("Alice");
/// let name2 = Text::new("ALICE");
/// assert_eq!(name1, name2);  // Case-insensitive comparison
///
/// // Original casing is preserved
/// assert_eq!(name1.as_str(), "Alice");
/// assert_eq!(name2.as_str(), "ALICE");
/// ```
#[derive(Debug, Clone, Eq, Ord, PartialOrd)]
#[repr(transparent)]
pub struct Text(UniCase<Arc<str>>);

static EMPTY_TEXT: LazyLock<Text> = LazyLock::new(|| Text(UniCase::new(Arc::<str>::from(""))));

impl Text {
    /// Creates a new `Text` from any string-like type.
    pub fn new(s: impl AsRef<str>) -> Self {
        Self(UniCase::new(Arc::from(s.as_ref())))
    }

    /// Creates a `Text` from an existing `Arc<str>`.
    pub fn from_arc(arc: Arc<str>) -> Self {
        Self(UniCase::new(arc))
    }

    /// Returns the underlying string slice with original casing.
    pub fn as_str(&self) -> &str {
        self.0.as_ref()
    }

    /// Returns the length of the string in bytes.
    pub fn len(&self) -> usize {
        self.as_str().len()
    }

    /// Returns true if the string is empty.
    pub fn is_empty(&self) -> bool {
        self.as_str().is_empty()
    }

    /// Creates a lowercase version as a new `String`.
    pub fn to_lowercase(&self) -> String {
        self.as_str().to_lowercase()
    }

    /// Creates an uppercase version as a new `String`.
    pub fn to_uppercase(&self) -> String {
        self.as_str().to_uppercase()
    }

    /// Concatenates two `Text` values into a new `Text`.
    pub fn concat(left: &Text, right: &Text) -> Self {
        let mut s = String::with_capacity(left.len() + right.len());
        s.push_str(left.as_str());
        s.push_str(right.as_str());
        Text::new(s)
    }

    /// Checks if this text starts with the given pattern (case-insensitive).
    pub fn starts_with(&self, pat: &str) -> bool {
        let s = self.as_str();

        pat.is_empty() || s.len() >= pat.len() && s.is_char_boundary(pat.len()) && UniCase::new(&s[..pat.len()]) == UniCase::new(pat)
    }

    /// Checks if this text ends with the given pattern (case-insensitive).
    pub fn ends_with(&self, pat: &str) -> bool {
        let s = self.as_str();

        pat.is_empty() || s.len() >= pat.len() && s.is_char_boundary(s.len() - pat.len()) && UniCase::new(&s[s.len() - pat.len()..]) == UniCase::new(pat)
    }

    /// Checks if this text contains the given pattern (case-insensitive).
    pub fn contains(&self, pat: &str) -> bool {
        pat.is_empty() || self.to_lowercase().contains(&pat.to_lowercase())
    }

    /// Remove a prefix, if this text starts with it (case-insensitive).
    pub fn trim_prefix(&self, prefix: &str) -> Self {
        if self.starts_with(prefix) { Text::new(&self.as_str()[prefix.len()..]) } else { self.clone() }
    }

    /// Remove a suffix, if this text ends with it (case-insensitive).
    pub fn trim_suffix(&self, suffix: &str) -> Self {
        if self.ends_with(suffix) { Text::new(&self.as_str()[..self.len() - suffix.len()]) } else { self.clone() }
    }

    /// Returns a clone of the underlying `Arc<str>`.
    pub fn as_arc(&self) -> Arc<str> {
        Arc::clone(&*self.0)
    }

    /// Extracts the underlying `Arc<str>`, consuming the `Text`.
    pub fn into_arc(self) -> Arc<str> {
        self.0.into_inner()
    }

    /// Case-sensitive equality check.
    ///
    /// Use this when you need exact matching instead of the default
    /// case-insensitive comparison.
    pub fn eq_exact(&self, other: &str) -> bool {
        self.as_str() == other
    }
}

// Default implementation
impl Default for Text {
    fn default() -> Self {
        EMPTY_TEXT.clone()
    }
}

// Deref to str for convenience
impl Deref for Text {
    type Target = str;

    fn deref(&self) -> &Self::Target {
        self.as_str()
    }
}

// Display implementation
impl fmt::Display for Text {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Format as a str, so that width and precision are honored.
        (**self).fmt(f)
    }
}

// AsRef implementations
impl AsRef<str> for Text {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl AsRef<[u8]> for Text {
    fn as_ref(&self) -> &[u8] {
        self.as_str().as_bytes()
    }
}

// Borrow implementation for HashMap lookups.  Text borrows as TextStr, which
// hashes and compares the way Text does.  It must not borrow as str, which
// doesn't: a map keyed by Text could then be searched with a &str, and would
// never find anything.
impl Borrow<TextStr> for Text {
    fn borrow(&self) -> &TextStr {
        TextStr::new(self.as_str())
    }
}

impl AsRef<TextStr> for Text {
    fn as_ref(&self) -> &TextStr {
        TextStr::new(self.as_str())
    }
}

// PartialEq implementations - all case-insensitive
impl PartialEq for Text {
    fn eq(&self, other: &Self) -> bool {
        self.0 == other.0
    }
}

// Text == &str
impl<'a> PartialEq<&'a str> for Text {
    fn eq(&self, other: &&'a str) -> bool {
        self.0 == UniCase::new(*other)
    }
}

// &str == Text
impl PartialEq<Text> for &str {
    fn eq(&self, other: &Text) -> bool {
        UniCase::new(*self) == other.0
    }
}

// Text == String
impl PartialEq<String> for Text {
    fn eq(&self, other: &String) -> bool {
        self.0 == UniCase::new(other.as_str())
    }
}

// String == Text
impl PartialEq<Text> for String {
    fn eq(&self, other: &Text) -> bool {
        UniCase::new(self.as_str()) == other.0
    }
}

// Text == Arc<str>
impl PartialEq<Arc<str>> for Text {
    fn eq(&self, other: &Arc<str>) -> bool {
        self.0 == UniCase::new(&**other)
    }
}

// Arc<str> == Text
impl PartialEq<Text> for Arc<str> {
    fn eq(&self, other: &Text) -> bool {
        UniCase::new(&**self) == other.0
    }
}

// Hash implementation - case-insensitive
impl Hash for Text {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.0.hash(state);
    }
}

impl<'a> From<&'a str> for Text {
    fn from(s: &'a str) -> Self {
        Text::new(s)
    }
}

impl From<String> for Text {
    fn from(s: String) -> Self {
        Text::new(s)
    }
}

impl From<Arc<str>> for Text {
    fn from(s: Arc<str>) -> Self {
        Text::from_arc(s)
    }
}

// Into conversions
impl From<Text> for String {
    fn from(text: Text) -> Self {
        text.as_str().to_string()
    }
}

impl From<Text> for Arc<str> {
    fn from(text: Text) -> Self {
        text.into_arc()
    }
}

// Addition operator for concatenation
impl Add<&Text> for &Text {
    type Output = Text;

    fn add(self, rhs: &Text) -> Text {
        Text::concat(self, rhs)
    }
}

impl Add<&str> for &Text {
    type Output = Text;

    fn add(self, rhs: &str) -> Text {
        let mut s = String::with_capacity(self.len() + rhs.len());
        s.push_str(self.as_str());
        s.push_str(rhs);
        Text::new(s)
    }
}

impl Add<&Text> for &str {
    type Output = Text;

    fn add(self, rhs: &Text) -> Text {
        let mut s = String::with_capacity(self.len() + rhs.len());
        s.push_str(self);
        s.push_str(rhs.as_str());
        Text::new(s)
    }
}

/// A borrowed, case-insensitive string slice.
///
/// `TextStr` is to `Text` what `str` is to `String`: a `&TextStr` is a `&str`
/// which compares and hashes without regard to case, exactly as `Text` does.
/// It can be made from any string without copying it, so a map or set keyed by
/// `Text` can be searched with a borrowed string.
///
/// # Examples
/// ```
/// use phoenix_cmc::text::{Text, TextStr};
/// use std::collections::HashMap;
///
/// let mut map = HashMap::new();
/// map.insert(Text::new("Alice"), 42);
///
/// assert_eq!(map.get(TextStr::new("ALICE")), Some(&42));
/// ```
///
/// A plain `&str` is not accepted, since it would be hashed with regard to
/// case and never be found:
/// ```compile_fail
/// use phoenix_cmc::text::Text;
/// use std::collections::HashMap;
///
/// let mut map = HashMap::new();
/// map.insert(Text::new("Alice"), 42);
///
/// map.get("alice");
/// ```
#[repr(transparent)]
pub struct TextStr(str);

impl TextStr {
    /// Borrow a string as a `TextStr`.
    pub fn new<S: AsRef<str> + ?Sized>(s: &S) -> &TextStr {
        let s: &str = s.as_ref();
        // SAFETY: TextStr is a transparent wrapper around str, so a pointer
        // to one is a valid pointer to the other, with the same lifetime.
        unsafe { &*(s as *const str as *const TextStr) }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    // The same case-insensitive view of the string which Text holds.
    fn unicase(&self) -> UniCase<&str> {
        UniCase::new(&self.0)
    }
}

impl Deref for TextStr {
    type Target = str;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl fmt::Debug for TextStr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl fmt::Display for TextStr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl AsRef<str> for TextStr {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl AsRef<TextStr> for TextStr {
    fn as_ref(&self) -> &TextStr {
        self
    }
}

impl AsRef<TextStr> for str {
    fn as_ref(&self) -> &TextStr {
        TextStr::new(self)
    }
}

impl AsRef<TextStr> for String {
    fn as_ref(&self) -> &TextStr {
        TextStr::new(self)
    }
}

impl ToOwned for TextStr {
    type Owned = Text;

    fn to_owned(&self) -> Text {
        Text::new(&self.0)
    }
}

// TextStr must compare, order and hash exactly as Text does.
impl PartialEq for TextStr {
    fn eq(&self, other: &Self) -> bool {
        self.unicase() == other.unicase()
    }
}

impl Eq for TextStr {}

impl PartialOrd for TextStr {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for TextStr {
    fn cmp(&self, other: &Self) -> Ordering {
        self.unicase().cmp(&other.unicase())
    }
}

impl Hash for TextStr {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.unicase().hash(state);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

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

        assert_eq!(text, "HELLO");
        assert_eq!(text, "hello");
        assert_eq!(text, String::from("HeLLo"));
        assert_eq!(text, Arc::from("hello"));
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

    fn hash_of<T: Hash + ?Sized>(value: &T) -> u64 {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        value.hash(&mut hasher);
        hasher.finish()
    }

    #[test]
    fn test_textstr_agrees_with_text() {
        // TextStr must compare, order and hash as Text does, or lookups fail.
        let words = ["Alice", "ALICE", "alice", "Bob", "", "\u{c9}cole", "\u{e9}COLE", "Stra\u{df}e", "STRASSE", "zebra", "Zebra2"];

        for a in words {
            assert_eq!(hash_of(&Text::new(a)), hash_of(TextStr::new(a)), "hash of {a:?}");

            for b in words {
                assert_eq!(Text::new(a) == Text::new(b), TextStr::new(a) == TextStr::new(b), "{a:?} == {b:?}");
                assert_eq!(Text::new(a).cmp(&Text::new(b)), TextStr::new(a).cmp(TextStr::new(b)), "{a:?} cmp {b:?}");
            }
        }
    }

    #[test]
    fn test_textstr_lookup() {
        use std::collections::{BTreeMap, HashSet};

        let mut map = HashMap::new();
        map.insert(Text::new("Alice"), 42);
        map.insert(Text::new("\u{c9}ric"), 7);

        // Look up with a borrowed string, without making a Text.
        assert_eq!(map.get(TextStr::new("alice")), Some(&42));
        assert_eq!(map.get(TextStr::new("ALICE")), Some(&42));
        assert_eq!(map.get(TextStr::new("\u{e9}RIC")), Some(&7));
        assert_eq!(map.get(TextStr::new("bob")), None);
        assert_eq!(map.get(TextStr::new(&String::from("aLiCe"))), Some(&42));
        assert!(map.contains_key(TextStr::new("alice")));
        assert_eq!(map.remove(TextStr::new("ALICE")), Some(42));

        let mut ordered = BTreeMap::new();
        ordered.insert(Text::new("Alice"), 42);
        assert_eq!(ordered.get(TextStr::new("aLICE")), Some(&42));

        let mut set = HashSet::new();
        set.insert(Text::new("Alice"));
        assert!(set.contains(TextStr::new("ALICE")));
    }

    #[test]
    fn test_textstr_as_ref() {
        // A function can take any kind of string as a key.
        fn find(map: &HashMap<Text, i32>, key: impl AsRef<TextStr>) -> Option<i32> {
            map.get(key.as_ref()).copied()
        }

        let mut map = HashMap::new();
        map.insert(Text::new("Alice"), 42);

        assert_eq!(find(&map, "ALICE"), Some(42));
        assert_eq!(find(&map, String::from("alice")), Some(42));
        assert_eq!(find(&map, Text::new("aLiCe")), Some(42));
        let key = Text::new("aLiCe");
        assert_eq!(find(&map, &key), Some(42));
        assert_eq!(find(&map, TextStr::new("alice")), Some(42));
        assert_eq!(find(&map, "bob"), None);
    }

    #[test]
    fn test_textstr_conversions() {
        let text = Text::new("Hello");
        let borrowed: &TextStr = text.as_ref();

        assert_eq!(borrowed.as_str(), "Hello");
        assert_eq!(borrowed.len(), 5); // derefs to str
        assert_eq!(format!("{borrowed:>7}|"), "  Hello|");
        assert!(borrowed.to_owned().eq_exact("Hello"));
        assert!(borrowed == TextStr::new("HELLO"));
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
    fn test_trim_prefix_and_suffix() {
        let text = Text::new("Hello World");

        assert!(text.trim_prefix("HELLO ").eq_exact("World"));
        assert!(text.trim_prefix("World").eq_exact("Hello World"));
        assert!(text.trim_suffix(" world").eq_exact("Hello"));
        assert!(text.trim_suffix("Hello").eq_exact("Hello World"));
        assert!(text.trim_prefix("").eq_exact("Hello World"));
        assert!(text.trim_prefix("Hello World").is_empty());
    }

    #[test]
    fn test_display_width_and_precision() {
        let text = Text::new("Hello World");

        assert_eq!(format!("{text}"), "Hello World");
        assert_eq!(format!("{text:<15}|"), "Hello World    |");
        assert_eq!(format!("{text:>15}|"), "    Hello World|");
        assert_eq!(format!("{text:<8.5}|"), "Hello   |");
    }

    #[test]
    fn test_conversions() {
        let text = Text::new("Hello");

        // Into String
        let s: String = text.clone().into();
        assert_eq!(s, "Hello");

        // Into Arc<str>
        let arc: Arc<str> = text.into();
        assert_eq!(&*arc, "Hello");
    }
}
