// -*- Rust -*-
//
// Case-insensitive text type.
//
// Copyright 1992-2021 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

//#![no_std]

extern crate alloc;

use alloc::borrow::Cow;
use alloc::boxed::Box;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use bytes::{Bytes, BytesMut};
use bytestring::ByteString;
use core::borrow::Borrow;
use core::cmp::Ordering;
use core::convert::Infallible;
use core::fmt;
use core::hash::{Hash, Hasher};
use core::iter::FusedIterator;
use core::ops::{Add, AddAssign, Deref, Index, Range};
use core::slice::SliceIndex;
use core::str::{FromStr, Utf8Error};
use std::ffi::OsStr; // (These two are all that needs "std".)
use std::path::Path;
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
pub struct Text(UniCase<ByteString>);

const EMPTY_TEXT: Text = Text::from_bytestring_ascii(ByteString::new());

impl Text {
    /// Creates a new `Text` from any string-like type, by copying it.
    pub fn new(s: impl AsRef<str>) -> Self {
        let s = s.as_ref();
        if s.is_empty() { Self::default() } else { Self(UniCase::new(ByteString::from(s))) }
    }

    /// Creates a `Text` from a `ByteString`, sharing its buffer.
    #[inline]
    pub fn from_bytestring(bytestring: ByteString) -> Self {
        Self(UniCase::new(bytestring))
    }

    /// Creates a `Text` from a `ByteString` which is known not to be ASCII
    /// only, where a constant is wanted.
    #[inline]
    pub const fn from_bytestring_unicode(bytestring: ByteString) -> Self {
        Self(UniCase::unicode(bytestring))
    }

    /// Creates a `Text` from a `ByteString` which is known to be ASCII only,
    /// where a constant is wanted.
    #[inline]
    pub const fn from_bytestring_ascii(bytestring: ByteString) -> Self {
        Self(UniCase::ascii(bytestring))
    }

    /// Creates a `Text` from a string constant, without copying it.
    #[inline]
    pub fn from_static(src: &'static str) -> Self {
        Self(UniCase::new(ByteString::from_static(src)))
    }

    /// Creates a `Text` from a string constant which isn't ASCII only, where
    /// a constant is wanted: `const NAME: Text = Text::from_static_unicode("\u{c9}ric");`
    pub const fn from_static_unicode(src: &'static str) -> Self {
        assert!(!src.is_ascii(), "from_static_unicode() is for text which isn't ASCII only");
        Self(UniCase::unicode(ByteString::from_static(src)))
    }

    /// Creates a `Text` from an ASCII string constant, where a constant is
    /// wanted: `const DEFAULT: Text = Text::from_static_ascii("default");`
    pub const fn from_static_ascii(src: &'static str) -> Self {
        assert!(src.is_ascii(), "from_static_ascii() is for ASCII text");
        Self(UniCase::ascii(ByteString::from_static(src)))
    }

    /// Returns part of this text as a `Text` of its own, which shares the
    /// buffer of this one; nothing is copied.
    ///
    /// The methods of `TextStr` which split or trim return a borrowed
    /// `&TextStr`.  To keep such a part after this text is gone, turn it
    /// into a `Text` with `slice_ref()`.
    pub fn slice(&self, range: Range<usize>) -> Self {
        let s = self.as_str();
        let substring = &s[range]; // This handles UTF-8 boundaries
        Self(UniCase::new(self.0.slice_ref(substring)))
    }

    /// Turns a part of this text, borrowed from it, into a `Text` of its own
    /// which shares the buffer of this one.  (It panics if the string isn't
    /// part of this text.)
    #[inline]
    pub fn slice_ref(&self, subset: &str) -> Self {
        Self(UniCase::new(self.0.slice_ref(subset)))
    }

    /// Returns the start of this text, as `slice()` does.
    #[inline]
    pub fn slice_to(&self, end: usize) -> Self {
        self.slice(0..end)
    }

    /// Returns the end of this text, as `slice()` does.
    #[inline]
    pub fn slice_from(&self, start: usize) -> Self {
        self.slice(start..self.len())
    }

    /// Returns part of this text as `slice()` does, or `None` if the range
    /// is out of bounds or doesn't fall between characters.
    #[inline]
    pub fn get_text(&self, range: Range<usize>) -> Option<Self> {
        self.get(range).map(|part| self.slice_ref(part))
    }

    /// Splits this text as `split()` does, into parts which are each a
    /// `Text` sharing the buffer of this one.
    #[inline]
    pub fn split_text<'a, 'p>(&'a self, pat: impl TextPattern<'p>) -> impl DoubleEndedIterator<Item = Text> + 'a {
        self.split(pat).map(move |part| self.slice_ref(part))
    }

    /// Splits this text into lines as `lines()` does, each a `Text` sharing
    /// the buffer of this one.
    #[inline]
    pub fn lines_text(&self) -> impl DoubleEndedIterator<Item = Text> + '_ {
        self.lines().map(move |line| self.slice_ref(line))
    }

    /// Replaces all matches of a pattern, ignoring case.  (This is what
    /// `replace()` does; the name is for code written for the `Text` whose
    /// `replace()` matched case exactly.)
    #[inline]
    pub fn replace_ignore_case(&self, from: &str, to: &str) -> Self {
        self.replace(from, to)
    }

    /// Returns the underlying string slice with original casing.
    #[inline]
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

    /// Joins strings of any kind into a `Text`, with a separator between them.
    ///
    /// (The `join()` of a slice needs `Borrow<str>`, which `Text` must not
    /// implement, since a `str` doesn't compare or hash as it does.)
    pub fn join<I>(parts: I, separator: &str) -> Self
    where
        I: IntoIterator,
        I::Item: AsRef<str>,
    {
        let mut s = String::new();
        for (i, part) in parts.into_iter().enumerate() {
            if i > 0 {
                s.push_str(separator);
            }
            s.push_str(part.as_ref());
        }
        Text::from(s)
    }

    /// Returns the underlying `ByteString`.
    #[inline]
    pub fn as_bytestring(&self) -> &ByteString {
        &self.0
    }

    /// Extracts the underlying `ByteString`, consuming the `Text`.
    #[inline]
    pub fn into_bytestring(self) -> ByteString {
        self.0.into_inner()
    }

    /// Returns the underlying `Bytes`.
    #[inline]
    pub fn as_bytes(&self) -> &Bytes {
        self.as_bytestring().as_bytes()
    }

    /// Extracts the underlying `Bytes`, consuming the `Text`.
    #[inline]
    pub fn into_bytes(self) -> Bytes {
        self.into_bytestring().into_bytes()
    }
}

// Default implementation
impl Default for Text {
    #[inline]
    fn default() -> Self {
        EMPTY_TEXT
    }
}

// Text derefs to TextStr, which derefs to str, as String derefs to str and
// PathBuf to Path.  The methods which ignore case are those of TextStr, so
// they work on borrowed text too; the rest are those of str.
impl Deref for Text {
    type Target = TextStr;

    #[inline]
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
    #[inline]
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl AsRef<[u8]> for Text {
    #[inline]
    fn as_ref(&self) -> &[u8] {
        self.as_str().as_bytes()
    }
}

impl AsRef<ByteString> for Text {
    #[inline]
    fn as_ref(&self) -> &ByteString {
        self.as_bytestring()
    }
}

impl AsRef<Bytes> for Text {
    #[inline]
    fn as_ref(&self) -> &Bytes {
        self.as_bytes()
    }
}

impl AsRef<OsStr> for Text {
    #[inline]
    fn as_ref(&self) -> &OsStr {
        self.as_str().as_ref()
    }
}

impl AsRef<Path> for Text {
    #[inline]
    fn as_ref(&self) -> &Path {
        self.as_str().as_ref()
    }
}

// Borrow implementation for HashMap lookups.  Text borrows as TextStr, which
// hashes and compares the way Text does.  It must not borrow as str, which
// doesn't: a map keyed by Text could then be searched with a &str, and would
// never find anything.
impl Borrow<TextStr> for Text {
    #[inline]
    fn borrow(&self) -> &TextStr {
        TextStr::new(self.as_str())
    }
}

impl AsRef<TextStr> for Text {
    #[inline]
    fn as_ref(&self) -> &TextStr {
        TextStr::new(self.as_str())
    }
}

// PartialEq implementations - all case-insensitive
impl PartialEq for Text {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        self.0 == other.0
    }
}

// Hash implementation - case-insensitive
impl Hash for Text {
    #[inline]
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.0.hash(state);
    }
}

// Compare two strings as Text does.
fn eq_text(left: &str, right: &str) -> bool {
    UniCase::new(left) == UniCase::new(right)
}

// Order two strings as Text does.
fn cmp_text(left: &str, right: &str) -> Ordering {
    UniCase::new(left).cmp(&UniCase::new(right))
}

// Text and TextStr compare with every kind of string, either way round, by
// the same rules as they compare with themselves.
macro_rules! compare_as_text {
    ($($text:ty, $other:ty;)*) => {$(
        impl PartialEq<$other> for $text {
            #[inline]
            fn eq(&self, other: &$other) -> bool {
                eq_text(AsRef::<str>::as_ref(self), AsRef::<str>::as_ref(other))
            }
        }

        impl PartialEq<$text> for $other {
            #[inline]
            fn eq(&self, other: &$text) -> bool {
                eq_text(AsRef::<str>::as_ref(self), AsRef::<str>::as_ref(other))
            }
        }

        impl PartialOrd<$other> for $text {
            #[inline]
            fn partial_cmp(&self, other: &$other) -> Option<Ordering> {
                Some(cmp_text(AsRef::<str>::as_ref(self), AsRef::<str>::as_ref(other)))
            }
        }

        impl PartialOrd<$text> for $other {
            #[inline]
            fn partial_cmp(&self, other: &$text) -> Option<Ordering> {
                Some(cmp_text(AsRef::<str>::as_ref(self), AsRef::<str>::as_ref(other)))
            }
        }
    )*};
}

compare_as_text! {
    Text, str;
    Text, &str;
    Text, String;
    Text, Cow<'_, str>;
    Text, Arc<str>;
    Text, Box<str>;
    Text, TextStr;
    Text, &TextStr;
    TextStr, str;
    TextStr, &str;
    TextStr, String;
    TextStr, Cow<'_, str>;
    TextStr, Arc<str>;
    TextStr, Box<str>;
    &TextStr, String;
}

// From implementations: anything which is a string becomes a Text.
macro_rules! text_from {
    ($($from:ty),*) => {$(
        impl From<$from> for Text {
            #[inline]
            fn from(s: $from) -> Self {
                Text::new(AsRef::<str>::as_ref(&s))
            }
        }
    )*};
}

text_from!(&str, &mut str, &String, &TextStr);

// These share the string given, or take it over, without copying it.
impl From<ByteString> for Text {
    #[inline]
    fn from(bytestring: ByteString) -> Self {
        Self::from_bytestring(bytestring)
    }
}

impl From<String> for Text {
    #[inline]
    fn from(s: String) -> Self {
        Self::from_bytestring(ByteString::from(s))
    }
}

impl From<Box<str>> for Text {
    #[inline]
    fn from(s: Box<str>) -> Self {
        Self::from_bytestring(ByteString::from(s))
    }
}

// Small newtype so the owner satisfies AsRef<[u8]>
struct ArcStrOwner(Arc<str>);

impl AsRef<[u8]> for ArcStrOwner {
    #[inline]
    fn as_ref(&self) -> &[u8] {
        self.0.as_bytes()
    }
}

impl From<Arc<str>> for Text {
    fn from(s: Arc<str>) -> Self {
        let bytes = Bytes::from_owner(ArcStrOwner(s));
        // SAFETY: the bytes are those of a str, which is valid UTF-8.
        Self::from_bytestring(unsafe { ByteString::from_bytes_unchecked(bytes) })
    }
}

impl From<Cow<'_, str>> for Text {
    fn from(s: Cow<'_, str>) -> Self {
        match s {
            Cow::Borrowed(s) => Text::new(s),
            Cow::Owned(s) => Text::from(s),
        }
    }
}

impl From<&Text> for Text {
    #[inline]
    fn from(text: &Text) -> Self {
        text.clone()
    }
}

// TryFrom implementations: bytes become a Text if they are valid UTF-8.
impl TryFrom<Bytes> for Text {
    type Error = Utf8Error;

    #[inline]
    fn try_from(bytes: Bytes) -> Result<Self, Self::Error> {
        Ok(Self::from_bytestring(ByteString::try_from(bytes)?))
    }
}

impl TryFrom<BytesMut> for Text {
    type Error = Utf8Error;

    #[inline]
    fn try_from(bytes: BytesMut) -> Result<Self, Self::Error> {
        Ok(Self::from_bytestring(ByteString::try_from(bytes)?))
    }
}

impl TryFrom<&[u8]> for Text {
    type Error = Utf8Error;

    #[inline]
    fn try_from(bytes: &[u8]) -> Result<Self, Self::Error> {
        Ok(Self::from_bytestring(ByteString::try_from(bytes)?))
    }
}

impl TryFrom<Vec<u8>> for Text {
    type Error = Utf8Error;

    #[inline]
    fn try_from(bytes: Vec<u8>) -> Result<Self, Self::Error> {
        Ok(Self::from_bytestring(ByteString::try_from(bytes)?))
    }
}

impl<const N: usize> TryFrom<[u8; N]> for Text {
    type Error = Utf8Error;

    #[inline]
    fn try_from(bytes: [u8; N]) -> Result<Self, Self::Error> {
        Text::try_from(&bytes[..])
    }
}

impl<const N: usize> TryFrom<&[u8; N]> for Text {
    type Error = Utf8Error;

    #[inline]
    fn try_from(bytes: &[u8; N]) -> Result<Self, Self::Error> {
        Text::try_from(&bytes[..])
    }
}

impl From<char> for Text {
    #[inline]
    fn from(c: char) -> Self {
        Text::new(c.encode_utf8(&mut [0; 4]))
    }
}

impl FromStr for Text {
    type Err = Infallible;

    #[inline]
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Ok(Text::new(s))
    }
}

// A Text can be collected from characters or from strings of any kind.
macro_rules! text_from_iter {
    ($(<$($a:lifetime)?> $item:ty;)*) => {$(
        impl<$($a)?> FromIterator<$item> for Text {
            fn from_iter<I: IntoIterator<Item = $item>>(iter: I) -> Self {
                let mut s = String::new();
                for item in iter {
                    s.push_str(AsRef::<str>::as_ref(&item));
                }
                Text::from(s)
            }
        }
    )*};
}

text_from_iter! {
    <'a> &'a str;
    <> String;
    <> Box<str>;
    <'a> Cow<'a, str>;
    <> Text;
    <'a> &'a Text;
    <'a> &'a TextStr;
}

impl FromIterator<char> for Text {
    #[inline]
    fn from_iter<I: IntoIterator<Item = char>>(iter: I) -> Self {
        Text::from(iter.into_iter().collect::<String>())
    }
}

impl<'a> FromIterator<&'a char> for Text {
    #[inline]
    fn from_iter<I: IntoIterator<Item = &'a char>>(iter: I) -> Self {
        Text::from(iter.into_iter().collect::<String>())
    }
}

// Into conversions
impl From<Text> for String {
    #[inline]
    fn from(text: Text) -> Self {
        text.as_str().to_string()
    }
}

impl From<Text> for Arc<str> {
    #[inline]
    fn from(text: Text) -> Self {
        Arc::from(text.as_str())
    }
}

impl From<Text> for ByteString {
    #[inline]
    fn from(text: Text) -> Self {
        text.into_bytestring()
    }
}

impl From<Text> for Box<str> {
    #[inline]
    fn from(text: Text) -> Self {
        Box::from(text.as_str())
    }
}

impl From<Text> for Cow<'_, str> {
    #[inline]
    fn from(text: Text) -> Self {
        Cow::Owned(text.into())
    }
}

impl<'a> From<&'a Text> for Cow<'a, str> {
    #[inline]
    fn from(text: &'a Text) -> Self {
        Cow::Borrowed(text.as_str())
    }
}

impl From<&Text> for String {
    #[inline]
    fn from(text: &Text) -> Self {
        text.as_str().to_string()
    }
}

impl<'a> From<&'a TextStr> for Cow<'a, str> {
    #[inline]
    fn from(text: &'a TextStr) -> Self {
        Cow::Borrowed(text.as_str())
    }
}

impl From<&TextStr> for String {
    #[inline]
    fn from(text: &TextStr) -> Self {
        text.as_str().to_string()
    }
}

impl From<&TextStr> for Arc<str> {
    #[inline]
    fn from(text: &TextStr) -> Self {
        Arc::from(text.as_str())
    }
}

impl From<&TextStr> for Box<str> {
    #[inline]
    fn from(text: &TextStr) -> Self {
        Box::from(text.as_str())
    }
}

// A Cow of TextStr borrows a TextStr or owns a Text.
impl From<Text> for Cow<'_, TextStr> {
    #[inline]
    fn from(text: Text) -> Self {
        Cow::Owned(text)
    }
}

impl<'a> From<&'a Text> for Cow<'a, TextStr> {
    #[inline]
    fn from(text: &'a Text) -> Self {
        Cow::Borrowed(text)
    }
}

impl<'a> From<&'a TextStr> for Cow<'a, TextStr> {
    #[inline]
    fn from(text: &'a TextStr) -> Self {
        Cow::Borrowed(text)
    }
}

// Addition operator for concatenation: any kind of string can be added to a
// Text, a &Text or a &TextStr, and gives a new Text.
macro_rules! add_to_text {
    ($($text:ty),*) => {$(
        impl<T: AsRef<str> + ?Sized> Add<&T> for $text {
            type Output = Text;

            fn add(self, rhs: &T) -> Text {
                let (left, right) = (AsRef::<str>::as_ref(&self), rhs.as_ref());
                let mut s = String::with_capacity(left.len() + right.len());
                s.push_str(left);
                s.push_str(right);
                Text::from(s)
            }
        }
    )*};
}

add_to_text!(Text, &Text, &TextStr);

// A Text or a String given by value can be added too.
macro_rules! add_owned_to_text {
    ($($left:ty, $right:ty);*) => {$(
        impl Add<$right> for $left {
            type Output = Text;

            #[inline]
            fn add(self, rhs: $right) -> Text {
                self + AsRef::<str>::as_ref(&rhs)
            }
        }
    )*};
}

add_owned_to_text!(Text, Text; Text, String; &Text, Text; &Text, String; &TextStr, Text; &TextStr, String);

// (A Text can't be added to a String: with a second kind of thing which can
// be, `string + &other_string` no longer compiles anywhere in the crate.)
impl Add<Text> for &str {
    type Output = Text;

    #[inline]
    fn add(self, rhs: Text) -> Text {
        Text::from(self) + &rhs
    }
}

impl Add<&Text> for &str {
    type Output = Text;

    #[inline]
    fn add(self, rhs: &Text) -> Text {
        Text::from(self) + rhs
    }
}

impl Add<&TextStr> for &str {
    type Output = Text;

    #[inline]
    fn add(self, rhs: &TextStr) -> Text {
        Text::from(self) + rhs
    }
}

impl<T: AsRef<str> + ?Sized> AddAssign<&T> for Text {
    #[inline]
    fn add_assign(&mut self, rhs: &T) {
        *self = &*self + rhs;
    }
}

// A Text is serialized as a string.
mod serde {
    use super::Text;
    use serde::de::{Deserialize, Deserializer};
    use serde::ser::{Serialize, Serializer};

    impl Serialize for Text {
        fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
        where
            S: Serializer,
        {
            serializer.serialize_str(self.as_str())
        }
    }

    impl<'de> Deserialize<'de> for Text {
        fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
        where
            D: Deserializer<'de>,
        {
            String::deserialize(deserializer).map(Text::from)
        }
    }
}

/// Makes a `Text` from a format string, as `format!` makes a `String`.
///
/// # Examples
/// ```
/// use phoenix_cmc::format_text;
///
/// let name = "World";
/// assert_eq!(format_text!("Hello, {name}!"), "HELLO, WORLD!");
/// ```
#[macro_export]
macro_rules! format_text {
    ($($arg:tt)*) => {
        $crate::text::Text::from(format!($($arg)*))
    };
}

// Fold the case of a string by the Unicode rules, as Text does to compare.
fn fold_case(s: &str) -> String {
    UniCase::new(s).to_folded_case()
}

// Fold the case of one character.  (The result can be more than one.)
fn fold_char(c: char) -> String {
    let mut buf = [0; 4];
    fold_case(c.encode_utf8(&mut buf))
}

// A string with its case folded, which remembers where each character of the
// original went, so that a match in the folded string can be found in the
// original.  (Folding can change the length: "\u{df}" folds to "ss".)
struct Folded {
    text: String, // The folded string.

    // Each character boundary: (in folded, in original).  None if the
    // original is ASCII: then every position is a boundary, and nothing moved.
    bounds: Option<Vec<(usize, usize)>>,
}

impl Folded {
    fn new(s: &str) -> Self {
        if s.is_ascii() {
            return Folded { text: s.to_ascii_lowercase(), bounds: None };
        }

        let mut text = String::with_capacity(s.len());
        let mut bounds = Vec::with_capacity(s.len() + 1);

        for (pos, c) in s.char_indices() {
            bounds.push((text.len(), pos));
            if c.is_ascii() {
                text.push(c.to_ascii_lowercase());
            } else {
                text.push_str(&fold_char(c));
            }
        }
        bounds.push((text.len(), s.len()));
        Folded { text, bounds: Some(bounds) }
    }

    // Map a position in the folded string to the original, if it is at a
    // character boundary of the original.
    fn original(&self, folded: usize) -> Option<usize> {
        match &self.bounds {
            None => Some(folded),
            Some(bounds) => {
                let index = bounds.binary_search_by_key(&folded, |&(folded, _)| folded).ok()?;
                Some(bounds[index].1)
            }
        }
    }

    // Every character boundary of the original string.
    fn boundaries(&self) -> Box<dyn DoubleEndedIterator<Item = usize> + '_> {
        match &self.bounds {
            None => Box::new(0..=self.text.len()),
            Some(bounds) => Box::new(bounds.iter().map(|&(_, pos)| pos)),
        }
    }

    // The first match of a folded pattern at or after a position in the
    // folded string, as a range of the original string, with the position
    // in the folded string where the match ends.
    fn next_match(&self, pat: &str, mut from: usize) -> Option<(Range<usize>, usize)> {
        while let Some(found) = self.text[from..].find(pat) {
            let start = from + found;
            let end = start + pat.len();
            if let (Some(a), Some(b)) = (self.original(start), self.original(end)) {
                return Some((a..b, end));
            }
            // Not on character boundaries of the original; look further on.
            from = start + self.text[start..].chars().next().map_or(1, char::len_utf8);
        }
        None
    }

    // The last match of a folded pattern which ends at or before a position
    // in the folded string, as a range of the original string, with the
    // position in the folded string where the match starts.
    fn prev_match(&self, pat: &str, mut to: usize) -> Option<(Range<usize>, usize)> {
        while let Some(start) = self.text[..to].rfind(pat) {
            let end = start + pat.len();
            if let (Some(a), Some(b)) = (self.original(start), self.original(end)) {
                return Some((a..b, start));
            }
            // Not on character boundaries of the original; look further back.
            to = end - self.text[..end].chars().next_back().map_or(1, char::len_utf8);
        }
        None
    }

    // All matches of a folded pattern, as ranges of the original string: from
    // the left, not overlapping.  (An empty pattern matches at every
    // character boundary, as it does for str.)
    fn matches(&self, pat: &str) -> Vec<Range<usize>> {
        if pat.is_empty() {
            return self.boundaries().map(|pos| pos..pos).collect();
        }

        let mut ranges = Vec::new();
        let mut from = 0;
        while let Some((found, end)) = self.next_match(pat, from) {
            ranges.push(found);
            from = end;
        }
        ranges
    }

    // All matches of a folded pattern, as ranges of the original string: from
    // the right, not overlapping.
    fn rmatches(&self, pat: &str) -> Vec<Range<usize>> {
        if pat.is_empty() {
            return self.boundaries().rev().map(|pos| pos..pos).collect();
        }

        let mut ranges = Vec::new();
        let mut to = self.text.len();
        while let Some((found, start)) = self.prev_match(pat, to) {
            ranges.push(found);
            to = start;
        }
        ranges
    }
}

/// A pattern to search a text for, with the methods of `TextStr`.
///
/// A pattern can be:
///
/// * a string (`&str`, `&String`, `&Text` or `&TextStr`) or a `char`, which
///   matches ignoring case, the way `Text` compares;
/// * a set of characters (`[char; N]`, `&[char; N]` or `&[char]`), which
///   matches any one of them, ignoring case;
/// * a function or closure `FnMut(char) -> bool`, which matches any one
///   character it returns true for.  It is given the characters of the text
///   as they are, so whether it ignores case is up to the function.
///
/// # Examples
/// ```
/// use phoenix_cmc::text::Text;
///
/// let text = Text::new("Alpha, BETA; gamma");
///
/// assert!(text.contains("beta"));
/// assert!(text.starts_with('a'));
/// assert_eq!(text.split([',', ';']).count(), 3);
/// assert_eq!(text.split(char::is_whitespace).last().unwrap(), "GAMMA");
/// ```
pub trait TextPattern<'p> {
    #[doc(hidden)]
    fn into_matcher(self) -> Matcher<'p>;
}

// How a pattern is searched for.
#[doc(hidden)]
pub enum Matcher<'p> {
    Text(String),                                          // A string to find, with its case folded.
    Char(Box<dyn FnMut(char) -> bool + Send + Sync + 'p>), // A test for one character.
}

impl<'p> Matcher<'p> {
    // A test for any one of a set of characters, ignoring case.
    fn char_set(chars: impl IntoIterator<Item = char>) -> Self {
        let chars: Vec<String> = chars.into_iter().map(fold_char).collect();
        Matcher::Char(Box::new(move |c| chars.contains(&fold_char(c))))
    }
}

impl<'p> TextPattern<'p> for &str {
    #[inline]
    fn into_matcher(self) -> Matcher<'p> {
        Matcher::Text(fold_case(self))
    }
}

impl<'p> TextPattern<'p> for &&str {
    #[inline]
    fn into_matcher(self) -> Matcher<'p> {
        Matcher::Text(fold_case(self))
    }
}

impl<'p> TextPattern<'p> for &String {
    #[inline]
    fn into_matcher(self) -> Matcher<'p> {
        Matcher::Text(fold_case(self))
    }
}

impl<'p> TextPattern<'p> for &Text {
    #[inline]
    fn into_matcher(self) -> Matcher<'p> {
        Matcher::Text(fold_case(self.as_str()))
    }
}

impl<'p> TextPattern<'p> for &TextStr {
    #[inline]
    fn into_matcher(self) -> Matcher<'p> {
        Matcher::Text(fold_case(self.as_str()))
    }
}

impl<'p> TextPattern<'p> for char {
    #[inline]
    fn into_matcher(self) -> Matcher<'p> {
        Matcher::Text(fold_char(self))
    }
}

impl<'p, const N: usize> TextPattern<'p> for [char; N] {
    #[inline]
    fn into_matcher(self) -> Matcher<'p> {
        Matcher::char_set(self)
    }
}

impl<'p, const N: usize> TextPattern<'p> for &[char; N] {
    #[inline]
    fn into_matcher(self) -> Matcher<'p> {
        Matcher::char_set(self.iter().copied())
    }
}

impl<'p> TextPattern<'p> for &[char] {
    #[inline]
    fn into_matcher(self) -> Matcher<'p> {
        Matcher::char_set(self.iter().copied())
    }
}

impl<'p, F: FnMut(char) -> bool + Send + Sync + 'p> TextPattern<'p> for F {
    #[inline]
    fn into_matcher(self) -> Matcher<'p> {
        Matcher::Char(Box::new(self))
    }
}

/// An iterator over parts of a text: the pieces it was split into, or the
/// matches found in it.  Each part is a `&TextStr`, in the text's own case.
#[derive(Clone, Debug)]
pub struct Parts<'a> {
    text: &'a TextStr,
    ranges: std::vec::IntoIter<Range<usize>>,
}

impl<'a> Parts<'a> {
    #[inline]
    fn new(text: &'a TextStr, ranges: Vec<Range<usize>>) -> Self {
        Parts { text, ranges: ranges.into_iter() }
    }

    fn part(&self, range: Range<usize>) -> &'a TextStr {
        let text: &'a TextStr = self.text;
        &text[range]
    }
}

impl<'a> Iterator for Parts<'a> {
    type Item = &'a TextStr;

    fn next(&mut self) -> Option<Self::Item> {
        let range = self.ranges.next()?;
        Some(self.part(range))
    }

    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        self.ranges.size_hint()
    }
}

impl DoubleEndedIterator for Parts<'_> {
    fn next_back(&mut self) -> Option<Self::Item> {
        let range = self.ranges.next_back()?;
        Some(self.part(range))
    }
}

impl ExactSizeIterator for Parts<'_> {}
impl FusedIterator for Parts<'_> {}

/// An iterator over the matches found in a text, with the byte index of each.
#[derive(Clone, Debug)]
pub struct PartIndices<'a>(Parts<'a>);

impl<'a> Iterator for PartIndices<'a> {
    type Item = (usize, &'a TextStr);

    fn next(&mut self) -> Option<Self::Item> {
        let range = self.0.ranges.next()?;
        Some((range.start, self.0.part(range)))
    }

    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        self.0.size_hint()
    }
}

impl DoubleEndedIterator for PartIndices<'_> {
    fn next_back(&mut self) -> Option<Self::Item> {
        let range = self.0.ranges.next_back()?;
        Some((range.start, self.0.part(range)))
    }
}

impl ExactSizeIterator for PartIndices<'_> {}
impl FusedIterator for PartIndices<'_> {}

// The pieces of a text between matches found from the left, in that order.
fn between(len: usize, matches: &[Range<usize>]) -> Vec<Range<usize>> {
    let mut pieces = Vec::with_capacity(matches.len() + 1);
    let mut start = 0;

    for found in matches {
        pieces.push(start..found.start);
        start = found.end;
    }
    pieces.push(start..len);
    pieces
}

// The pieces of a text between matches found from the right, in that order.
fn between_rev(len: usize, matches: &[Range<usize>]) -> Vec<Range<usize>> {
    let mut pieces = Vec::with_capacity(matches.len() + 1);
    let mut end = len;

    for found in matches {
        pieces.push(found.end..end);
        end = found.start;
    }
    pieces.push(0..end);
    pieces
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

    /// Borrow a string constant as a `TextStr`, where a constant is wanted:
    /// `const DEFAULT: &TextStr = TextStr::from_static("default");`
    pub const fn from_static(s: &'static str) -> &'static TextStr {
        // SAFETY: as for new().
        unsafe { &*(s as *const str as *const TextStr) }
    }

    #[inline]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Makes a `Text` of this text.
    #[inline]
    pub fn to_text(&self) -> Text {
        Text::new(&self.0)
    }

    // The same case-insensitive view of the string which Text holds.
    #[inline]
    fn unicase(&self) -> UniCase<&str> {
        UniCase::new(&self.0)
    }

    // All matches of a pattern in this text, as ranges of this text: from the
    // left, not overlapping.
    fn match_ranges(&self, matcher: &mut Matcher<'_>) -> Vec<Range<usize>> {
        match matcher {
            Matcher::Text(pat) => Folded::new(&self.0).matches(pat),
            Matcher::Char(test) => self.0.char_indices().filter(|&(_, c)| test(c)).map(|(pos, c)| pos..pos + c.len_utf8()).collect(),
        }
    }

    // All matches of a pattern in this text, as ranges of this text: from the
    // right, not overlapping.
    fn rmatch_ranges(&self, matcher: &mut Matcher<'_>) -> Vec<Range<usize>> {
        match matcher {
            Matcher::Text(pat) => Folded::new(&self.0).rmatches(pat),
            Matcher::Char(test) => self.0.char_indices().rev().filter(|&(_, c)| test(c)).map(|(pos, c)| pos..pos + c.len_utf8()).collect(),
        }
    }

    // The length of a match of a pattern at the start of this text.
    fn prefix_len(&self, matcher: &mut Matcher<'_>) -> Option<usize> {
        match matcher {
            Matcher::Text(pat) => {
                // If the text is ASCII as far as the pattern goes, nothing
                // there moves when it is folded: compare the bytes.
                if let Some(start) = self.0.as_bytes().get(..pat.len()).filter(|start| start.is_ascii()) {
                    return start.eq_ignore_ascii_case(pat.as_bytes()).then_some(pat.len());
                }
                let folded = Folded::new(&self.0);
                if folded.text.starts_with(pat.as_str()) { folded.original(pat.len()) } else { None }
            }
            Matcher::Char(test) => self.0.chars().next().filter(|&c| test(c)).map(char::len_utf8),
        }
    }

    // The position of a match of a pattern at the end of this text.
    fn suffix_start(&self, matcher: &mut Matcher<'_>) -> Option<usize> {
        match matcher {
            Matcher::Text(pat) => {
                // If the end of the text is ASCII as far as the pattern
                // goes, nothing there moves when it is folded.
                let start = self.len().checked_sub(pat.len());
                if let Some(end) = start.and_then(|start| self.0.as_bytes().get(start..)).filter(|end| end.is_ascii()) {
                    return if end.eq_ignore_ascii_case(pat.as_bytes()) { start } else { None };
                }
                let folded = Folded::new(&self.0);
                if folded.text.ends_with(pat.as_str()) { folded.original(folded.text.len() - pat.len()) } else { None }
            }
            Matcher::Char(test) => self.0.chars().next_back().filter(|&c| test(c)).map(|c| self.len() - c.len_utf8()),
        }
    }

    /// Checks if this text contains a match of the pattern.
    #[inline]
    pub fn contains<'p>(&self, pat: impl TextPattern<'p>) -> bool {
        self.find(pat).is_some()
    }

    /// Checks if this text starts with a match of the pattern.
    #[inline]
    pub fn starts_with<'p>(&self, pat: impl TextPattern<'p>) -> bool {
        self.prefix_len(&mut pat.into_matcher()).is_some()
    }

    /// Checks if this text ends with a match of the pattern.
    #[inline]
    pub fn ends_with<'p>(&self, pat: impl TextPattern<'p>) -> bool {
        self.suffix_start(&mut pat.into_matcher()).is_some()
    }

    /// Finds the byte index of the first match of the pattern.
    pub fn find<'p>(&self, pat: impl TextPattern<'p>) -> Option<usize> {
        match pat.into_matcher() {
            Matcher::Text(pat) if pat.is_empty() => Some(0),
            Matcher::Text(pat) => Folded::new(&self.0).next_match(&pat, 0).map(|(found, _)| found.start),
            Matcher::Char(mut test) => self.0.char_indices().find(|&(_, c)| test(c)).map(|(pos, _)| pos),
        }
    }

    /// Finds the byte index of the last match of the pattern.
    pub fn rfind<'p>(&self, pat: impl TextPattern<'p>) -> Option<usize> {
        match pat.into_matcher() {
            Matcher::Text(pat) if pat.is_empty() => Some(self.len()),
            Matcher::Text(pat) => {
                let folded = Folded::new(&self.0);
                folded.prev_match(&pat, folded.text.len()).map(|(found, _)| found.start)
            }
            Matcher::Char(mut test) => self.0.char_indices().rev().find(|&(_, c)| test(c)).map(|(pos, _)| pos),
        }
    }

    /// Splits this text at each match of the pattern.
    pub fn split<'p>(&self, pat: impl TextPattern<'p>) -> Parts<'_> {
        let matches = self.match_ranges(&mut pat.into_matcher());
        Parts::new(self, between(self.len(), &matches))
    }

    /// Splits this text at each match of the pattern, leaving each match at
    /// the end of its piece.
    pub fn split_inclusive<'p>(&self, pat: impl TextPattern<'p>) -> Parts<'_> {
        let mut pieces = Vec::new();
        let mut start = 0;

        for found in self.match_ranges(&mut pat.into_matcher()) {
            pieces.push(start..found.end);
            start = found.end;
        }
        // There is no last piece if the text ends with a match.
        if start < self.len() {
            pieces.push(start..self.len());
        }
        Parts::new(self, pieces)
    }

    /// Splits this text at each match of the pattern, from the right.
    pub fn rsplit<'p>(&self, pat: impl TextPattern<'p>) -> Parts<'_> {
        let matches = self.rmatch_ranges(&mut pat.into_matcher());
        Parts::new(self, between_rev(self.len(), &matches))
    }

    /// Splits this text at each match of the pattern, without an empty piece
    /// at the end.
    pub fn split_terminator<'p>(&self, pat: impl TextPattern<'p>) -> Parts<'_> {
        let matches = self.match_ranges(&mut pat.into_matcher());
        let mut pieces = between(self.len(), &matches);

        // Leave out the piece after the last match, if it is empty.
        pieces.pop_if(|last| last.start == last.end);
        Parts::new(self, pieces)
    }

    /// Splits this text at each match of the pattern from the right, without
    /// an empty piece at the end.
    pub fn rsplit_terminator<'p>(&self, pat: impl TextPattern<'p>) -> Parts<'_> {
        let matches = self.rmatch_ranges(&mut pat.into_matcher());
        let mut pieces = between_rev(self.len(), &matches);

        // Leave out the piece after the last match, if it is empty.
        if pieces.first().is_some_and(|first| first.is_empty()) {
            pieces.remove(0);
        }
        Parts::new(self, pieces)
    }

    /// Splits this text at matches of the pattern into at most `n` pieces.
    pub fn splitn<'p>(&self, n: usize, pat: impl TextPattern<'p>) -> Parts<'_> {
        if n == 0 {
            return Parts::new(self, Vec::new());
        }
        let mut matches = self.match_ranges(&mut pat.into_matcher());
        matches.truncate(n - 1);
        Parts::new(self, between(self.len(), &matches))
    }

    /// Splits this text at matches of the pattern from the right into at
    /// most `n` pieces.
    pub fn rsplitn<'p>(&self, n: usize, pat: impl TextPattern<'p>) -> Parts<'_> {
        if n == 0 {
            return Parts::new(self, Vec::new());
        }
        let mut matches = self.rmatch_ranges(&mut pat.into_matcher());
        matches.truncate(n - 1);
        Parts::new(self, between_rev(self.len(), &matches))
    }

    /// Splits this text at the first match of the pattern.
    pub fn split_once<'p>(&self, pat: impl TextPattern<'p>) -> Option<(&TextStr, &TextStr)> {
        let found = self.match_ranges(&mut pat.into_matcher()).into_iter().next()?;
        Some((&self[..found.start], &self[found.end..]))
    }

    /// Splits this text at the last match of the pattern.
    pub fn rsplit_once<'p>(&self, pat: impl TextPattern<'p>) -> Option<(&TextStr, &TextStr)> {
        let found = self.rmatch_ranges(&mut pat.into_matcher()).into_iter().next()?;
        Some((&self[..found.start], &self[found.end..]))
    }

    /// Returns the matches of the pattern in this text.
    #[inline]
    pub fn matches<'p>(&self, pat: impl TextPattern<'p>) -> Parts<'_> {
        Parts::new(self, self.match_ranges(&mut pat.into_matcher()))
    }

    /// Returns the matches of the pattern in this text, from the right.
    #[inline]
    pub fn rmatches<'p>(&self, pat: impl TextPattern<'p>) -> Parts<'_> {
        Parts::new(self, self.rmatch_ranges(&mut pat.into_matcher()))
    }

    /// Returns the matches of the pattern in this text, with the byte index
    /// of each.
    #[inline]
    pub fn match_indices<'p>(&self, pat: impl TextPattern<'p>) -> PartIndices<'_> {
        PartIndices(self.matches(pat))
    }

    /// Returns the matches of the pattern in this text with the byte index of
    /// each, from the right.
    #[inline]
    pub fn rmatch_indices<'p>(&self, pat: impl TextPattern<'p>) -> PartIndices<'_> {
        PartIndices(self.rmatches(pat))
    }

    /// Removes a match of the pattern from the start of this text, if there
    /// is one.
    #[inline]
    pub fn strip_prefix<'p>(&self, prefix: impl TextPattern<'p>) -> Option<&TextStr> {
        self.prefix_len(&mut prefix.into_matcher()).map(|len| &self[len..])
    }

    /// Removes a match of the pattern from the end of this text, if there is
    /// one.
    #[inline]
    pub fn strip_suffix<'p>(&self, suffix: impl TextPattern<'p>) -> Option<&TextStr> {
        self.suffix_start(&mut suffix.into_matcher()).map(|start| &self[..start])
    }

    /// Returns this text without a match of the pattern at the start.
    #[inline]
    pub fn trim_prefix<'p>(&self, prefix: impl TextPattern<'p>) -> &TextStr {
        self.strip_prefix(prefix).unwrap_or(self)
    }

    /// Returns this text without a match of the pattern at the end.
    #[inline]
    pub fn trim_suffix<'p>(&self, suffix: impl TextPattern<'p>) -> &TextStr {
        self.strip_suffix(suffix).unwrap_or(self)
    }

    // Remove every match of a pattern from the start of this text.
    fn trim_start_with(&self, matcher: &mut Matcher<'_>) -> &TextStr {
        let mut text = self;
        while let Some(len) = text.prefix_len(matcher).filter(|&len| len > 0) {
            text = &text[len..];
        }
        text
    }

    // Remove every match of a pattern from the end of this text.
    fn trim_end_with(&self, matcher: &mut Matcher<'_>) -> &TextStr {
        let mut text = self;
        while let Some(start) = text.suffix_start(matcher).filter(|&start| start < text.len()) {
            text = &text[..start];
        }
        text
    }

    /// Returns this text without any matches of the pattern at the start.
    #[inline]
    pub fn trim_start_matches<'p>(&self, pat: impl TextPattern<'p>) -> &TextStr {
        self.trim_start_with(&mut pat.into_matcher())
    }

    /// Returns this text without any matches of the pattern at the end.
    #[inline]
    pub fn trim_end_matches<'p>(&self, pat: impl TextPattern<'p>) -> &TextStr {
        self.trim_end_with(&mut pat.into_matcher())
    }

    /// Returns this text without any matches of the pattern at either end.
    pub fn trim_matches<'p>(&self, pat: impl TextPattern<'p>) -> &TextStr {
        let mut matcher = pat.into_matcher();
        self.trim_start_with(&mut matcher).trim_end_with(&mut matcher)
    }

    /// Replaces every match of the pattern with another string.
    #[inline]
    pub fn replace<'p>(&self, from: impl TextPattern<'p>, to: &str) -> Text {
        self.replacen(from, to, usize::MAX)
    }

    /// Replaces the first `count` matches of the pattern with another string.
    pub fn replacen<'p>(&self, from: impl TextPattern<'p>, to: &str, count: usize) -> Text {
        let mut matches = self.match_ranges(&mut from.into_matcher());
        matches.truncate(count);

        let mut result = String::with_capacity(self.len());
        for (i, piece) in between(self.len(), &matches).into_iter().enumerate() {
            if i > 0 {
                result.push_str(to);
            }
            result.push_str(&self.0[piece]);
        }
        Text::from(result)
    }

    // The methods of str which return part of the string return a &str,
    // which no longer ignores case.  These return a &TextStr.

    /// Returns this text without leading and trailing whitespace.
    #[inline]
    pub fn trim(&self) -> &TextStr {
        TextStr::new(self.0.trim())
    }

    /// Returns this text without leading whitespace.
    #[inline]
    pub fn trim_start(&self) -> &TextStr {
        TextStr::new(self.0.trim_start())
    }

    /// Returns this text without trailing whitespace.
    #[inline]
    pub fn trim_end(&self) -> &TextStr {
        TextStr::new(self.0.trim_end())
    }

    /// Returns this text without leading and trailing ASCII whitespace.
    #[inline]
    pub fn trim_ascii(&self) -> &TextStr {
        TextStr::new(self.0.trim_ascii())
    }

    /// Returns this text without leading ASCII whitespace.
    #[inline]
    pub fn trim_ascii_start(&self) -> &TextStr {
        TextStr::new(self.0.trim_ascii_start())
    }

    /// Returns this text without trailing ASCII whitespace.
    #[inline]
    pub fn trim_ascii_end(&self) -> &TextStr {
        TextStr::new(self.0.trim_ascii_end())
    }

    /// Splits this text by whitespace.
    #[inline]
    pub fn split_whitespace(&self) -> impl DoubleEndedIterator<Item = &TextStr> {
        self.0.split_whitespace().map(TextStr::new)
    }

    /// Splits this text by ASCII whitespace.
    #[inline]
    pub fn split_ascii_whitespace(&self) -> impl DoubleEndedIterator<Item = &TextStr> {
        self.0.split_ascii_whitespace().map(TextStr::new)
    }

    /// Returns the lines of this text.
    #[inline]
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
    #[inline]
    pub fn get<I: SliceIndex<str, Output = str>>(&self, index: I) -> Option<&TextStr> {
        self.0.get(index).map(TextStr::new)
    }

    /// Repeats this text `n` times.
    #[inline]
    pub fn repeat(&self, n: usize) -> Text {
        Text::from(self.0.repeat(n))
    }

    /// Case-sensitive equality check.
    ///
    /// Use this when you need exact matching instead of the default
    /// case-insensitive comparison.
    #[inline]
    pub fn eq_exact(&self, other: &str) -> bool {
        self.as_str() == other
    }
}

impl Deref for TextStr {
    type Target = str;

    #[inline]
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl fmt::Debug for TextStr {
    #[inline]
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl fmt::Display for TextStr {
    #[inline]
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
    #[inline]
    fn as_text(&self) -> &TextStr {
        TextStr::new(self)
    }
}

// A slice of a TextStr is a TextStr.
impl<I: SliceIndex<str, Output = str>> Index<I> for TextStr {
    type Output = TextStr;

    #[inline]
    fn index(&self, index: I) -> &TextStr {
        TextStr::new(&self.0[index])
    }
}

impl AsRef<str> for TextStr {
    #[inline]
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl AsRef<[u8]> for TextStr {
    #[inline]
    fn as_ref(&self) -> &[u8] {
        self.0.as_bytes()
    }
}

impl AsRef<OsStr> for TextStr {
    #[inline]
    fn as_ref(&self) -> &OsStr {
        self.0.as_ref()
    }
}

impl AsRef<Path> for TextStr {
    #[inline]
    fn as_ref(&self) -> &Path {
        self.0.as_ref()
    }
}

impl Default for &TextStr {
    #[inline]
    fn default() -> Self {
        TextStr::from_static("")
    }
}

impl AsRef<TextStr> for TextStr {
    #[inline]
    fn as_ref(&self) -> &TextStr {
        self
    }
}

impl AsRef<TextStr> for str {
    #[inline]
    fn as_ref(&self) -> &TextStr {
        TextStr::new(self)
    }
}

impl AsRef<TextStr> for String {
    #[inline]
    fn as_ref(&self) -> &TextStr {
        TextStr::new(self)
    }
}

impl ToOwned for TextStr {
    type Owned = Text;

    #[inline]
    fn to_owned(&self) -> Text {
        Text::new(&self.0)
    }
}

// TextStr must compare, order and hash exactly as Text does.
impl PartialEq for TextStr {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        self.unicase() == other.unicase()
    }
}

impl Eq for TextStr {}

impl PartialOrd for TextStr {
    #[inline]
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for TextStr {
    #[inline]
    fn cmp(&self, other: &Self) -> Ordering {
        self.unicase().cmp(&other.unicase())
    }
}

impl Hash for TextStr {
    #[inline]
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.unicase().hash(state);
    }
}

const fn assert_send_sync_static<T: Send + Sync + ?Sized + 'static>() {}
const _: () = {
    assert_send_sync_static::<Text>();
    assert_send_sync_static::<ArcStrOwner>();
    assert_send_sync_static::<Folded>();
    assert_send_sync_static::<Matcher<'static>>();
    assert_send_sync_static::<TextStr>();
    assert_send_sync_static::<Parts<'static>>();
    assert_send_sync_static::<PartIndices<'static>>();
};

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

    fn parts<'a>(pieces: impl Iterator<Item = &'a TextStr>, fold: bool) -> Vec<String> {
        pieces.map(|piece| part(piece, fold)).collect()
    }

    fn part(piece: &TextStr, fold: bool) -> String {
        if fold { piece.to_ascii_lowercase() } else { piece.to_string() }
    }

    fn strs<'a>(pieces: impl Iterator<Item = &'a str>) -> Vec<String> {
        pieces.map(String::from).collect()
    }

    // Check every method which takes a pattern against the same method of
    // str: the TextStr `$t` with the pattern `$tp` must give what the str `$s`
    // gives with the pattern `$sp`.  If `$fold` is true, the str and its
    // pattern are the same strings in lower case, and the parts of the text
    // are compared in lower case too.  (For ASCII, folding case is
    // to_ascii_lowercase(), which doesn't move anything.)
    macro_rules! check_pattern_methods {
        ($t:expr, $tp:expr, $s:expr, $sp:expr, $fold:expr, $case:expr) => {{
            let (t, s, fold, case): (&TextStr, &str, bool, &str) = ($t, $s, $fold, $case);

            assert_eq!(t.contains($tp), s.contains($sp), "contains: {case}");
            assert_eq!(t.starts_with($tp), s.starts_with($sp), "starts_with: {case}");
            assert_eq!(t.ends_with($tp), s.ends_with($sp), "ends_with: {case}");
            assert_eq!(t.find($tp), s.find($sp), "find: {case}");
            assert_eq!(t.rfind($tp), s.rfind($sp), "rfind: {case}");
            assert_eq!(parts(t.split($tp), fold), strs(s.split($sp)), "split: {case}");
            assert_eq!(parts(t.split($tp).rev(), fold), strs(s.split($sp)).into_iter().rev().collect::<Vec<_>>(), "split, reversed: {case}");
            assert_eq!(parts(t.split_inclusive($tp), fold), strs(s.split_inclusive($sp)), "split_inclusive: {case}");
            assert_eq!(parts(t.rsplit($tp), fold), strs(s.rsplit($sp)), "rsplit: {case}");
            assert_eq!(parts(t.split_terminator($tp), fold), strs(s.split_terminator($sp)), "split_terminator: {case}");
            assert_eq!(parts(t.rsplit_terminator($tp), fold), strs(s.rsplit_terminator($sp)), "rsplit_terminator: {case}");
            assert_eq!(
                t.split_once($tp).map(|(a, b)| (part(a, fold), part(b, fold))),
                s.split_once($sp).map(|(a, b)| (a.to_string(), b.to_string())),
                "split_once: {case}"
            );
            assert_eq!(
                t.rsplit_once($tp).map(|(a, b)| (part(a, fold), part(b, fold))),
                s.rsplit_once($sp).map(|(a, b)| (a.to_string(), b.to_string())),
                "rsplit_once: {case}"
            );
            assert_eq!(parts(t.matches($tp), fold), strs(s.matches($sp)), "matches: {case}");
            assert_eq!(parts(t.rmatches($tp), fold), strs(s.rmatches($sp)), "rmatches: {case}");
            assert_eq!(t.matches($tp).len(), s.matches($sp).count(), "matches, len: {case}");
            assert_eq!(
                t.match_indices($tp).map(|(i, _)| i).collect::<Vec<_>>(),
                s.match_indices($sp).map(|(i, _)| i).collect::<Vec<_>>(),
                "match_indices: {case}"
            );
            assert_eq!(
                t.rmatch_indices($tp).map(|(i, _)| i).collect::<Vec<_>>(),
                s.rmatch_indices($sp).map(|(i, _)| i).collect::<Vec<_>>(),
                "rmatch_indices: {case}"
            );
            assert_eq!(t.strip_prefix($tp).map(|rest| part(rest, fold)), s.strip_prefix($sp).map(String::from), "strip_prefix: {case}");
            assert_eq!(t.strip_suffix($tp).map(|rest| part(rest, fold)), s.strip_suffix($sp).map(String::from), "strip_suffix: {case}");
            assert_eq!(part(t.trim_start_matches($tp), fold), s.trim_start_matches($sp), "trim_start_matches: {case}");
            assert_eq!(part(t.trim_end_matches($tp), fold), s.trim_end_matches($sp), "trim_end_matches: {case}");
            assert_eq!(part(&t.replace($tp, "-"), fold), s.replace($sp, "-"), "replace: {case}");

            for n in 0..5 {
                assert_eq!(parts(t.splitn(n, $tp), fold), strs(s.splitn(n, $sp)), "splitn({n}): {case}");
                assert_eq!(parts(t.rsplitn(n, $tp), fold), strs(s.rsplitn(n, $sp)), "rsplitn({n}): {case}");
                assert_eq!(part(&t.replacen($tp, "-", n), fold), s.replacen($sp, "-", n), "replacen({n}): {case}");
            }
        }};
    }

    const TEXTS: [&str; 17] =
        ["", "a", "AbcABCabc", "aaa", "AAAA", "xAAx", "a,b,,C,", ",a,", ",", ",,", "Hello World", "abAB", "aXbxC", "XX", "MissISSippi", " a  B ", "A;b,C"];

    #[test]
    fn test_string_patterns_agree_with_str() {
        let patterns = ["", "a", "A", "aa", "AB", "bC", ",", "x", "ss", "iSS", "ISSI", "abc", "z", "xx", "Hello World", "hello world!"];

        for text in TEXTS {
            for pat in patterns {
                let (lower_text, lower_pat) = (text.to_ascii_lowercase(), pat.to_ascii_lowercase());
                let case = format!("text {text:?}, pattern {pat:?}");

                check_pattern_methods!(TextStr::new(text), pat, &lower_text, lower_pat.as_str(), true, &case);
                assert_eq!(TextStr::new(text).trim_prefix(pat).to_ascii_lowercase(), lower_text.trim_prefix(lower_pat.as_str()), "trim_prefix: {case}");
                assert_eq!(TextStr::new(text).trim_suffix(pat).to_ascii_lowercase(), lower_text.trim_suffix(lower_pat.as_str()), "trim_suffix: {case}");

                // The other kinds of string are the same pattern.
                let (string, as_text) = (String::from(pat), Text::new(pat));
                assert_eq!(TextStr::new(text).find(&string), lower_text.find(&lower_pat), "find, &String: {case}");
                assert_eq!(TextStr::new(text).find(&as_text), lower_text.find(&lower_pat), "find, &Text: {case}");
                assert_eq!(TextStr::new(text).find(TextStr::new(pat)), lower_text.find(&lower_pat), "find, &TextStr: {case}");
            }
        }
    }

    #[test]
    fn test_char_patterns_agree_with_str() {
        for text in TEXTS {
            for pat in ['a', 'A', ',', 'x', 'S', 'z', ' '] {
                let (lower_text, lower_pat) = (text.to_ascii_lowercase(), pat.to_ascii_lowercase());
                let case = format!("text {text:?}, pattern {pat:?}");

                check_pattern_methods!(TextStr::new(text), pat, &lower_text, lower_pat, true, &case);
                assert_eq!(TextStr::new(text).trim_matches(pat).to_ascii_lowercase(), lower_text.trim_matches(lower_pat), "trim_matches: {case}");
            }
        }
    }

    #[test]
    fn test_char_set_patterns_agree_with_str() {
        for text in TEXTS {
            for pat in [['a', ','], ['X', 'B'], [';', ' '], ['z', 'Z']] {
                let (lower_text, lower_pat) = (text.to_ascii_lowercase(), pat.map(|c| c.to_ascii_lowercase()));
                let case = format!("text {text:?}, pattern {pat:?}");

                check_pattern_methods!(TextStr::new(text), pat, &lower_text, lower_pat, true, &case);
                check_pattern_methods!(TextStr::new(text), &pat, &lower_text, &lower_pat, true, &case);
                check_pattern_methods!(TextStr::new(text), &pat[..], &lower_text, &lower_pat[..], true, &case);
                assert_eq!(TextStr::new(text).trim_matches(pat).to_ascii_lowercase(), lower_text.trim_matches(lower_pat), "trim_matches: {case}");
            }
        }
    }

    #[test]
    fn test_function_patterns_agree_with_str() {
        // A function is given the characters as they are, so nothing is folded.
        for text in TEXTS {
            let case = format!("text {text:?}");

            check_pattern_methods!(TextStr::new(text), char::is_uppercase, text, char::is_uppercase, false, &case);
            check_pattern_methods!(TextStr::new(text), char::is_whitespace, text, char::is_whitespace, false, &case);
            check_pattern_methods!(TextStr::new(text), |c| c == ',' || c == 'a', text, |c| c == ',' || c == 'a', false, &case);
            assert_eq!(TextStr::new(text).trim_matches(char::is_whitespace).as_str(), text.trim_matches(char::is_whitespace), "trim_matches: {case}");
        }

        // A closure may borrow, and keep state.
        let stops = String::from(",;");
        let mut calls = 0;
        let pieces: Vec<&TextStr> = TextStr::new("a,b;c")
            .split(|c| {
                calls += 1;
                stops.contains(c)
            })
            .collect();
        assert_eq!(pieces, ["a", "b", "c"].map(TextStr::new));
        assert_eq!(calls, 5);
    }

    #[test]
    fn test_parts_iterator() {
        let text = Text::new("a, B, c");
        let mut pieces = text.split(", ");

        assert_eq!(pieces.len(), 3);
        assert_eq!(pieces.next().map(TextStr::as_str), Some("a"));
        assert_eq!(pieces.next_back().map(TextStr::as_str), Some("c"));
        assert_eq!(pieces.len(), 1);
        assert!(pieces.next() == Some(TextStr::new("b")));
        assert!(pieces.next().is_none());
        assert!(pieces.next().is_none());

        let found: Vec<(usize, &str)> = text.match_indices(char::is_alphabetic).rev().map(|(i, found)| (i, found.as_str())).collect();
        assert_eq!(found, [(6, "c"), (3, "B"), (0, "a")]);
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

        // A character folds too, and can become more than one.
        assert_eq!(text.find('\u{df}'), Some(4));
        assert!(text.split('\u{c9}').count() == 1);
        assert_eq!(Text::new("\u{c9}t\u{e9}").matches('\u{c9}').count(), 2);
        assert_eq!(Text::new("\u{c9}t\u{e9}").split(['\u{e9}', 'T']).count(), 4);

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
        assert_eq!(text.find('w'), Some(6));
        assert_eq!(text.as_str().find('w'), None);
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
    fn test_compare_with_every_kind_of_string() {
        let text = Text::new("Hello");
        let part = TextStr::new("Hello");
        let (string, boxed, shared) = (String::from("HELLO"), Box::<str>::from("HELLO"), Arc::<str>::from("HELLO"));
        let cow = Cow::Borrowed("HELLO");

        // Equality, either way round.
        assert!(text == "HELLO" && "HELLO" == text);
        assert!(text == *"HELLO" && *"HELLO" == text);
        assert!(text == string && string == text);
        assert!(text == boxed && boxed == text);
        assert!(text == shared && shared == text);
        assert!(text == cow && cow == text);
        assert!(text == *part && *part == text);
        assert!(text == part && part == text);
        assert!(*part == "HELLO" && "HELLO" == *part);
        assert!(*part == *"HELLO" && *"HELLO" == *part);
        assert!(*part == string && string == *part);
        assert!(*part == boxed && boxed == *part);
        assert!(*part == shared && shared == *part);
        assert!(*part == cow && cow == *part);
        assert!(part == string && string == part);
        assert!(text != "Help" && *part != "Help");

        // Order ignores case too.
        assert!(text < "help");
        assert!(text < "HELP");
        assert!(text > "HELL");
        assert!(text >= "hello");
        assert!(text <= "HELLO");
        assert!("apple" < text);
        assert!("ZEBRA" > text);
        assert!(text < string.clone() + "!");
        assert!(*part < *"ZEBRA");
        assert!(*part > "apple");
        assert_eq!(text.partial_cmp("hello"), Some(Ordering::Equal));

        // In a list.
        assert!(vec![Text::new("a"), Text::new("B")] == vec!["A", "b"]);
        let mut names = vec![Text::new("bob"), Text::new("Alice"), Text::new("CAROL")];
        names.sort();
        assert!(names == ["alice", "BOB", "carol"]);
        assert!(names.iter().any(|name| name == "Bob"));
    }

    #[test]
    fn test_build_a_text() {
        // From any kind of string.
        let string = String::from("Hello");
        assert!(Text::from(&string).eq_exact("Hello"));
        assert!(Text::from(Box::<str>::from("Hello")).eq_exact("Hello"));
        assert!(Text::from(Cow::Borrowed("Hello")).eq_exact("Hello"));
        assert!(Text::from(&Text::new("Hello")).eq_exact("Hello"));
        assert!(Text::from(TextStr::new("Hello")).eq_exact("Hello"));
        assert!(Text::from('H').eq_exact("H"));
        assert!(Text::from('\u{e9}').eq_exact("\u{e9}"));
        assert!("Hello".parse::<Text>().unwrap().eq_exact("Hello"));
        assert!(TextStr::new("Hello").to_text().eq_exact("Hello"));

        // Collected.
        assert!("Hello".chars().collect::<Text>().eq_exact("Hello"));
        assert!(['H', 'i'].iter().collect::<Text>().eq_exact("Hi"));
        assert!(["Hel", "lo"].into_iter().collect::<Text>().eq_exact("Hello"));
        assert!(vec![String::from("Hel"), String::from("lo")].into_iter().collect::<Text>().eq_exact("Hello"));
        assert!([Text::new("Hel"), Text::new("lo")].iter().collect::<Text>().eq_exact("Hello"));
        assert!(Text::new("a,b,c").split(',').collect::<Text>().eq_exact("abc"));

        // Joined.
        assert!(Text::join(["a", "b", "c"], ", ").eq_exact("a, b, c"));
        assert!(Text::join(&[Text::new("a"), Text::new("b")], "-").eq_exact("a-b"));
        assert!(Text::join(Text::new("a b  c").split_whitespace(), "+").eq_exact("a+b+c"));
        assert!(Text::join(Vec::<String>::new(), ", ").is_empty());

        // Formatted.
        let name = "World";
        assert!(format_text!("Hello, {name}!").eq_exact("Hello, World!"));
    }

    #[test]
    fn test_add() {
        let (hello, world) = (Text::new("Hello"), Text::new("World"));

        assert!((&hello + &world).eq_exact("HelloWorld"));
        assert!((&hello + ", ").eq_exact("Hello, "));
        assert!((&hello + &String::from("!")).eq_exact("Hello!"));
        assert!((&hello + &world[..1]).eq_exact("HelloW"));
        assert!(("Oh, " + &hello).eq_exact("Oh, Hello"));
        assert!(("Oh, " + &hello[..4]).eq_exact("Oh, Hell"));
        assert!((&hello[..3] + "p").eq_exact("Help"));
        assert!((hello.clone() + " " + &world + "!").eq_exact("Hello World!"));

        let mut text = hello.clone();
        text += ", ";
        text += &world;
        assert!(text.eq_exact("Hello, World"));
        assert!(hello.eq_exact("Hello")); // the clone was not changed
    }

    #[test]
    fn test_convert_from_text() {
        let text = Text::new("Hello");

        assert_eq!(String::from(&text), "Hello");
        assert_eq!(String::from(&text[..4]), "Hell");
        assert_eq!(&*Box::<str>::from(text.clone()), "Hello");
        assert_eq!(&*Box::<str>::from(&text[1..]), "ello");
        assert_eq!(&*Arc::<str>::from(&text[1..]), "ello");
        assert!(matches!(Cow::<str>::from(&text), Cow::Borrowed("Hello")));
        assert!(matches!(Cow::<str>::from(&text[..1]), Cow::Borrowed("H")));
        assert!(matches!(Cow::<str>::from(text.clone()), Cow::Owned(_)));

        // A Cow of TextStr borrows a TextStr or owns a Text.
        let borrowed: Cow<'_, TextStr> = Cow::from(&text);
        let owned: Cow<'_, TextStr> = Cow::from(text.clone());
        assert!(matches!(borrowed, Cow::Borrowed(_)) && matches!(owned, Cow::Owned(_)));
        assert!(*borrowed == "HELLO" && *owned == "HELLO");
        assert!(borrowed.into_owned().eq_exact("Hello"));

        // As a path or a file name.
        assert_eq!(Path::new(&text), Path::new("Hello"));
        assert_eq!(Path::new(&text[..4]).file_name(), Some(OsStr::new("Hell")));
    }

    // Is one string stored inside the other, and not a copy of it?
    fn shares(part: &str, whole: &str) -> bool {
        let (part, whole) = (part.as_bytes().as_ptr_range(), whole.as_bytes().as_ptr_range());
        whole.start <= part.start && part.end <= whole.end
    }

    #[test]
    fn test_slices_share_the_buffer() {
        let text = Text::new("Hello, World");

        let hello = text.slice(0..5);
        let world = text.slice_from(7);
        let start = text.slice_to(5);
        assert!(hello.eq_exact("Hello") && world.eq_exact("World") && start.eq_exact("Hello"));
        assert!(shares(&hello, &text) && shares(&world, &text) && shares(&start, &text));

        // A slice still ignores case, and outlives the text it came from.
        assert!(world == "WORLD");
        drop(text);
        assert!(hello == "hello");

        // A borrowed part becomes a Text of its own without being copied.
        let text = Text::new("  alpha, BETA  ");
        let beta = text.slice_ref(text.trim().split(", ").next_back().unwrap());
        assert!(beta.eq_exact("BETA") && shares(&beta, &text));
        let parts: Vec<Text> = text.trim().split(", ").map(|part| text.slice_ref(part)).collect();
        drop(text);
        assert!(parts == ["ALPHA", "beta"]);

        // to_text() copies; a clone shares.
        let text = Text::new("Hello");
        assert!(!shares(&text[..2].to_text(), &text));
        assert!(shares(&text.clone(), &text));
        assert!(shares(&Text::from(&text), &text));
    }

    #[test]
    #[should_panic]
    fn test_slice_ref_of_another_string() {
        let _ = Text::new("Hello").slice_ref("Hello");
    }

    #[test]
    fn test_take_over_without_copying() {
        let string = String::from("Hello, World");
        let ptr = string.as_ptr();
        assert_eq!(Text::from(string).as_ptr(), ptr);

        let boxed = Box::<str>::from("Hello, World");
        let ptr = boxed.as_ptr();
        assert_eq!(Text::from(boxed).as_ptr(), ptr);

        let shared = Arc::<str>::from("Hello, World");
        let text = Text::from(shared.clone());
        assert_eq!(text.as_ptr(), shared.as_ptr());
        assert_eq!(Arc::strong_count(&shared), 2);
        drop(text);
        assert_eq!(Arc::strong_count(&shared), 1);

        assert_eq!(Text::from(Cow::<str>::Owned(String::from("Hello"))), "hello");
        assert_eq!(Text::from_static("Hello").as_ptr(), "Hello".as_ptr());
    }

    #[test]
    fn test_bytes() {
        let text = Text::new("Hello");

        assert_eq!(text.as_bytestring(), "Hello");
        assert_eq!(&text.as_bytes()[..], b"Hello");
        assert_eq!(AsRef::<Bytes>::as_ref(&text).len(), 5);
        assert_eq!(ByteString::from(text.clone()), "Hello");
        assert_eq!(&text.clone().into_bytes()[..], b"Hello");
        let from_bytestring = Text::from(ByteString::from_static("Hello"));
        assert!(from_bytestring == text);

        assert!(Text::try_from(Bytes::from_static(b"Hello")).unwrap() == text);
        assert!(Text::try_from(BytesMut::from(&b"Hello"[..])).unwrap() == text);
        assert!(Text::try_from(&b"Hello"[..]).unwrap() == text);
        assert!(Text::try_from(b"Hello".to_vec()).unwrap() == text);
        assert!(Text::try_from(*b"Hello").unwrap() == text);
        assert!(Text::try_from(b"Hello").unwrap() == text);
        assert!(Text::try_from(&b"\xc9cole"[..]).is_err()); // ISO Latin-1, not UTF-8
    }

    #[test]
    fn test_text_constants() {
        const DEFAULT: Text = Text::from_static_ascii("default");
        const ERIC: Text = Text::from_static_unicode("\u{c9}ric");

        assert!(DEFAULT == "DEFAULT" && DEFAULT == Text::new("Default"));
        assert!(ERIC == "\u{e9}RIC" && ERIC == Text::new("\u{e9}ric"));

        // A constant must compare and hash as the same text made any other way.
        assert_eq!(hash_of(&DEFAULT), hash_of(&Text::new("DEFAULT")));
        assert_eq!(hash_of(&ERIC), hash_of(&Text::new("\u{c9}RIC")));
        assert_eq!(hash_of(&DEFAULT), hash_of(TextStr::new("Default")));
        assert_eq!(hash_of(&Text::default()), hash_of(&Text::new("")));
        assert!(Text::default().is_empty() && Text::new("").is_empty());
    }

    #[test]
    fn test_serde() {
        fn assert_serde<T: ::serde::Serialize + ::serde::de::DeserializeOwned>() {}
        assert_serde::<Text>();
    }

    #[test]
    fn test_constants() {
        const DEFAULT: &TextStr = TextStr::from_static("default");
        static KEYWORDS: [&TextStr; 2] = [TextStr::from_static("me"), TextStr::from_static("A")];

        assert!(Text::new("DEFAULT") == DEFAULT);
        assert!(KEYWORDS.contains(&TextStr::new("ME")));
        assert!(KEYWORDS.contains(&&*Text::new("a")));
        assert!(<&TextStr>::default().is_empty());
        assert!(Text::default().is_empty());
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
