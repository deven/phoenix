// -*- Rust -*-
//
// Name class interface.
//
// Copyright 1992-2021 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

use crate::session::Session;
use crate::user::User;
use std::sync::Arc;

#[derive(Debug)]
pub struct Name {
    pub user: Option<Arc<User>>, // User owning this session.
    pub session_id: usize,       // ID of session this name refers to.
    pub reserved: bool,          // Is this one of the user's reserved names?
    pub name: String,            // Current name (pseudo) for this session.
    pub blurb: String,           // Current blurb for this session.
}

impl Name {
    pub fn new(s: &Session, n: &str, b: &str) -> Arc<Self> {
        let user = s.user();
        let reserved = user.as_ref().is_some_and(|user| User::find_reserved(n).is_some_and(|(_, u)| *user == u));

        Arc::new(Name { user, session_id: s.id(), reserved, name: n.to_string(), blurb: b.to_string() })
    }

    // Check if this name refers to the same session as the given session
    // (regardless of renaming), or to another session of the same user under
    // the same reserved name.
    pub fn matches(&self, s: &Session) -> bool {
        // A name always refers to its own session, even after renaming.
        if self.session_id == s.id() {
            return true;
        }

        // One of a user's reserved names also refers to the user's other
        // sessions while they are using the same reserved name.  (Not other
        // names, even if also reserved by the user, since that would reveal
        // which names belong to the same user.  Guests have no reserved names.)
        let Some(other) = s.0.name_obj.lock().clone() else { return false };
        self.reserved && self.user == s.user() && other.reserved && self.name.eq_ignore_ascii_case(&other.name)
    }
}

// Names are compared by identity.
impl PartialEq for Name {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::eq(self, other)
    }
}
