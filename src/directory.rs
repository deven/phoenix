// -*- Rust -*-
//
// Directory of everyone who is signed on, of all discussions, and of the names they use.
//
// Sessions and discussions share their names: a name can only be used for one of either.  The lists and the names are parts
// of one object which never changes.  Any change replaces it with another, so everyone always sees lists and names which
// agree.  (What didn't change is shared with the one before.)  A session has its name itself too, which changes just after the
// directory does.
//
// Only the server's task changes the directory while the server runs.  Everyone else just reads it.
//
// Copyright 1992-2026 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

use crate::discussion::Discussion;
use crate::session::Session;
use crate::text::{Text, TextStr};
use arc_swap::ArcSwap;
use std::collections::HashMap;
use std::iter;
use std::sync::{Arc, LazyLock};

static DIRECTORY: LazyLock<ArcSwap<Directory>> = LazyLock::new(ArcSwap::default);

#[derive(Clone, Debug, Default)]
pub struct Directory {
    sessions: Arc<Vec<Session>>,       // signed-on sessions, the latest first
    discussions: Arc<Vec<Discussion>>, // active discussions
    names: Arc<HashMap<Text, Named>>,  // names of all of them, in any case
}

// What a name is used for.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Named {
    Session(Session),
    Discussion(Discussion),
}

impl Directory {
    // Get the directory as it is now.
    pub fn current() -> Arc<Directory> {
        DIRECTORY.load_full()
    }

    pub fn sessions(&self) -> &Arc<Vec<Session>> {
        &self.sessions
    }

    pub fn discussions(&self) -> &Arc<Vec<Discussion>> {
        &self.discussions
    }

    // Find out what a name is used for, if anything.  (Case is ignored.)
    pub fn find(&self, name: &str) -> Option<&Named> {
        self.names.get(TextStr::new(name))
    }

    // Replace the directory with a changed one, unless the change can't be made.  Returns whether it was.
    //
    // (Nothing can come in between: if the directory was replaced by someone else meanwhile, this is done again.)
    fn change(change: impl Fn(&Directory) -> Option<Directory>) -> bool {
        let mut changed = false;
        DIRECTORY.rcu(|directory| {
            let new = change(directory);
            changed = new.is_some();
            new.map_or_else(|| directory.clone(), Arc::new)
        });
        changed
    }

    // Get a copy of the names with one more, unless it is in use.
    fn names_with(&self, name: Text, named: Named) -> Option<Arc<HashMap<Text, Named>>> {
        if self.names.contains_key(TextStr::new(&name)) {
            return None;
        }
        let mut names = (*self.names).clone();
        names.insert(name, named);
        Some(Arc::new(names))
    }

    // Get a copy of the names without those used for something.
    fn names_without(&self, named: &Named) -> Arc<HashMap<Text, Named>> {
        Arc::new(self.names.iter().filter(|(_, other)| *other != named).map(|(name, other)| (name.clone(), other.clone())).collect())
    }

    // Add a session, unless its name is in use.
    pub fn add_session(session: &Session) -> bool {
        Self::change(|directory| {
            let names = directory.names_with(session.name_only(), Named::Session(session.clone()))?;
            let sessions = iter::once(session).chain(directory.sessions.iter()).cloned().collect();
            Some(Directory { sessions: Arc::new(sessions), names, ..directory.clone() })
        })
    }

    // Remove a session, which gives up its name.
    pub fn remove_session(session: &Session) {
        Self::change(|directory| {
            let names = directory.names_without(&Named::Session(session.clone()));
            let sessions = directory.sessions.iter().filter(|other| *other != session).cloned().collect();
            Some(Directory { sessions: Arc::new(sessions), names, ..directory.clone() })
        });
    }

    // Change the name of a session, unless the new one is in use for anything else.  (It can be the same in another case.)
    pub fn rename_session(session: &Session, name: &Text) -> bool {
        Self::change(|directory| {
            let named = Named::Session(session.clone());
            let names = Directory { names: directory.names_without(&named), ..directory.clone() }.names_with(name.clone(), named)?;
            if !directory.sessions.contains(session) {
                return Some(directory.clone()); // It isn't signed on, so it must not keep a name from anyone else.
            }
            Some(Directory { names, ..directory.clone() })
        })
    }

    // Add a discussion, unless its name is in use.  Discussion A goes first, and others go last.
    pub fn add_discussion(discussion: &Discussion) -> bool {
        Self::change(|directory| {
            let names = directory.names_with(discussion.name(), Named::Discussion(discussion.clone()))?;
            let mut discussions = (*directory.discussions).clone();
            let position = if discussion.name() == "A" { 0 } else { discussions.len() };
            discussions.insert(position, discussion.clone());
            Some(Directory { discussions: Arc::new(discussions), names, ..directory.clone() })
        })
    }

    // Remove a discussion, which gives up its name.
    pub fn remove_discussion(discussion: &Discussion) {
        Self::change(|directory| {
            let names = directory.names_without(&Named::Discussion(discussion.clone()));
            let discussions = directory.discussions.iter().filter(|other| *other != discussion).cloned().collect();
            Some(Directory { discussions: Arc::new(discussions), names, ..directory.clone() })
        });
    }
}

const fn assert_send_sync_static<T: Send + Sync + 'static>() {}
const _: () = {
    assert_send_sync_static::<Directory>();
    assert_send_sync_static::<Named>();
};

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::thread;

    // (The directory is shared by all tests, so they only use names of their own.)
    fn discussion(name: &str) -> Discussion {
        Discussion::new(None, name, "Test", true)
    }

    #[test]
    fn test_directory() {
        let den = discussion("Test Den");
        assert!(Directory::add_discussion(&den));
        let before = Directory::current();
        assert_eq!(before.find("TEST DEN"), Some(&Named::Discussion(den.clone())));
        assert!(before.discussions().contains(&den));
        assert_eq!(before.find("Test"), None); // Only whole names are found.

        // The name is in use, in any case.  Nothing changes then.
        assert!(!Directory::add_discussion(&discussion("test den")));
        assert_eq!(Directory::current().find("Test Den"), Some(&Named::Discussion(den.clone())));

        // It is free again without the discussion.  The directory looked at before is as it was.
        Directory::remove_discussion(&den);
        assert_eq!(Directory::current().find("Test Den"), None);
        assert!(!Directory::current().discussions().contains(&den));
        assert!(before.discussions().contains(&den) && before.find("Test Den").is_some());
    }

    // Of many who want a name at once, one gets it.  The lists and the names agree at any time.
    #[test]
    fn test_contention() {
        let winners = AtomicUsize::new(0);
        thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    for i in 0..50 {
                        let contested = discussion(&format!("Contested {i}"));
                        if Directory::add_discussion(&contested) {
                            winners.fetch_add(1, Ordering::Relaxed);
                        }
                        let directory = Directory::current();
                        for discussion in directory.discussions().iter() {
                            assert_eq!(directory.find(&discussion.name()), Some(&Named::Discussion(discussion.clone())));
                        }
                    }
                });
            }
        });
        assert_eq!(winners.load(Ordering::Relaxed), 50);
        for discussion in Directory::current().discussions().iter().filter(|discussion| discussion.name().starts_with("Contested ")) {
            Directory::remove_discussion(discussion);
        }
    }
}
