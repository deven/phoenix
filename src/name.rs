// -*- Rust -*-
//
// Name class interface.
//
// Copyright 1992-2021 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

use crate::session::Session;
use crate::string::length;
use crate::text::{AsText, Text, TextStr};
use crate::user::{USER_MANAGER, User};
use std::borrow::Borrow;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::ops::Deref;
use std::sync::Arc;
use unicase::UniCase;

// The name (pseudo) of a session, with its blurb if it has one.  A Name
// never changes; a session gets a new one when its name or blurb changes.
//
// Name is a handle, which is cheap to clone.  Beware that it derefs to the
// name with the blurb, as a str: compare a Name itself (name == other), which
// compares the names alone, and not what it derefs to (*name == other).
#[derive(Clone, Debug)]
pub struct Name(pub Arc<NameInner>);

#[derive(Debug)]
pub struct NameInner {
    pub user: Option<User>,   // User owning this session, if any.
    pub session_id: usize,    // ID of session this name refers to.  (0 if none.)
    pub reserved: bool,       // Is this one of the user's reserved names?
    pub name_blurb: Text,     // Name with the blurb, e.g. "Name [blurb]".
    pub name_len: usize,      // Length of the name alone.
    pub column_display: Text, // Name with the blurb, formatted for a column.
}

impl Name {
    // Create a `Name` with a blurb.
    pub fn new(name: impl AsRef<str>, blurb: impl AsRef<str>) -> Self {
        Self::with_owner(None, 0, name.as_ref(), Some(blurb.as_ref()))
    }

    // Create a `Name` with no blurb.
    pub fn with_name_only(name: impl AsRef<str>) -> Self {
        Self::with_owner(None, 0, name.as_ref(), None)
    }

    // Create the `Name` of a session.
    pub fn for_session(s: &Session, name: &str, blurb: Option<&str>) -> Self {
        Self::with_owner(s.user(), s.id(), name, blurb)
    }

    // Create a `Name` for a session of a user.
    fn with_owner(user: Option<User>, session_id: usize, name: &str, blurb: Option<&str>) -> Self {
        let reserved = user.as_ref().is_some_and(|user| USER_MANAGER.find_reserved(name).is_some_and(|(_, u)| *user == u));
        let name_blurb = match blurb {
            Some(blurb) => Text::from(format!("{name} [{blurb}]")),
            None => Text::new(name),
        };
        let name_len = name.len();
        let column_display = Self::format_column_display(name_blurb.as_str());

        Name(Arc::new(NameInner { user, session_id, reserved, name_blurb, name_len, column_display }))
    }

    // Check if this name refers to the same session as the given session
    // (regardless of renaming), or to another session of the same user under
    // the same reserved name.
    pub fn matches(&self, s: &Session) -> bool {
        // A name always refers to its own session, even after renaming.
        if self.0.session_id == s.id() {
            return true;
        }

        // One of a user's reserved names also refers to the user's other
        // sessions while they are using the same reserved name.  (Not other
        // names, even if also reserved by the user, since that would reveal
        // which names belong to the same user.  Guests have no reserved names.)
        let other = s.name();
        self.0.reserved && self.0.user == s.user() && other.0.reserved && *self == other
    }

    // Is this the same Name object?  (Lists of names hold each object once, like
    // the C++ Set<Name>.)
    pub fn same(&self, other: &Name) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    // Format the name and blurb for column display.
    fn format_column_display(name_blurb: &str) -> Text {
        if length(name_blurb) > 33 { Text::from(format!("{name_blurb:<32.32}+ ")) } else { Text::from(format!("{name_blurb:<33} ")) }
    }

    // Get just the name without the blurb.
    pub fn name(&self) -> &str {
        &self.0.name_blurb[..self.0.name_len]
    }

    // Get just the blurb, if any.
    pub fn blurb(&self) -> Option<&str> {
        if self.has_blurb() {
            let start = self.0.name_len + 2; // skip name and " ["
            let end = self.0.name_blurb.len() - 1; // drop trailing ']'
            Some(&self.0.name_blurb[start..end])
        } else {
            None
        }
    }

    // Check if this `Name` has a blurb.
    pub fn has_blurb(&self) -> bool {
        self.0.name_blurb.len() > self.0.name_len
    }

    // Get the name with the blurb, or "you" for the one being told.
    pub fn you(&self, you: bool) -> &str {
        if you { "you" } else { self.0.name_blurb.as_str() }
    }

    // Get the name with the blurb.
    pub fn name_blurb(&self) -> &Text {
        &self.0.name_blurb
    }

    // Get the name and blurb formatted for column display.
    pub fn column_display(&self) -> &Text {
        &self.0.column_display
    }

    // Get the name with the blurb as &str.
    pub fn as_str(&self) -> &str {
        self.0.name_blurb.as_str()
    }
}

impl fmt::Display for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.name_blurb.fmt(f)
    }
}

impl Deref for Name {
    type Target = str;

    fn deref(&self) -> &Self::Target {
        self.0.name_blurb.as_str()
    }
}

impl AsRef<str> for Name {
    fn as_ref(&self) -> &str {
        self.0.name_blurb.as_str()
    }
}

// Names are equal if the names alone are, ignoring case; the blurb is not
// compared.
impl PartialEq for Name {
    fn eq(&self, other: &Self) -> bool {
        UniCase::new(self.name()) == UniCase::new(other.name())
    }
}

impl Eq for Name {}

// A Name compares with text by the name alone, as it does with another Name.
impl PartialEq<TextStr> for Name {
    fn eq(&self, other: &TextStr) -> bool {
        self.name().as_text() == other
    }
}

impl PartialEq<Name> for TextStr {
    fn eq(&self, other: &Name) -> bool {
        self == other.name().as_text()
    }
}

impl PartialEq<Text> for Name {
    fn eq(&self, other: &Text) -> bool {
        self.name().as_text() == &**other
    }
}

impl PartialEq<Name> for Text {
    fn eq(&self, other: &Name) -> bool {
        &**self == other.name().as_text()
    }
}

impl PartialEq<str> for Name {
    fn eq(&self, other: &str) -> bool {
        self.name().as_text() == other.as_text()
    }
}

impl PartialEq<&str> for Name {
    fn eq(&self, other: &&str) -> bool {
        self.name().as_text() == other.as_text()
    }
}

// A set or map keyed by Name can be searched with the name alone, as text.
// (Not with a str, which doesn't compare or hash as a Name does.)
impl Borrow<TextStr> for Name {
    fn borrow(&self) -> &TextStr {
        self.name().as_text()
    }
}

impl Hash for Name {
    fn hash<H: Hasher>(&self, state: &mut H) {
        UniCase::new(self.name()).hash(state);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_name_with_blurb() {
        let name = Name::new("Alice", "away for lunch");

        assert_eq!(name.name(), "Alice");
        assert_eq!(name.blurb(), Some("away for lunch"));
        assert!(name.has_blurb());
        assert_eq!(name.as_str(), "Alice [away for lunch]");
        assert_eq!(name.to_string(), "Alice [away for lunch]");
        assert_eq!(name.column_display().as_str(), "Alice [away for lunch]            ");
    }

    #[test]
    fn test_name_only() {
        let name = Name::with_name_only("Alice");

        assert_eq!(name.name(), "Alice");
        assert_eq!(name.blurb(), None);
        assert!(!name.has_blurb());
        assert_eq!(name.as_str(), "Alice");
    }

    #[test]
    fn test_empty_blurb() {
        let name = Name::new("Alice", "");

        assert_eq!(name.blurb(), Some(""));
        assert!(name.has_blurb());
        assert_eq!(name.as_str(), "Alice []");
    }

    #[test]
    fn test_equality_ignores_case_and_blurb() {
        assert_eq!(Name::new("Alice", "one"), Name::with_name_only("ALICE"));
        assert_eq!(Name::with_name_only("\u{c9}ric"), Name::with_name_only("\u{e9}RIC"));
        assert_ne!(Name::with_name_only("Alice"), Name::with_name_only("Alice2"));
    }

    #[test]
    fn test_compare_with_text() {
        let name = Name::new("Alice", "away");

        assert!(name == Text::new("ALICE"));
        assert!(Text::new("alice") == name);
        assert!(name == *TextStr::new("alice"));
        assert!(name == "ALICE");
        assert!(name != "Alice [away]");
        assert!(name != Text::new("Bob"));
    }

    #[test]
    fn test_lookup_by_name() {
        use std::collections::HashSet;

        let mut names = HashSet::new();
        names.insert(Name::new("Alice", "away"));
        names.insert(Name::with_name_only("\u{c9}ric"));

        assert!(names.contains(TextStr::new("ALICE")));
        assert!(names.contains("\u{e9}RIC".as_text()));
        assert!(names.contains(&*Text::new("alice")));
        assert!(!names.contains(TextStr::new("Alice [away]")));
        assert!(names.contains(&Name::new("ALICE", "other")));
    }

    #[test]
    fn test_you() {
        let name = Name::new("Alice", "away");

        assert_eq!(name.you(false), "Alice [away]");
        assert_eq!(name.you(true), "you");
    }

    #[test]
    fn test_column_display() {
        // 33 characters fit in the column; 34 are cut to 32 and marked.
        let fits = Name::with_name_only("a".repeat(33));
        let long = Name::with_name_only("a".repeat(34));

        assert_eq!(fits.column_display().as_str(), "a".repeat(33) + " ");
        assert_eq!(long.column_display().as_str(), "a".repeat(32) + "+ ");

        // Characters are counted, not bytes. (ISO Latin-1 letters are two bytes.)
        let accented = Name::with_name_only("\u{e9}".repeat(33));
        assert_eq!(accented.column_display().as_str(), "\u{e9}".repeat(33) + " ");
    }
}
