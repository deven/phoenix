// -*- Rust -*-
//
// Sendlists: the users and discussions which a message is sent to.
//
// Copyright 1992-2026 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

use crate::atomic::{AtomicText, AtomicVec};
use crate::constants::*;
use crate::discussion::Discussion;
use crate::session::Session;
use crate::string::isspace;
use crate::text::Text;
use std::collections::HashSet;
use std::fmt::Write;
use std::hash::Hash;
use std::ops::Deref;
use std::sync::Arc;

// Set which keeps the order in which objects were added, for sets which can be large.  (Adding an object to a Vec compares it
// with all the others, so building a large set that way takes time with the square of its size.)
#[derive(Clone, Debug)]
pub struct OrderedSet<T> {
    items: Vec<T>,     // objects, in order
    index: HashSet<T>, // the same objects, to find them
}

impl<T> Default for OrderedSet<T> {
    fn default() -> Self {
        OrderedSet { items: Vec::new(), index: HashSet::new() }
    }
}

impl<T> OrderedSet<T> {
    pub fn new() -> Self {
        Self::default()
    }

    // Get the objects, in order.
    pub fn into_vec(self) -> Vec<T> {
        self.items
    }

    pub fn clear(&mut self) {
        self.items.clear();
        self.index.clear();
    }
}

impl<T: Clone + Eq + Hash> OrderedSet<T> {
    // Add an object to the set, unless it is already a member.
    pub fn add(&mut self, item: T) {
        if self.index.insert(item.clone()) {
            self.items.push(item);
        }
    }
}

impl<T> Deref for OrderedSet<T> {
    type Target = [T];

    fn deref(&self) -> &[T] {
        &self.items
    }
}

// Sendlist handle.  (This is cheap to clone; all clones refer to the same sendlist.)
#[derive(Debug, Clone, PartialEq)]
pub struct Sendlist(pub Arc<SendlistInner>);

#[derive(Debug, PartialEq)]
pub struct SendlistInner {
    pub errors: AtomicText,
    pub typed: AtomicText,
    pub sessions: AtomicVec<Session>,       // in the order they were named
    pub discussions: AtomicVec<Discussion>, // in the order they were named
}

// Convert a typed sendlist to internal form, handling backslashes, quotes, underscores and commas.
pub fn parse_sendlist(args: &str, slist: &mut String) {
    let mut p = args.chars();
    while let Some(c) = p.next() {
        match c {
            BACKSLASH => slist.push(p.next().unwrap_or(BACKSLASH)),
            QUOTE => {
                // (An unterminated quote ends at the end of the line.)
                while let Some(c) = p.next() {
                    if c == QUOTE {
                        break;
                    } else if c == BACKSLASH {
                        let Some(c) = p.next() else { break };
                        slist.push(c);
                    } else {
                        slist.push(c);
                    }
                }
            }
            UNDERSCORE => slist.push(UNQUOTED_UNDERSCORE),
            COMMA => slist.push(SEPARATOR),
            _ => slist.push(c),
        }
    }
}

impl Sendlist {
    pub fn errors(&self) -> Text {
        self.0.errors.snapshot()
    }

    pub fn typed(&self) -> Text {
        self.0.typed.snapshot()
    }

    pub fn sessions(&self) -> Arc<Vec<Session>> {
        self.0.sessions.snapshot()
    }

    pub fn discussions(&self) -> Arc<Vec<Discussion>> {
        self.0.discussions.snapshot()
    }

    pub fn set_errors(&self, value: Text) {
        self.0.errors.set(value);
    }

    pub fn set_typed(&self, value: Text) {
        self.0.typed.set(value);
    }

    pub fn set_sessions(&self, value: Vec<Session>) {
        self.0.sessions.set(value);
    }

    // Add a session, after the others, unless already there.
    pub fn add_session(&self, session: Session) {
        self.0.sessions.insert(session);
    }

    pub fn remove_session(&self, session: &Session) {
        self.0.sessions.remove(session);
    }

    pub fn set_discussions(&self, value: Vec<Discussion>) {
        self.0.discussions.set(value);
    }

    // Add a discussion, after the others, unless already there.
    pub fn add_discussion(&self, discussion: Discussion) {
        self.0.discussions.insert(discussion);
    }

    pub fn remove_discussion(&self, discussion: &Discussion) {
        self.0.discussions.remove(discussion);
    }

    pub fn new(sender: &Session, typed: &str, multi: bool, do_sessions: bool, do_discussions: bool) -> Self {
        let inner = SendlistInner {
            errors: AtomicText::new(Text::new("")),
            typed: AtomicText::new(Text::new("")),
            sessions: AtomicVec::empty(),
            discussions: AtomicVec::empty(),
        };
        let sendlist = Sendlist(Arc::new(inner));
        sendlist.set(sender, typed, multi, do_sessions, do_discussions);
        sendlist
    }

    pub fn set(&self, sender: &Session, typed: &str, multi: bool, do_sessions: bool, do_discussions: bool) -> &Self {
        let mut nonmatches: Vec<Text> = Vec::new();

        if self.0.typed.snapshot().as_str() == typed {
            return self; // Return if sendlist unchanged.
        }

        // Otherwise, reinitialize.
        let mut errors = String::new();
        let mut session_set = OrderedSet::new();
        let mut discussion_set = OrderedSet::new();

        // Loop for each sendlist component.
        for start in typed.split(SEPARATOR) {
            // Ignore whitespace around names, and skip empty names.
            let start = start.trim_matches(isspace);
            if start.is_empty() {
                continue;
            }

            let (session, sessionmatches, discussion, discussionmatches) = sender.find_sendable(start, !multi, false, do_sessions, do_discussions);

            if session.is_some() || discussion.is_some() {
                if let Some(session) = session {
                    session_set.add(session);
                }
                if let Some(discussion) = discussion {
                    discussion_set.add(discussion);
                }
            } else {
                let tmp = start.replace(UNQUOTED_UNDERSCORE, "_");
                let sessions = sessionmatches.len();
                let discussions = discussionmatches.len();

                if multi {
                    for session in &sessionmatches {
                        session_set.add(session.clone());
                    }

                    for discussion in &discussionmatches {
                        discussion_set.add(discussion.clone());
                    }
                } else {
                    if sessions > 0 {
                        for (i, session) in sessionmatches.iter().enumerate() {
                            match i {
                                0 => {
                                    let s = if sessions == 1 { "" } else { "s" };
                                    let _ = write!(errors, "\"{tmp}\" matches {sessions} name{s}: ");
                                }
                                _ if i == sessions - 1 => errors += " and ",
                                _ => errors += ", ",
                            }

                            errors += &session.name_only();
                        }

                        errors += if discussions > 0 { "; " } else { ".\n" };
                    } else if discussions > 0 {
                        let _ = write!(errors, "\"{tmp}\" matches ");
                    }

                    if discussions > 0 {
                        for (i, discussion) in discussionmatches.iter().enumerate() {
                            match i {
                                0 => {
                                    let s = if discussions == 1 { "" } else { "s" };
                                    let _ = write!(errors, "{discussions} discussion{s}: ");
                                }
                                _ if i == discussions - 1 => errors += " and ",
                                _ => errors += ", ",
                            }

                            errors += &discussion.name();
                        }

                        errors += ".\n";
                    }
                }

                let tmp = Text::from(tmp);
                if sessions == 0 && discussions == 0 && !nonmatches.contains(&tmp) {
                    nonmatches.push(tmp);
                }
            }
        }

        if !nonmatches.is_empty() {
            for (i, name) in nonmatches.iter().enumerate() {
                errors += match i {
                    0 => "No names matched \"",
                    _ if i == nonmatches.len() - 1 => "\" or \"",
                    _ => "\", \"",
                };

                errors += name;
            }

            errors += "\".\n";
        }

        // Update all atomic fields.
        self.0.errors.set(Text::new(&errors));
        self.0.typed.set(Text::new(typed));
        self.0.sessions.set(session_set.into_vec());
        self.0.discussions.set(discussion_set.into_vec());

        self
    }

    // Is this the same Sendlist object?
    pub fn same(&self, other: &Sendlist) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    // Return a copy of the sendlist without any sessions that have signed off, discussions that have been destroyed, or
    // discussions that the sender is no longer a member of, since the sendlist was created, which are described in
    // "departed", or None if there are none.  (The sendlist itself is not modified, since it may be shared with queued
    // messages.)
    pub fn without_departed(&self, sender: &Session, departed: &mut String) -> Option<Sendlist> {
        let mut sessions = Vec::new();
        let mut discussions = Vec::new();
        let mut changed = false;

        for session in self.sessions().iter() {
            if session.signed_on() {
                sessions.push(session.clone());
            } else {
                let name = session.name_only();
                let _ = writeln!(departed, "{name} is no longer signed on.");
                changed = true;
            }
        }

        for discussion in self.discussions().iter() {
            let name = discussion.name();
            if discussion.destroyed() {
                let _ = writeln!(departed, "Discussion {name} no longer exists.");
                changed = true;
            } else if !discussion.is_member(sender) {
                let _ = writeln!(departed, "You are not a member of discussion {name}.");
                changed = true;
            } else {
                discussions.push(discussion.clone());
            }
        }

        changed.then(|| {
            Sendlist(Arc::new(SendlistInner {
                errors: AtomicText::new(self.errors()),
                typed: AtomicText::new(self.typed()),
                sessions: AtomicVec::new(sessions),
                discussions: AtomicVec::new(discussions),
            }))
        })
    }

    // Could a message to this sendlist reach the recipient more than once?  That takes a discussion, and either another
    // one (which the recipient could also be a member of) or the recipient's own name.
    pub fn multi_path(&self, recipient: &Session) -> bool {
        let discussions = self.discussions();
        !discussions.is_empty() && (discussions.len() > 1 || self.sessions().contains(recipient))
    }

    // Enqueues message to sendlist, returns count of recipients.
    pub fn expand(&self, who: &mut OrderedSet<Session>, sender: Option<&Session>) -> usize {
        who.clear();

        for session in self.sessions().iter() {
            who.add(session.clone());
        }

        for discussion in self.discussions().iter() {
            for session in discussion.members().iter() {
                if Some(session) != sender {
                    who.add(session.clone());
                }
            }
        }

        who.len()
    }
}

const fn assert_send_sync_static<T: Send + Sync + 'static>() {}
const _: () = {
    assert_send_sync_static::<OrderedSet<Session>>();
    assert_send_sync_static::<Sendlist>();
    assert_send_sync_static::<SendlistInner>();
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_ordered_set() {
        let mut set = OrderedSet::new();
        for item in ["b", "a", "b", "c", "a"] {
            set.add(item);
        }
        assert_eq!(*set, ["b", "a", "c"]);
        set.clear();
        assert!(set.is_empty());
        set.add("a");
        assert_eq!(*set, ["a"]);
        assert_eq!(set.into_vec(), ["a"]);
    }

    fn parse(args: &str) -> String {
        let mut slist = String::new();
        parse_sendlist(args, &mut slist);
        slist
    }

    #[test]
    fn test_parse_sendlist() {
        assert_eq!(parse("bob"), "bob");
        assert_eq!(parse("bob,carol"), "bob\u{81}carol");
        assert_eq!(parse("bob_smith"), "bob\u{80}smith");
        assert_eq!(parse("\"carol, jr\",dan"), "carol, jr\u{81}dan");
        assert_eq!(parse("\"dan_o\""), "dan_o");
        assert_eq!(parse("carol\\, jr"), "carol, jr");
        assert_eq!(parse("dan\\_o"), "dan_o");
        assert_eq!(parse("\"a\\\"b\""), "a\"b");
        // An unterminated quote ends at the end of the line, as does a trailing backslash in one.
        assert_eq!(parse("\"bob, x"), "bob, x");
        assert_eq!(parse("\"bob\\"), "bob");
        assert_eq!(parse("bob\\"), "bob\\");
        assert_eq!(parse(""), "");
    }

    #[test]
    fn test_parse_sendlist_appends() {
        let mut slist = String::from("first\u{81}");
        parse_sendlist("second", &mut slist);
        assert_eq!(slist, "first\u{81}second");
    }
}
