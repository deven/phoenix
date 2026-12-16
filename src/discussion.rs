// -*- Rust -*-
//
// Discussion class interface and implementation.
//
// Copyright 1992-2021 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

use crate::constants::*;
use crate::name::Name;
use crate::output::*;
use crate::phoenix::match_;
use crate::sendlist::parse_sendlist;
use crate::session::Session;
use crate::set::Set;
use crate::string::isspace;
use crate::text::Text;
use crate::timestamp::Timestamp;
use crossbeam_utils::atomic::AtomicCell;
use parking_lot::Mutex;
use std::sync::Arc;

static DISCUSSION_COUNTER: AtomicCell<usize> = AtomicCell::new(1); // Next discussion ID.

// Discussion handle.  (This is cheap to clone; all clones refer to the same discussion.)
#[derive(Clone, Debug)]
pub struct Discussion(pub Arc<DiscussionInner>);

// Data about a particular discussion.
#[derive(Debug)]
pub struct DiscussionInner {
    pub id: usize,                         // discussion ID, unique while the server runs
    pub name: Text,                        // name of discussion
    pub title: Text,                       // title of discussion
    pub is_public: AtomicCell<bool>,       // public discussion?
    pub destroyed: AtomicCell<bool>,       // Has discussion been destroyed?
    pub creator: Option<Name>,             // creator of discussion
    pub members: Mutex<Vec<Session>>,      // members of discussion
    pub moderators: Mutex<Vec<Name>>,      // moderators of discussion
    pub allowed: Mutex<Vec<Name>>,         // explicitly allowed users
    pub denied: Mutex<Vec<Name>>,          // explicitly denied users
    pub creation_time: Timestamp,          // when discussion was created
    pub idle_since: AtomicCell<Timestamp>, // when discussion was last active
}

// Discussions are compared, ordered and hashed by ID.
impl PartialEq for Discussion {
    fn eq(&self, other: &Self) -> bool {
        self.id() == other.id()
    }
}

impl Eq for Discussion {}

impl PartialOrd for Discussion {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Discussion {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.id().cmp(&other.id())
    }
}

impl std::hash::Hash for Discussion {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.id().hash(state);
    }
}

impl Discussion {
    pub fn new(s: Option<&Session>, name: &str, title: &str, ispublic: bool) -> Self {
        let id = DISCUSSION_COUNTER.fetch_add(1);
        let discussion = Discussion(Arc::new(DiscussionInner {
            id,
            name: Text::new(name),
            title: Text::new(title),
            is_public: AtomicCell::new(ispublic),
            destroyed: AtomicCell::new(false),
            creator: s.map(|s| s.name()),
            members: Mutex::new(Vec::new()),
            moderators: Mutex::new(Vec::new()),
            allowed: Mutex::new(Vec::new()),
            denied: Mutex::new(Vec::new()),
            creation_time: Timestamp::now(),
            idle_since: AtomicCell::new(Timestamp::now()),
        }));
        if let Some(s) = s {
            discussion.0.members.lock().add(s.clone());
            Self::add_name(&discussion.0.moderators, s.name());
        }
        discussion
    }

    pub fn id(&self) -> usize {
        self.0.id
    }

    pub fn name(&self) -> Text {
        self.0.name.clone()
    }

    pub fn title(&self) -> Text {
        self.0.title.clone()
    }

    pub fn is_public(&self) -> bool {
        self.0.is_public.load()
    }

    pub fn set_is_public(&self, value: bool) {
        self.0.is_public.store(value);
    }

    pub fn destroyed(&self) -> bool {
        self.0.destroyed.load()
    }

    pub fn set_destroyed(&self, value: bool) {
        self.0.destroyed.store(value);
    }

    pub fn creator(&self) -> Option<Name> {
        self.0.creator.clone()
    }

    // Get a copy of the set of members.
    pub fn members(&self) -> Vec<Session> {
        self.0.members.lock().clone()
    }

    // Add a name to a list of names, unless the same name object is already in
    // it.
    fn add_name(names: &Mutex<Vec<Name>>, name: Name) {
        let mut names = names.lock();
        if !names.iter().any(|n| n.same(&name)) {
            names.push(name);
        }
    }

    pub fn is_creator(&self, session: &Session) -> bool {
        self.0.creator.as_ref().is_some_and(|creator| creator.matches(session))
    }

    pub fn is_member(&self, session: &Session) -> bool {
        self.0.members.lock().contains(session)
    }

    pub fn is_moderator(&self, session: &Session) -> bool {
        self.0.moderators.lock().iter().any(|name| name.matches(session))
    }

    pub fn is_allowed(&self, session: &Session) -> bool {
        self.0.allowed.lock().iter().any(|name| name.matches(session))
    }

    pub fn is_denied(&self, session: &Session) -> bool {
        self.0.denied.lock().iter().any(|name| name.matches(session))
    }

    pub fn is_permitted(&self, session: &Session) -> bool {
        if self.is_creator(session) || self.is_moderator(session) {
            return true;
        }
        if !self.is_public() && !self.is_allowed(session) {
            return false;
        }
        if self.is_denied(session) {
            return false;
        }
        true
    }

    pub fn creation_time(&self) -> Timestamp {
        self.0.creation_time
    }

    pub fn idle_since(&self) -> Timestamp {
        self.0.idle_since.load()
    }

    pub fn set_idle_since(&self, value: Timestamp) {
        self.0.idle_since.store(value);
    }

    // Reset the idle-since timestamp to now.
    pub fn reset_idle_since(&self) {
        self.set_idle_since(Timestamp::now());
    }

    pub fn enqueue_others(&self, out: Arc<dyn OutputObj>, sender: &Session) {
        for session in self.members() {
            if session != *sender {
                session.enqueue(out.clone());
            }
        }
    }

    pub fn destroy(&self, session: &Session) {
        let disc = self.name();

        if self.is_creator(session) || self.is_moderator(session) {
            Session::remove_discussion(self);
            self.set_destroyed(true);
            session.enqueue_others(DestroyNotify::new(self, session, 0));
            session.output(&format!("You have destroyed discussion {disc}.\n"));
        } else {
            session.output(&format!("You are not a moderator of discussion {disc}.\n"));
        }
    }

    pub fn join(&self, session: &Session) {
        let disc = self.name();

        if self.is_member(session) {
            session.output(&format!("You are already a member of discussion {disc}.\n"));
        } else if self.is_permitted(session) {
            self.enqueue_others(JoinNotify::new(self, session, 0), session);
            self.0.members.lock().add(session.clone());
            session.output(&format!("You are now a member of discussion {disc}.\n"));
        } else {
            session.output(&format!("You are not permitted to join discussion {disc}.\n"));
        }
    }

    pub fn quit(&self, session: &Session) {
        let disc = self.name();

        if self.is_member(session) {
            self.0.members.lock().retain(|member| member != session);
            if session.signed_on() {
                self.enqueue_others(QuitNotify::new(self, session, 0), session);
                session.output(&format!("You are no longer a member of discussion {disc}.\n"));
            }
        } else {
            session.output(&format!("You are not a member of discussion {disc}.\n"));
        }
    }

    pub fn permit(&self, session: &Session, args: &str) {
        let disc = &self.name();

        if self.is_creator(session) || self.is_moderator(session) {
            // Parse names the same way as /send, and process each name.
            let mut names = String::new();
            let mut count = 0;
            parse_sendlist(args, &mut names);
            for user in names.split(SEPARATOR) {
                let mut user = user.trim_matches(isspace);
                if user.is_empty() {
                    continue; // Skip empty names.
                }
                count += 1;
                if match_(&mut user, "others", 6) {
                    if self.is_public() {
                        session.output(&format!("Discussion {disc} is already public.\n"));
                    } else {
                        self.set_is_public(true);
                        session.enqueue_others(PublicNotify::new(self, session, 0));
                        session.output(&format!("You have made discussion {disc} public.\n"));
                    }
                } else {
                    let (found_session, matches) = session.find_session(user);
                    if let Some(s) = found_session {
                        let name = s.name_only();
                        if self.is_public() {
                            if self.is_denied(&s) {
                                self.0.denied.lock().retain(|name| !name.matches(&s)); // All matching entries.
                                s.enqueue(PermitNotify::new(self, session, true, 0));
                                session.output(&format!("You have repermitted {name} to discussion {disc}.\n"));
                            } else if self.is_allowed(&s) {
                                session.output(&format!("{name} is already explicitly permitted to public discussion {disc}.\n"));
                            } else {
                                Self::add_name(&self.0.allowed, s.name());
                                s.enqueue(PermitNotify::new(self, session, false, 0));
                                session.output(&format!("You have explicitly permitted {name} to public discussion {disc}.\n"));
                            }
                        } else if self.is_denied(&s) {
                            self.0.denied.lock().retain(|name| !name.matches(&s)); // All matching entries.
                            Self::add_name(&self.0.allowed, s.name());
                            s.enqueue(PermitNotify::new(self, session, true, 0));
                            session.output(&format!("You have repermitted {name} to discussion {disc}.\n"));
                        } else if self.is_allowed(&s) {
                            session.output(&format!("{name} is already permitted to discussion {disc}.\n"));
                        } else {
                            Self::add_name(&self.0.allowed, s.name());
                            s.enqueue(PermitNotify::new(self, session, false, 0));
                            session.output(&format!("You have permitted {name} to discussion {disc}.\n"));
                        }
                    } else {
                        session.session_matches(user, &matches);
                    }
                }
            }
            if count == 0 {
                session.output("Usage: /permit <disc> <person>[,<person>...]\n");
            }
        } else {
            session.output(&format!("You are not a moderator of discussion {disc}.\n"));
        }
    }

    // Remove a depermitted member, notifying the members (including the removed
    // member).
    fn remove_member(&self, session: &Session, s: &Session) {
        self.enqueue_others(DepermitNotify::new(self, session, false, Some(s), 0), session);
        self.0.members.lock().retain(|member| member != s);
        let (name, disc) = (s.name_only(), self.name());
        session.output(&format!("You have depermitted and removed {name} from discussion {disc}.\n"));
    }

    pub fn depermit(&self, session: &Session, args: &str) {
        let disc = &self.name();

        if self.is_creator(session) || self.is_moderator(session) {
            // Parse names the same way as /send, and process each name.
            let mut names = String::new();
            let mut count = 0;
            parse_sendlist(args, &mut names);
            for user in names.split(SEPARATOR) {
                let mut user = user.trim_matches(isspace);
                if user.is_empty() {
                    continue; // Skip empty names.
                }
                count += 1;
                if match_(&mut user, "others", 6) {
                    if self.is_public() {
                        self.set_is_public(false);
                        for s in self.members() {
                            if !self.is_allowed(&s) {
                                Self::add_name(&self.0.allowed, s.name());
                            }
                        }
                        session.enqueue_others(PrivateNotify::new(self, session, 0));
                        session.output(&format!("You have made discussion {disc} private.\n"));
                    } else {
                        session.output(&format!("Discussion {disc} is already private.\n"));
                    }
                } else {
                    let (found_session, matches) = session.find_session(user);
                    if let Some(s) = found_session {
                        // (A session may be denied already, but still be a member, if
                        // another session for the same user was depermitted.)
                        let member = self.is_member(&s);
                        let allowed = self.is_allowed(&s);
                        if allowed {
                            self.0.allowed.lock().retain(|name| !name.matches(&s)); // All matching entries.
                        }
                        let name = s.name_only();
                        if self.is_public() {
                            let denied = self.is_denied(&s);
                            if !denied {
                                Self::add_name(&self.0.denied, s.name());
                            }
                            if member {
                                self.remove_member(session, &s);
                            } else if denied {
                                session.output(&format!("{name} is already depermitted from discussion {disc}.\n"));
                            } else {
                                s.enqueue(DepermitNotify::new(self, session, false, None, 0));
                                session.output(&format!("You have depermitted {name} from discussion {disc}.\n"));
                            }
                        } else if allowed {
                            if member {
                                self.remove_member(session, &s);
                            } else {
                                s.enqueue(DepermitNotify::new(self, session, false, None, 0));
                                session.output(&format!("You have depermitted {name} from discussion {disc}.\n"));
                            }
                        } else {
                            let denied = self.is_denied(&s);
                            if !denied {
                                Self::add_name(&self.0.denied, s.name());
                            }
                            if member {
                                self.remove_member(session, &s);
                            } else if denied {
                                session.output(&format!("{name} is already explicitly depermitted from private discussion {disc}.\n"));
                            } else {
                                s.enqueue(DepermitNotify::new(self, session, true, None, 0));
                                session.output(&format!("You have explicitly depermitted {name} from private discussion {disc}.\n"));
                            }
                        }
                    } else {
                        session.session_matches(user, &matches);
                    }
                }
            }
            if count == 0 {
                session.output("Usage: /depermit <disc> <person>[,<person>...]\n");
            }
        } else {
            session.output(&format!("You are not a moderator of discussion {disc}.\n"));
        }
    }

    pub fn appoint(&self, session: &Session, args: &str) {
        let disc = &self.name();

        if self.is_creator(session) || self.is_moderator(session) || session.priv_level() >= 50 {
            // Parse names the same way as /send, and process each name.
            let mut names = String::new();
            let mut count = 0;
            parse_sendlist(args, &mut names);
            for user in names.split(SEPARATOR) {
                let user = user.trim_matches(isspace);
                if user.is_empty() {
                    continue; // Skip empty names.
                }
                count += 1;
                let (found_session, matches) = session.find_session(user);
                if let Some(s) = found_session {
                    let name = s.name_only();
                    if self.is_moderator(&s) {
                        session.output(&format!("{name} is already a moderator of discussion {disc}.\n"));
                    } else {
                        Self::add_name(&self.0.moderators, s.name());
                        let out = AppointNotify::new(self, session, &s, 0);
                        self.enqueue_others(out.clone(), session);
                        // Also notify the session if it isn't a member.
                        if s != *session && !self.is_member(&s) {
                            s.enqueue(out);
                        }
                        session.output(&format!("You have appointed {name} as a moderator of discussion {disc}.\n"));
                    }
                } else {
                    session.session_matches(user, &matches);
                }
            }
            if count == 0 {
                session.output("Usage: /appoint <disc> <person>[,<person>...]\n");
            }
        } else {
            session.output(&format!("You are not a moderator of discussion {disc}.\n"));
        }
    }

    pub fn unappoint(&self, session: &Session, args: &str) {
        let disc = &self.name();

        if self.is_creator(session) || self.is_moderator(session) {
            // Parse names the same way as /send, and process each name.
            let mut names = String::new();
            let mut count = 0;
            parse_sendlist(args, &mut names);
            for user in names.split(SEPARATOR) {
                let user = user.trim_matches(isspace);
                if user.is_empty() {
                    continue; // Skip empty names.
                }
                count += 1;
                let (found_session, matches) = session.find_session(user);
                if let Some(s) = found_session {
                    let name = s.name_only();
                    if self.is_moderator(&s) {
                        self.0.moderators.lock().retain(|name| !name.matches(&s)); // All matching entries.
                        let out = UnappointNotify::new(self, session, &s, 0);
                        self.enqueue_others(out.clone(), session);
                        // Also notify the session if it isn't a member.
                        if s != *session && !self.is_member(&s) {
                            s.enqueue(out);
                        }
                        session.output(&format!("You have unappointed {name} as a moderator of discussion {disc}.\n"));
                    } else {
                        session.output(&format!("{name} is not a moderator of discussion {disc}.\n"));
                    }
                } else {
                    session.session_matches(user, &matches);
                }
            }
            if count == 0 {
                session.output("Usage: /unappoint <disc> <person>[,<person>...]\n");
            }
        } else {
            session.output(&format!("You are not a moderator of discussion {disc}.\n"));
        }
    }
}

const fn assert_send_sync_static<T: Send + Sync + 'static>() {}
const _: () = {
    assert_send_sync_static::<Discussion>();
    assert_send_sync_static::<DiscussionInner>();
};
