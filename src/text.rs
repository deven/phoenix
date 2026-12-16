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
use std::ops::{Add, Deref, Index, Range};
use std::slice::SliceIndex;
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
#[derive(Clone, Eq, Ord, PartialOrd)]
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

    /// Concatenates two `Text` values into a new `Text`.
    pub fn concat(left: &Text, right: &Text) -> Self {
        let mut s = String::with_capacity(left.len() + right.len());
        s.push_str(left.as_str());
        s.push_str(right.as_str());
        Text::new(s)
    }

    /// Returns a clone of the underlying `Arc<str>`.
    pub fn as_arc(&self) -> Arc<str> {
        Arc::clone(&*self.0)
    }

    /// Extracts the underlying `Arc<str>`, consuming the `Text`.
    pub fn into_arc(self) -> Arc<str> {
        self.0.into_inner()
    }
}

// Default implementation
impl Default for Text {
    fn default() -> Self {
        EMPTY_TEXT.clone()
    }
}

// Text derefs to TextStr, which derefs to str, as String derefs to str and
// PathBuf to Path.  The methods which ignore case are those of TextStr, so
// they work on borrowed text too; the rest are those of str.
impl Deref for Text {
    type Target = TextStr;

    fn deref(&self) -> &Self::Target {
        TextStr::new(self.as_str())
    }
}

// Debug implementation
impl fmt::Debug for Text {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Format as a str, in quotes.
        self.as_str().fmt(f)
    }
}

// Display implementation
impl fmt::Display for Text {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Format as a str, so that width and precision are honored.
        self.as_str().fmt(f)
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

// Fold the case of a string by the Unicode rules, as Text does to compare.
fn fold_case(s: &str) -> String {
    UniCase::new(s).to_folded_case()
}

// A string with its case folded, which remembers where each character of the
// original went, so that a match in the folded string can be found in the
// original.  (Folding can change the length: "\u{df}" folds to "ss".)
struct Folded {
    text: String,                // The folded string.
    bounds: Vec<(usize, usize)>, // Each character boundary: (in folded, in original).
}

impl Folded {
    fn new(s: &str) -> Self {
        let mut text = String::with_capacity(s.len());
        let mut bounds = Vec::with_capacity(s.len() + 1);
        let mut buf = [0; 4];

        for (pos, c) in s.char_indices() {
            bounds.push((text.len(), pos));
            if c.is_ascii() {
                text.push(c.to_ascii_lowercase());
            } else {
                text.push_str(&fold_case(c.encode_utf8(&mut buf)));
            }
        }
        bounds.push((text.len(), s.len()));
        Folded { text, bounds }
    }

    // Map a position in the folded string to the original, if it is at a
    // character boundary of the original.
    fn original(&self, folded: usize) -> Option<usize> {
        let index = self.bounds.binary_search_by_key(&folded, |&(folded, _)| folded).ok()?;
        Some(self.bounds[index].1)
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

    // All matches of a pattern in this text, ignoring case, as ranges of
    // this text: from the left, not overlapping.  (An empty pattern matches
    // at every character boundary, as it does for str.)
    fn match_ranges(&self, pat: &str) -> Vec<Range<usize>> {
        let folded = Folded::new(&self.0);
        let pat = fold_case(pat);
        let mut ranges = Vec::new();

        if pat.is_empty() {
            return folded.bounds.iter().map(|&(_, pos)| pos..pos).collect();
        }

        let mut from = 0;
        while let Some(found) = folded.text[from..].find(&pat) {
            let start = from + found;
            let end = start + pat.len();
            if let (Some(a), Some(b)) = (folded.original(start), folded.original(end)) {
                ranges.push(a..b);
                from = end;
            } else {
                // Not on character boundaries of this text; look further on.
                from = start + folded.text[start..].chars().next().map_or(1, char::len_utf8);
            }
        }
        ranges
    }

    // All matches of a pattern in this text, ignoring case, as ranges of
    // this text: from the right, not overlapping.
    fn rmatch_ranges(&self, pat: &str) -> Vec<Range<usize>> {
        let folded = Folded::new(&self.0);
        let pat = fold_case(pat);
        let mut ranges = Vec::new();

        if pat.is_empty() {
            return folded.bounds.iter().rev().map(|&(_, pos)| pos..pos).collect();
        }

        let mut to = folded.text.len();
        while let Some(start) = folded.text[..to].rfind(&pat) {
            let end = start + pat.len();
            if let (Some(a), Some(b)) = (folded.original(start), folded.original(end)) {
                ranges.push(a..b);
                to = start;
            } else {
                // Not on character boundaries of this text; look further back.
                to = end - folded.text[..end].chars().next_back().map_or(1, char::len_utf8);
            }
        }
        ranges
    }

    // The length of a pattern at the start of this text, ignoring case.
    fn prefix_len(&self, pat: &str) -> Option<usize> {
        let folded = Folded::new(&self.0);
        let pat = fold_case(pat);

        if folded.text.starts_with(&pat) { folded.original(pat.len()) } else { None }
    }

    // The position of a pattern at the end of this text, ignoring case.
    fn suffix_start(&self, pat: &str) -> Option<usize> {
        let folded = Folded::new(&self.0);
        let pat = fold_case(pat);

        if folded.text.ends_with(&pat) { folded.original(folded.text.len() - pat.len()) } else { None }
    }

    // The pieces of this text between matches, in the order of the matches.
    fn pieces<'a>(&'a self, ranges: Vec<Range<usize>>, reverse: bool) -> impl Iterator<Item = &'a TextStr> + use<'a> {
        let mut rest = 0..self.len();
        let mut ranges = ranges.into_iter();
        let mut done = false;

        std::iter::from_fn(move || {
            if done {
                return None;
            }
            let piece = match ranges.next() {
                Some(found) if reverse => {
                    let piece = found.end..rest.end;
                    rest.end = found.start;
                    piece
                }
                Some(found) => {
                    let piece = rest.start..found.start;
                    rest.start = found.end;
                    piece
                }
                None => {
                    done = true;
                    rest.clone()
                }
            };
            Some(&self[piece])
        })
    }

    /// Checks if this text contains the given pattern (case-insensitive).
    pub fn contains(&self, pat: &str) -> bool {
        self.find(pat).is_some()
    }

    /// Checks if this text starts with the given pattern (case-insensitive).
    pub fn starts_with(&self, pat: &str) -> bool {
        self.prefix_len(pat).is_some()
    }

    /// Checks if this text ends with the given pattern (case-insensitive).
    pub fn ends_with(&self, pat: &str) -> bool {
        self.suffix_start(pat).is_some()
    }

    /// Finds the byte index of the first match of a pattern (case-insensitive).
    pub fn find(&self, pat: &str) -> Option<usize> {
        self.match_ranges(pat).first().map(|found| found.start)
    }

    /// Finds the byte index of the last match of a pattern (case-insensitive).
    pub fn rfind(&self, pat: &str) -> Option<usize> {
        self.rmatch_ranges(pat).first().map(|found| found.start)
    }

    /// Splits this text by a pattern (case-insensitive).
    pub fn split<'a>(&'a self, pat: &str) -> impl Iterator<Item = &'a TextStr> + use<'a> {
        self.pieces(self.match_ranges(pat), false)
    }

    /// Splits this text by a pattern, leaving each match at the end of its
    /// piece (case-insensitive).
    pub fn split_inclusive<'a>(&'a self, pat: &str) -> impl Iterator<Item = &'a TextStr> + use<'a> {
        let mut pieces = Vec::new();
        let mut start = 0;

        for found in self.match_ranges(pat) {
            pieces.push(start..found.end);
            start = found.end;
        }
        // There is no last piece if the text ends with a match.
        if start < self.len() {
            pieces.push(start..self.len());
        }
        pieces.into_iter().map(move |piece| &self[piece])
    }

    /// Splits this text by a pattern, from the right (case-insensitive).
    pub fn rsplit<'a>(&'a self, pat: &str) -> impl Iterator<Item = &'a TextStr> + use<'a> {
        self.pieces(self.rmatch_ranges(pat), true)
    }

    /// Splits this text by a pattern, without an empty piece at the end
    /// (case-insensitive).
    pub fn split_terminator<'a>(&'a self, pat: &str) -> impl Iterator<Item = &'a TextStr> + use<'a> {
        let mut pieces: Vec<&TextStr> = self.split(pat).collect();

        // Leave out the piece after the last match, if it is empty.
        pieces.pop_if(|last| last.is_empty());
        pieces.into_iter()
    }

    /// Splits this text by a pattern from the right, without an empty piece
    /// at the end (case-insensitive).
    pub fn rsplit_terminator<'a>(&'a self, pat: &str) -> impl Iterator<Item = &'a TextStr> + use<'a> {
        let mut pieces = self.rsplit(pat).peekable();

        // Leave out the piece after the last match, if it is empty.
        pieces.next_if(|first| first.is_empty());
        pieces
    }

    /// Splits this text by a pattern into at most `n` pieces (case-insensitive).
    pub fn splitn<'a>(&'a self, n: usize, pat: &str) -> impl Iterator<Item = &'a TextStr> + use<'a> {
        let mut ranges = self.match_ranges(pat);
        ranges.truncate(n.saturating_sub(1));
        self.pieces(ranges, false).take(n)
    }

    /// Splits this text by a pattern from the right into at most `n` pieces
    /// (case-insensitive).
    pub fn rsplitn<'a>(&'a self, n: usize, pat: &str) -> impl Iterator<Item = &'a TextStr> + use<'a> {
        let mut ranges = self.rmatch_ranges(pat);
        ranges.truncate(n.saturating_sub(1));
        self.pieces(ranges, true).take(n)
    }

    /// Splits this text at the first match of a pattern (case-insensitive).
    pub fn split_once(&self, pat: &str) -> Option<(&TextStr, &TextStr)> {
        let found = self.match_ranges(pat).into_iter().next()?;
        Some((&self[..found.start], &self[found.end..]))
    }

    /// Splits this text at the last match of a pattern (case-insensitive).
    pub fn rsplit_once(&self, pat: &str) -> Option<(&TextStr, &TextStr)> {
        let found = self.rmatch_ranges(pat).into_iter().next()?;
        Some((&self[..found.start], &self[found.end..]))
    }

    /// Returns the matches of a pattern in this text (case-insensitive).
    pub fn matches<'a>(&'a self, pat: &str) -> impl Iterator<Item = &'a TextStr> + use<'a> {
        self.match_ranges(pat).into_iter().map(move |found| &self[found])
    }

    /// Returns the matches of a pattern in this text, from the right
    /// (case-insensitive).
    pub fn rmatches<'a>(&'a self, pat: &str) -> impl Iterator<Item = &'a TextStr> + use<'a> {
        self.rmatch_ranges(pat).into_iter().map(move |found| &self[found])
    }

    /// Returns the matches of a pattern in this text with their byte indices
    /// (case-insensitive).
    pub fn match_indices<'a>(&'a self, pat: &str) -> impl Iterator<Item = (usize, &'a TextStr)> + use<'a> {
        self.match_ranges(pat).into_iter().map(move |found| (found.start, &self[found]))
    }

    /// Returns the matches of a pattern in this text with their byte indices,
    /// from the right (case-insensitive).
    pub fn rmatch_indices<'a>(&'a self, pat: &str) -> impl Iterator<Item = (usize, &'a TextStr)> + use<'a> {
        self.rmatch_ranges(pat).into_iter().map(move |found| (found.start, &self[found]))
    }

    /// Removes a prefix, if this text starts with it (case-insensitive).
    pub fn strip_prefix(&self, prefix: &str) -> Option<&TextStr> {
        self.prefix_len(prefix).map(|len| &self[len..])
    }

    /// Removes a suffix, if this text ends with it (case-insensitive).
    pub fn strip_suffix(&self, suffix: &str) -> Option<&TextStr> {
        self.suffix_start(suffix).map(|start| &self[..start])
    }

    /// Removes a prefix, if this text starts with it (case-insensitive).
    pub fn trim_prefix(&self, prefix: &str) -> &TextStr {
        self.strip_prefix(prefix).unwrap_or(self)
    }

    /// Removes a suffix, if this text ends with it (case-insensitive).
    pub fn trim_suffix(&self, suffix: &str) -> &TextStr {
        self.strip_suffix(suffix).unwrap_or(self)
    }

    /// Removes every repetition of a prefix (case-insensitive).
    pub fn trim_start_matches(&self, pat: &str) -> &TextStr {
        let mut text = self;
        while let Some(rest) = text.strip_prefix(pat).filter(|rest| rest.len() < text.len()) {
            text = rest;
        }
        text
    }

    /// Removes every repetition of a suffix (case-insensitive).
    pub fn trim_end_matches(&self, pat: &str) -> &TextStr {
        let mut text = self;
        while let Some(rest) = text.strip_suffix(pat).filter(|rest| rest.len() < text.len()) {
            text = rest;
        }
        text
    }

    /// Removes every repetition of a pattern at both ends (case-insensitive).
    pub fn trim_matches(&self, pat: &str) -> &TextStr {
        self.trim_start_matches(pat).trim_end_matches(pat)
    }

    /// Replaces all matches of a pattern with another string (case-insensitive).
    pub fn replace(&self, from: &str, to: &str) -> Text {
        self.replacen(from, to, usize::MAX)
    }

    /// Replaces the first `count` matches of a pattern with another string
    /// (case-insensitive).
    pub fn replacen(&self, from: &str, to: &str, count: usize) -> Text {
        let mut ranges = self.match_ranges(from);
        ranges.truncate(count);

        let mut result = String::with_capacity(self.len());
        for (i, piece) in self.pieces(ranges, false).enumerate() {
            if i > 0 {
                result.push_str(to);
            }
            result.push_str(piece);
        }
        Text::from(result)
    }

    // The methods of str which return part of the string return a &str,
    // which no longer ignores case.  These return a &TextStr.

    /// Returns this text without leading and trailing whitespace.
    pub fn trim(&self) -> &TextStr {
        TextStr::new(self.0.trim())
    }

    /// Returns this text without leading whitespace.
    pub fn trim_start(&self) -> &TextStr {
        TextStr::new(self.0.trim_start())
    }

    /// Returns this text without trailing whitespace.
    pub fn trim_end(&self) -> &TextStr {
        TextStr::new(self.0.trim_end())
    }

    /// Returns this text without leading and trailing ASCII whitespace.
    pub fn trim_ascii(&self) -> &TextStr {
        TextStr::new(self.0.trim_ascii())
    }

    /// Returns this text without leading ASCII whitespace.
    pub fn trim_ascii_start(&self) -> &TextStr {
        TextStr::new(self.0.trim_ascii_start())
    }

    /// Returns this text without trailing ASCII whitespace.
    pub fn trim_ascii_end(&self) -> &TextStr {
        TextStr::new(self.0.trim_ascii_end())
    }

    /// Splits this text by whitespace.
    pub fn split_whitespace(&self) -> impl DoubleEndedIterator<Item = &TextStr> {
        self.0.split_whitespace().map(TextStr::new)
    }

    /// Splits this text by ASCII whitespace.
    pub fn split_ascii_whitespace(&self) -> impl DoubleEndedIterator<Item = &TextStr> {
        self.0.split_ascii_whitespace().map(TextStr::new)
    }

    /// Returns the lines of this text.
    pub fn lines(&self) -> impl DoubleEndedIterator<Item = &TextStr> {
        self.0.lines().map(TextStr::new)
    }

    /// Divides this text in two at a byte index.
    pub fn split_at(&self, mid: usize) -> (&TextStr, &TextStr) {
        let (left, right) = self.0.split_at(mid);
        (TextStr::new(left), TextStr::new(right))
    }

    /// Divides this text in two at a byte index, if it is a character boundary.
    pub fn split_at_checked(&self, mid: usize) -> Option<(&TextStr, &TextStr)> {
        let (left, right) = self.0.split_at_checked(mid)?;
        Some((TextStr::new(left), TextStr::new(right)))
    }

    /// Returns part of this text, if the range is on character boundaries.
    pub fn get<I: SliceIndex<str, Output = str>>(&self, index: I) -> Option<&TextStr> {
        self.0.get(index).map(TextStr::new)
    }

    /// Repeats this text `n` times.
    pub fn repeat(&self, n: usize) -> Text {
        Text::from(self.0.repeat(n))
    }

    /// Case-sensitive equality check.
    ///
    /// Use this when you need exact matching instead of the default
    /// case-insensitive comparison.
    pub fn eq_exact(&self, other: &str) -> bool {
        self.as_str() == other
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

/// Borrows a string as a `TextStr`.
///
/// A plain string is never converted to a `TextStr` by itself, so this is the
/// short way to ask for it: to look up a string in a map keyed by `Text`, or
/// to compare or search a string without regard to case.
///
/// # Examples
/// ```
/// use phoenix_cmc::text::{AsText, Text};
/// use std::collections::HashMap;
///
/// let mut map = HashMap::new();
/// map.insert(Text::new("Alice"), 42);
///
/// assert_eq!(map.get("ALICE".as_text()), Some(&42));
/// assert!("Hello World".as_text().contains("WORLD"));
/// ```
pub trait AsText {
    fn as_text(&self) -> &TextStr;
}

impl AsText for str {
    fn as_text(&self) -> &TextStr {
        TextStr::new(self)
    }
}

// A slice of a TextStr is a TextStr.
impl<I: SliceIndex<str, Output = str>> Index<I> for TextStr {
    type Output = TextStr;

    fn index(&self, index: I) -> &TextStr {
        TextStr::new(&self.0[index])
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

// TextStr == str
impl PartialEq<str> for TextStr {
    fn eq(&self, other: &str) -> bool {
        self.unicase() == UniCase::new(other)
    }
}

// str == TextStr
impl PartialEq<TextStr> for str {
    fn eq(&self, other: &TextStr) -> bool {
        UniCase::new(self) == other.unicase()
    }
}

// TextStr == &str
impl PartialEq<&str> for TextStr {
    fn eq(&self, other: &&str) -> bool {
        self.unicase() == UniCase::new(*other)
    }
}

// TextStr == Text
impl PartialEq<Text> for TextStr {
    fn eq(&self, other: &Text) -> bool {
        self.unicase() == other.0
    }
}

// Text == TextStr
impl PartialEq<TextStr> for Text {
    fn eq(&self, other: &TextStr) -> bool {
        self.0 == other.unicase()
    }
}

// Text == str
impl PartialEq<str> for Text {
    fn eq(&self, other: &str) -> bool {
        self.0 == UniCase::new(other)
    }
}

// str == Text
impl PartialEq<Text> for str {
    fn eq(&self, other: &Text) -> bool {
        UniCase::new(self) == other.0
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

    // Every method which takes a pattern must give the same answer as the
    // method of str does once the case of both strings has been folded.  For
    // ASCII strings, folding is to_ascii_lowercase(), which doesn't move
    // anything, so the methods of str can be used to check them.
    #[test]
    fn test_pattern_methods_agree_with_str() {
        let texts = ["", "a", "AbcABCabc", "aaa", "AAAA", "xAAx", "a,b,,C,", ",a,", ",", ",,", "Hello World", "abAB", "aXbxC", "XX", "MissISSippi"];
        let patterns = ["", "a", "A", "aa", "AB", "bC", ",", "x", "ss", "iSS", "ISSI", "abc", "z", "xx", "Hello World", "hello world!"];

        fn lower<'a>(pieces: impl Iterator<Item = &'a TextStr>) -> Vec<String> {
            pieces.map(|piece| piece.to_ascii_lowercase()).collect()
        }
        fn owned<'a>(pieces: impl Iterator<Item = &'a str>) -> Vec<String> {
            pieces.map(String::from).collect()
        }
        fn lower_pair(pair: Option<(&TextStr, &TextStr)>) -> Option<(String, String)> {
            pair.map(|(a, b)| (a.to_ascii_lowercase(), b.to_ascii_lowercase()))
        }
        fn owned_pair(pair: Option<(&str, &str)>) -> Option<(String, String)> {
            pair.map(|(a, b)| (a.to_string(), b.to_string()))
        }

        for text in texts {
            for pat in patterns {
                let t = TextStr::new(text);
                let (s, p) = (text.to_ascii_lowercase(), pat.to_ascii_lowercase());
                let (s, p) = (s.as_str(), p.as_str());
                let case = format!("text {text:?}, pattern {pat:?}");

                assert_eq!(t.contains(pat), s.contains(p), "contains: {case}");
                assert_eq!(t.starts_with(pat), s.starts_with(p), "starts_with: {case}");
                assert_eq!(t.ends_with(pat), s.ends_with(p), "ends_with: {case}");
                assert_eq!(t.find(pat), s.find(p), "find: {case}");
                assert_eq!(t.rfind(pat), s.rfind(p), "rfind: {case}");
                assert_eq!(lower(t.split(pat)), owned(s.split(p)), "split: {case}");
                assert_eq!(lower(t.split_inclusive(pat)), owned(s.split_inclusive(p)), "split_inclusive: {case}");
                assert_eq!(lower(t.rsplit(pat)), owned(s.rsplit(p)), "rsplit: {case}");
                assert_eq!(lower(t.split_terminator(pat)), owned(s.split_terminator(p)), "split_terminator: {case}");
                assert_eq!(lower(t.rsplit_terminator(pat)), owned(s.rsplit_terminator(p)), "rsplit_terminator: {case}");
                assert_eq!(lower_pair(t.split_once(pat)), owned_pair(s.split_once(p)), "split_once: {case}");
                assert_eq!(lower_pair(t.rsplit_once(pat)), owned_pair(s.rsplit_once(p)), "rsplit_once: {case}");
                assert_eq!(lower(t.matches(pat)), owned(s.matches(p)), "matches: {case}");
                assert_eq!(lower(t.rmatches(pat)), owned(s.rmatches(p)), "rmatches: {case}");
                assert_eq!(
                    t.match_indices(pat).map(|(i, _)| i).collect::<Vec<_>>(),
                    s.match_indices(p).map(|(i, _)| i).collect::<Vec<_>>(),
                    "match_indices: {case}"
                );
                assert_eq!(
                    t.rmatch_indices(pat).map(|(i, _)| i).collect::<Vec<_>>(),
                    s.rmatch_indices(p).map(|(i, _)| i).collect::<Vec<_>>(),
                    "rmatch_indices: {case}"
                );
                assert_eq!(t.strip_prefix(pat).map(|rest| rest.to_ascii_lowercase()), s.strip_prefix(p).map(String::from), "strip_prefix: {case}");
                assert_eq!(t.strip_suffix(pat).map(|rest| rest.to_ascii_lowercase()), s.strip_suffix(p).map(String::from), "strip_suffix: {case}");
                assert_eq!(t.trim_prefix(pat).to_ascii_lowercase(), s.trim_prefix(p), "trim_prefix: {case}");
                assert_eq!(t.trim_suffix(pat).to_ascii_lowercase(), s.trim_suffix(p), "trim_suffix: {case}");
                assert_eq!(t.trim_start_matches(pat).to_ascii_lowercase(), s.trim_start_matches(p), "trim_start_matches: {case}");
                assert_eq!(t.trim_end_matches(pat).to_ascii_lowercase(), s.trim_end_matches(p), "trim_end_matches: {case}");
                assert_eq!(t.replace(pat, "-").to_ascii_lowercase(), s.replace(p, "-"), "replace: {case}");

                for n in 0..5 {
                    assert_eq!(lower(t.splitn(n, pat)), owned(s.splitn(n, p)), "splitn({n}): {case}");
                    assert_eq!(lower(t.rsplitn(n, pat)), owned(s.rsplitn(n, p)), "rsplitn({n}): {case}");
                    assert_eq!(t.replacen(pat, "-", n).to_ascii_lowercase(), s.replacen(p, "-", n), "replacen({n}): {case}");
                }
            }
        }
    }

    #[test]
    fn test_pattern_methods_keep_original_case() {
        let text = Text::new("Hello, World, HELLO");

        assert_eq!(text.split(", ").map(TextStr::as_str).collect::<Vec<_>>(), ["Hello", "World", "HELLO"]);
        assert_eq!(text.matches("hello").map(TextStr::as_str).collect::<Vec<_>>(), ["Hello", "HELLO"]);
        assert_eq!(text.match_indices("HELLO").map(|(i, found)| (i, found.as_str())).collect::<Vec<_>>(), [(0, "Hello"), (14, "HELLO")]);
        assert_eq!(text.split_once("WORLD").map(|(a, b)| (a.as_str(), b.as_str())), Some(("Hello, ", ", HELLO")));
        assert_eq!(text.strip_prefix("hello, ").map(TextStr::as_str), Some("World, HELLO"));
        assert!(text.replace("hello", "Bye").eq_exact("Bye, World, Bye"));
        assert_eq!(text.trim_matches("HELLO").as_str(), ", World, ");
    }

    #[test]
    fn test_pattern_methods_fold_like_equality() {
        // The methods must agree with ==, which says "Stra\u{df}e" == "STRASSE".
        let text = Text::new("Stra\u{df}e");

        assert!(text == "STRASSE");
        assert!(text.contains("SS"));
        assert!(text.contains("ASSE"));
        assert_eq!(text.find("ss"), Some(4));
        assert!(text.starts_with("STRASS"));
        assert!(text.ends_with("SSE"));
        assert_eq!(text.split("SS").map(TextStr::as_str).collect::<Vec<_>>(), ["Stra", "e"]);
        assert_eq!(text.strip_prefix("strass").map(TextStr::as_str), Some("e"));
        assert!(text.replace("ss", "SS").eq_exact("StraSSe"));

        // A match can't begin or end inside a character: "\u{df}" is "ss",
        // but it has no first half to match a single "s".
        assert!(!text.starts_with("STRAS"));
        assert_eq!(text.find("s"), Some(0));
        assert_eq!(text.matches("s").count(), 1);
        assert!(!text.contains("se"));

        // The other way around: "\u{df}" as the pattern finds "SS".
        let text = Text::new("STRASSE");
        assert_eq!(text.find("\u{df}"), Some(4));
        assert_eq!(text.split("\u{df}").map(TextStr::as_str).collect::<Vec<_>>(), ["STRA", "E"]);

        // Accented letters.
        let text = Text::new("\u{c9}cole, \u{e9}COLE");
        assert_eq!(text.matches("\u{e9}cole").map(TextStr::as_str).collect::<Vec<_>>(), ["\u{c9}cole", "\u{e9}COLE"]);
        assert_eq!(text.rfind("\u{c9}"), Some(8));
        assert!(text.replace("\u{c9}COLE", "x").eq_exact("x, x"));
        assert!(!text.contains("ecole"));
    }

    #[test]
    fn test_parts_of_text_still_ignore_case() {
        // A part of a text is a TextStr, not a str, so it compares as text.
        let text = Text::new("  Hello World  ");

        assert!(text.trim() == "HELLO WORLD");
        assert!(text.trim_start() == "hello world  ");
        assert!(text.trim_end() == "  HELLO world");
        assert!(text.trim_ascii() == "HELLO WORLD");
        assert!(text.trim_ascii_start().starts_with("HELLO"));
        assert!(text.trim_ascii_end().ends_with("WORLD"));
        assert!(text.split_whitespace().any(|word| word == "WORLD"));
        assert!(text.split_ascii_whitespace().next_back() == Some(TextStr::new("WORLD")));
        assert!(text.trim().split_at(5).0 == "HELLO");
        assert!(text.split_at_checked(7).is_some_and(|(left, _)| left == "  hello"));
        assert!(text.get(2..7).is_some_and(|part| part == "HELLO"));
        assert!(text.get(2..99).is_none());
        assert!(text.trim().repeat(2) == "hello worldHELLO WORLD");

        let text = Text::new("Alpha\nBeta\r\nGamma");
        assert!(text.lines().eq(["ALPHA", "beta", "GAMMA"].map(TextStr::new)));
        assert!(text.lines().next_back() == Some(TextStr::new("gamma")));

        // The exact form of each part is still there.
        assert_eq!(Text::new("  Hello  ").trim().as_str(), "Hello");
    }

    #[test]
    fn test_exact_methods_are_still_available() {
        // The methods of str are reached with as_str(), for an exact match
        // or a pattern which isn't a string.
        let text = Text::new("Hello World");

        assert!(text.contains("WORLD"));
        assert!(!text.as_str().contains("WORLD"));
        assert_eq!(text.as_str().find('W'), Some(6));
        assert_eq!(text.as_str().split(' ').collect::<Vec<_>>(), ["Hello", "World"]);
    }

    #[test]
    fn test_deref_chain() {
        let text = Text::new("Hello World");

        // Methods of TextStr ignore case; methods of str do not.
        assert!(text.starts_with("HELLO"));
        assert!(text.as_str().starts_with("Hello"));
        assert!(!text.as_str().starts_with("HELLO"));

        // Methods of str which TextStr doesn't define are reached through it.
        assert_eq!(text.len(), 11);
        assert_eq!(text.to_uppercase(), "HELLO WORLD");
        assert_eq!(text.chars().count(), 11);

        // A &Text is accepted where a &TextStr or a &str is wanted.
        fn takes_textstr(s: &TextStr) -> usize {
            s.len()
        }
        fn takes_str(s: &str) -> usize {
            s.len()
        }
        assert_eq!(takes_textstr(&text), 11);
        assert_eq!(takes_str(&text), 11);

        // A slice of a Text is a TextStr.
        assert!(text[..5] == *"HELLO");
        assert!(&text[6..] == "world");
    }

    #[test]
    fn test_reference_equality() {
        let text = Text::new("Hello");
        let other = String::from("HELLO");

        assert!(&text == "hello");
        assert!(text == *"hello");
        let (left, right): (&Text, &str) = (&text, &other);
        assert!(left == right);
        assert!(*"hello" == text);
        assert!(*text == *"HELLO");
        assert!(*text == text);
    }

    #[test]
    fn test_debug_format() {
        assert_eq!(format!("{:?}", Text::new("Hello \"World\"")), r#""Hello \"World\"""#);
        assert_eq!(format!("{:?}", TextStr::new("Hello")), r#""Hello""#);
    }

    #[test]
    fn test_as_text() {
        let mut map = HashMap::new();
        map.insert(Text::new("Alice"), 42);

        // A string literal, a String and a Text all have as_text().
        assert_eq!(map.get("ALICE".as_text()), Some(&42));
        assert_eq!(map.get(String::from("alice").as_text()), Some(&42));
        assert_eq!(map.get(Text::new("aLiCe").as_text()), Some(&42));
        assert_eq!(map.get("bob".as_text()), None);

        assert!("Hello World".as_text().starts_with("HELLO"));
        assert!("Hello".as_text() == "HELLO".as_text());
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

        // The result is a slice of the text, which still ignores case.
        assert!(text.trim_prefix("hello ") == "WORLD");
        assert!(TextStr::new("Hello World").trim_suffix(" WORLD") == "hello");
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
