// -*- Rust -*-
//
// Name class interface.
//
// Copyright 1992-2026 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

use crate::session::Session;
use crate::string::length;
use crate::text::{Text, TextStr, fold_case};
use crate::user::{USER_MANAGER, User};
use std::borrow::Borrow;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::ops::Deref;
use std::sync::Arc;

// The name (pseudo) of a session, with its blurb if it has one.  A Name never changes; a session gets a new one when
// its name or blurb changes.
//
// Name is a handle, which is cheap to clone.  Beware that it derefs to the name with the blurb, as a str: compare a
// Name itself (name == other), which compares the names alone, and not what it derefs to (*name == other).
#[derive(Clone, Debug)]
pub struct Name(pub Arc<NameInner>);

#[derive(Debug)]
pub struct NameInner {
    pub user_id: Option<usize>, // ID of user owning this session.  (The C++ code has a pointer to the user.)
    pub session_id: usize,      // ID of session this name refers to.  (0 if none.)
    pub reserved: bool,         // Is this one of the user's reserved names?
    pub name: Text,             // Name alone.
    pub folded: String,         // Name alone with its case folded, to search it.
    pub blurb: Option<Text>,    // Blurb alone, if any.
    pub name_blurb: Text,       // Name with the blurb, e.g. "Name [blurb]".
    pub column_display: Text,   // Name with the blurb, formatted for a column.
}

impl Name {
    // Create a `Name`, with a blurb or without one.  (The name and the blurb kept are parts of the name with the blurb,
    // which share its buffer.)
    pub fn new(name: impl AsRef<str>, blurb: Option<Text>) -> Self {
        Self::with_owner(None, 0, name, blurb)
    }

    // Create the `Name` of a session.
    pub fn for_session(s: &Session, name: impl AsRef<str>, blurb: Option<Text>) -> Self {
        Self::with_owner(s.user(), s.id(), name, blurb)
    }

    // Create a `Name` for a session of a user.
    pub fn with_owner(user: Option<User>, session_id: usize, name: impl AsRef<str>, blurb: Option<Text>) -> Self {
        let name = name.as_ref();
        let name_len = name.len();
        let reserved = user.as_ref().is_some_and(|user| USER_MANAGER.find_reserved(name).is_some_and(|(_, u)| *user == u));
        let user_id = user.map(|user| user.id());

        let (name_blurb, name, blurb) = if let Some(blurb) = blurb {
            let name_blurb = Text::from(format!("{name} [{blurb}]"));
            let name = name_blurb.slice_to(name_len);
            let blurb_start = name_len + 2; // skip name and " ["
            let blurb_end = name_blurb.len() - 1; // drop trailing ']'
            let blurb = Some(name_blurb.slice(blurb_start..blurb_end));
            (name_blurb, name, blurb)
        } else {
            let name = Text::new(name);
            let name_blurb = name.clone();
            (name_blurb, name, None)
        };

        let folded = fold_case(&name);
        let column_display = Self::format_column_display(name_blurb.as_str());

        Name(Arc::new(NameInner { user_id, session_id, reserved, name, folded, blurb, name_blurb, column_display }))
    }

    // Check if this name refers to the same session as the given session (regardless of renaming), or to another
    // session of the same user under the same reserved name.
    pub fn matches(&self, s: &Session) -> bool {
        // A name always refers to its own session, even after renaming.
        if self.0.session_id == s.id() {
            return true;
        }

        // One of a user's reserved names also refers to the user's other sessions while they are using the same
        // reserved name.  (Not other names, even if also reserved by the user, since that would reveal which names
        // belong to the same user.  Guests have no reserved names.)
        let other = s.name();
        self.0.reserved && self.0.user_id == s.user().map(|user| user.id()) && other.0.reserved && self.0.name == other.0.name
    }

    // Is this the same Name object?  (Lists of names hold each object once, like the C++ Set<Name>.)
    pub fn same(&self, other: &Name) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    // Format the name and blurb for column display.
    pub fn format_column_display(name_blurb: &str) -> Text {
        if length(name_blurb) > 33 { Text::from(format!("{name_blurb:<32.32}+ ")) } else { Text::from(format!("{name_blurb:<33} ")) }
    }

    // Get just the name without the blurb.
    pub fn name(&self) -> &Text {
        &self.0.name
    }

    // Get just the name with its case folded.
    pub fn folded(&self) -> &str {
        &self.0.folded
    }

    // Get just the blurb, if any.
    pub fn blurb(&self) -> Option<&Text> {
        self.0.blurb.as_ref()
    }

    // Check if this `Name` has a blurb.
    pub fn has_blurb(&self) -> bool {
        self.0.blurb.is_some()
    }

    // Get the name with the blurb, or "you" for the one being told.
    pub fn you(&self, you: bool) -> &str {
        if you { "you" } else { self.as_str() }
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

// Names are equal if the names alone are, ignoring case; the blurb is not compared.  They are ordered and hashed by the
// name alone too.
impl PartialEq for Name {
    fn eq(&self, other: &Self) -> bool {
        self.0.name == other.0.name
    }
}

impl Eq for Name {}

impl PartialOrd for Name {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Name {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.0.name.cmp(&other.0.name)
    }
}

impl Hash for Name {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.0.name.hash(state);
    }
}

// A Name compares with text by the name alone, as it does with another Name.
impl PartialEq<TextStr> for Name {
    fn eq(&self, other: &TextStr) -> bool {
        self.0.name == *other
    }
}

impl PartialEq<Name> for TextStr {
    fn eq(&self, other: &Name) -> bool {
        *self == other.0.name
    }
}

impl PartialEq<Text> for Name {
    fn eq(&self, other: &Text) -> bool {
        self.0.name == *other
    }
}

impl PartialEq<Name> for Text {
    fn eq(&self, other: &Name) -> bool {
        *self == other.0.name
    }
}

impl PartialEq<str> for Name {
    fn eq(&self, other: &str) -> bool {
        self.0.name == *other
    }
}

impl PartialEq<&str> for Name {
    fn eq(&self, other: &&str) -> bool {
        self.0.name == *other
    }
}

// A set or map keyed by Name can be searched with the name alone, as a Text or as borrowed text.  (Not with a str,
// which doesn't compare or hash as a Name does.)
impl Borrow<Text> for Name {
    fn borrow(&self) -> &Text {
        &self.0.name
    }
}

impl Borrow<TextStr> for Name {
    fn borrow(&self) -> &TextStr {
        &self.0.name
    }
}

impl AsRef<Text> for Name {
    fn as_ref(&self) -> &Text {
        self.name_blurb()
    }
}

const fn assert_send_sync_static<T: Send + Sync + 'static>() {}
const _: () = {
    assert_send_sync_static::<Name>();
    assert_send_sync_static::<NameInner>();
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::AsText;

    #[test]
    fn test_name_with_blurb() {
        let name = Name::new("Alice", Some(Text::new("away for lunch")));

        assert!(name.name().eq_exact("Alice"));
        assert!(name.blurb().is_some_and(|blurb| blurb.eq_exact("away for lunch")));
        assert!(name.has_blurb());
        assert_eq!(name.as_str(), "Alice [away for lunch]");
        assert_eq!(name.to_string(), "Alice [away for lunch]");
        assert_eq!(name.column_display().as_str(), "Alice [away for lunch]            ");
    }

    #[test]
    fn test_name_only() {
        let name = Name::new("Alice", None);

        assert!(name.name().eq_exact("Alice"));
        assert!(name.blurb().is_none());
        assert!(!name.has_blurb());
        assert_eq!(name.as_str(), "Alice");
    }

    #[test]
    fn test_parts_share_the_buffer() {
        // The name and the blurb are parts of the name with the blurb.
        let name = Name::new("Alice", Some(Text::new("away")));
        let whole = name.as_str().as_bytes().as_ptr_range();

        for part in [name.name(), name.blurb().unwrap()] {
            let part = part.as_str().as_bytes().as_ptr_range();
            assert!(whole.start <= part.start && part.end <= whole.end);
        }

        // Without a blurb, the name is the whole text.
        let name = Name::new("Alice", None);
        assert_eq!(name.name().as_ptr(), name.name_blurb().as_ptr());
    }

    #[test]
    fn test_order() {
        let mut names = [Name::new("bob", None), Name::new("Alice", Some(Text::new("z"))), Name::new("CAROL", None)];
        names.sort();
        assert!(names.iter().map(|name| name.name().as_str()).eq(["Alice", "bob", "CAROL"]));
    }

    #[test]
    fn test_empty_blurb() {
        let name = Name::new("Alice", Some(Text::new("")));

        assert!(name.blurb().is_some_and(|blurb| blurb.is_empty()));
        assert!(name.has_blurb());
        assert_eq!(name.as_str(), "Alice []");
    }

    #[test]
    fn test_equality_ignores_case_and_blurb() {
        assert_eq!(Name::new("Alice", Some(Text::new("one"))), Name::new("ALICE", None));
        assert_eq!(Name::new("\u{c9}ric", None), Name::new("\u{e9}RIC", None));
        assert_ne!(Name::new("Alice", None), Name::new("Alice2", None));
    }

    #[test]
    fn test_compare_with_text() {
        let name = Name::new("Alice", Some(Text::new("away")));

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
        names.insert(Name::new("Alice", Some(Text::new("away"))));
        names.insert(Name::new("\u{c9}ric", None));

        assert!(names.contains(TextStr::new("ALICE")));
        assert!(names.contains("\u{e9}RIC".as_text()));
        assert!(names.contains(&*Text::new("alice")));
        assert!(!names.contains(TextStr::new("Alice [away]")));
        assert!(names.contains(&Name::new("ALICE", Some(Text::new("other")))));
    }

    #[test]
    fn test_you() {
        let name = Name::new("Alice", Some(Text::new("away")));

        assert_eq!(name.you(false), "Alice [away]");
        assert_eq!(name.you(true), "you");
    }

    #[test]
    fn test_column_display() {
        // 33 characters fit in the column; 34 are cut to 32 and marked.
        let fits = Name::new("a".repeat(33), None);
        let long = Name::new("a".repeat(34), None);

        assert_eq!(fits.column_display().as_str(), "a".repeat(33) + " ");
        assert_eq!(long.column_display().as_str(), "a".repeat(32) + "+ ");

        // Characters are counted, not bytes. (ISO Latin-1 letters are two bytes.)
        let accented = Name::new("\u{e9}".repeat(33), None);
        assert_eq!(accented.column_display().as_str(), "\u{e9}".repeat(33) + " ");
    }
}
