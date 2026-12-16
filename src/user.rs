// -*- Rust -*-
//
// User class interface and implementation.
//
// Copyright 1992-2021 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

use crate::event::RemovedUserEvent;
use crate::phoenix::EVENTS;
use crate::session::Session;
use crate::string::{atoi, from_latin1, isspace};
use crate::timestamp::Timestamp;
use crossbeam_utils::atomic::AtomicCell;
use parking_lot::Mutex;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::sync::Arc;

static USERS: Mutex<Vec<Arc<User>>> = Mutex::new(Vec::new()); // List of users in system.
static REMOVED: Mutex<Vec<Arc<User>>> = Mutex::new(Vec::new()); // Users removed from password file.

// Data about a particular user.
pub struct User {
    pub sessions: Mutex<Vec<Arc<Session>>>, // sessions for this user
    pub user: String,                       // account name
    pub password: Mutex<String>,            // password for this account
    pub reserved: Mutex<Vec<String>>,       // reserved user names (pseudos)
    pub blurb: Mutex<String>,               // default blurb
    pub privilege: AtomicCell<i32>,         // privilege level
}

// Users are compared by identity.
impl PartialEq for User {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::eq(self, other)
    }
}

impl User {
    // constructor
    pub fn new(login: &str, pass: Option<&str>, names: Option<&str>, bl: Option<&str>, p: i32) -> Arc<Self> {
        let user = Arc::new(User {
            sessions: Mutex::new(Vec::new()),
            user: login.to_string(),
            password: Mutex::new(pass.unwrap_or_default().to_string()),
            reserved: Mutex::new(Vec::new()),
            blurb: Mutex::new(bl.unwrap_or_default().to_string()),
            privilege: AtomicCell::new(p),
        });
        user.set_reserved(names);
        USERS.lock().push(user.clone());
        user
    }

    pub fn set_reserved(&self, names: Option<&str>) {
        let mut reserved = self.reserved.lock();
        reserved.clear();
        if let Some(names) = names {
            for name in names.split(',') {
                // Add a reserved name (trimmed), unless it's empty.
                let name = name.trim_matches(isspace);
                if !name.is_empty() {
                    reserved.push(name.to_string());
                }
            }
        }
    }

    pub fn get_user(login: &str) -> Option<Arc<User>> {
        USERS.lock().iter().find(|u| u.user.eq_ignore_ascii_case(login)).cloned()
    }

    pub fn update(login: &str, pass: Option<&str>, names: Option<&str>, defblurb: Option<&str>, p: i32) -> Arc<User> {
        let u = Self::get_user(login).unwrap_or_else(|| {
            // Reuse the user object if the user was removed from the password
            // file and then restored, so existing sessions still refer to the
            // same user.
            let mut removed = REMOVED.lock();
            match removed.iter().position(|u| u.user.eq_ignore_ascii_case(login)) {
                Some(pos) => {
                    let u = removed.remove(pos);
                    USERS.lock().push(u.clone());
                    u
                }
                None => User::new(login, pass, names, defblurb, p),
            }
        });
        *u.password.lock() = pass.unwrap_or_default().to_string();
        u.set_reserved(names);
        *u.blurb.lock() = defblurb.unwrap_or_default().to_string();
        u.privilege.store(p);
        u
    }

    // Update all user entries from password file.
    pub fn update_all() {
        static LAST: AtomicCell<i64> = AtomicCell::new(0);

        // Skip update if password file is unchanged.
        let mtime = fs::metadata("passwd").map_or(0, |st| st.mtime());
        if mtime != 0 && mtime == LAST.load() {
            return;
        }

        if let Ok(pw) = fs::read("passwd") {
            let mut found = Vec::new(); // Users found in password file.

            // (Each line is read whole, however long it is.)
            for line in pw.split_inclusive(|&byte| byte == b'\n') {
                let line = from_latin1(line);

                if line.starts_with('#') {
                    continue;
                }
                let mut fields = line.splitn(4, ':');
                let (Some(username), Some(password), Some(names), Some(privilege)) = (fields.next(), fields.next(), fields.next(), fields.next()) else {
                    continue;
                };
                found.push(Self::update(username, Some(password), Some(names), None, atoi(privilege)));
            }

            // Keep the "guest" account.
            #[cfg(feature = "guest-access")]
            found.extend(Self::get_user("guest"));

            // Remove any users no longer in the password file.
            let gone: Vec<Arc<User>> = USERS.lock().iter().filter(|u| !found.contains(u)).cloned().collect();
            for g in gone {
                USERS.lock().retain(|u| *u != g);

                // Close any detached sessions, which could never be reattached.
                // (Not immediately, since sessions may be in use by the caller.)
                for s in g.sessions.lock().iter().filter(|s| s.telnet().is_none()) {
                    EVENTS.enqueue(RemovedUserEvent::new(s));
                }
                REMOVED.lock().push(g);
            }

            // Save modification time, unless the file could still be modified
            // again within the same second.
            LAST.store(if mtime < Timestamp::now().time() { mtime } else { 0 });
        }

        // Create the "guest" account.
        #[cfg(feature = "guest-access")]
        Self::update("guest", None, None, None, 0);
    }

    // Find the user (if any) with a reserved name matching the given name.
    pub fn find_reserved(name: &str) -> Option<(String, Arc<User>)> {
        Self::update_all(); // Update user accounts.

        let users = USERS.lock().clone();
        for u in users {
            let reserved = u.reserved.lock().iter().find(|reserved| reserved.eq_ignore_ascii_case(name)).cloned();
            if let Some(reserved) = reserved {
                return Some((reserved, u));
            }
        }
        None
    }

    // Check if the user has been removed from the password file.
    pub fn removed(&self) -> bool {
        Self::update_all(); // Update user accounts.
        !USERS.lock().iter().any(|u| **u == *self)
    }

    pub fn add_session(&self, s: &Arc<Session>) {
        self.sessions.lock().push(s.clone());
    }
}
