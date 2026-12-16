// -*- Rust -*-
//
// Discussion class interface and implementation.
//
// Copyright 1992-2026 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

use crate::atomic::{AtomicNameOption, AtomicText, AtomicTimestamp, AtomicVector};
use crate::constants::*;
use crate::name::Name;
use crate::output::*;
use crate::phoenix::match_;
use crate::sendlist::parse_sendlist;
use crate::session::Session;
use crate::string::isspace;
use crate::terminal::Terminal;
use crate::text::Text;
use crate::timestamp::Timestamp;
use imbl::Vector;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

static DISCUSSION_COUNTER: AtomicUsize = AtomicUsize::new(1); // Next discussion ID.

// Discussion handle.  (This is cheap to clone; all clones refer to the same discussion.)
#[derive(Clone, Debug)]
pub struct Discussion(pub Arc<DiscussionInner>);

// Data about a particular discussion.
#[derive(Debug)]
pub struct DiscussionInner {
    pub id: usize,                      // discussion ID, unique while the server runs
    pub name: AtomicText,               // name of discussion
    pub title: AtomicText,              // title of discussion
    pub is_public: AtomicBool,          // public discussion?
    pub destroyed: AtomicBool,          // Has discussion been destroyed?
    pub creator: AtomicNameOption,      // creator of discussion
    pub members: AtomicVector<Session>, // members of discussion, in the order they joined
    pub moderators: AtomicVector<Name>, // moderators of discussion
    pub allowed: AtomicVector<Name>,    // explicitly allowed users
    pub denied: AtomicVector<Name>,     // explicitly denied users
    pub creation_time: AtomicTimestamp, // when discussion was created
    pub idle_since: AtomicTimestamp,    // when discussion was last active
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
        let id = DISCUSSION_COUNTER.fetch_add(1, Ordering::Relaxed);
        let mut creator = None;
        let mut members = Vector::new();
        let mut moderators = Vector::new();

        // Set creator and add initial member/moderator if provided.
        if let Some(s) = s {
            let creator_name = s.name();
            creator = Some(creator_name.clone());
            members.push_back(s.clone());
            moderators.push_back(creator_name);
        }

        Discussion(Arc::new(DiscussionInner {
            id,
            name: AtomicText::new(Text::new(name)),
            title: AtomicText::new(Text::new(title)),
            is_public: AtomicBool::new(ispublic),
            destroyed: AtomicBool::new(false),
            creator: creator.into(),
            members: AtomicVector::new(members),
            moderators: AtomicVector::new(moderators),
            allowed: AtomicVector::empty(),
            denied: AtomicVector::empty(),
            creation_time: AtomicTimestamp::new(Timestamp::now()),
            idle_since: AtomicTimestamp::new(Timestamp::now()),
        }))
    }

    pub fn id(&self) -> usize {
        self.0.id
    }

    pub fn name(&self) -> Text {
        self.0.name.snapshot()
    }

    pub fn set_name(&self, value: Text) {
        self.0.name.set(value);
    }

    pub fn title(&self) -> Text {
        self.0.title.snapshot()
    }

    pub fn set_title(&self, value: Text) {
        self.0.title.set(value);
    }

    pub fn is_public(&self) -> bool {
        self.0.is_public.load(Ordering::Relaxed)
    }

    pub fn set_public(&self, value: bool) {
        self.0.is_public.store(value, Ordering::Relaxed);
    }

    pub fn destroyed(&self) -> bool {
        self.0.destroyed.load(Ordering::Relaxed)
    }

    pub fn set_destroyed(&self, value: bool) {
        self.0.destroyed.store(value, Ordering::Relaxed);
    }

    pub fn creator(&self) -> Option<Name> {
        self.0.creator.snapshot()
    }

    pub fn set_creator(&self, value: Option<Name>) {
        self.0.creator.set(value);
    }

    // Add a name to a list of names, unless that Name object is in the list already.
    fn add_name(names: &AtomicVector<Name>, name: Name) {
        names.rcu(|current| {
            let mut next = current.clone();
            if !next.iter().any(|n| n.same(&name)) {
                next.push_back(name.clone());
            }
            next
        });
    }

    // Remove all the names which refer to a session from a list of names.  (A session can match more than one entry,
    // e.g. an entry granted to the session itself, and another granted to the same user under a reserved name.)
    fn remove_names(names: &AtomicVector<Name>, session: &Session) {
        names.remove_if(|name| name.matches(session));
    }

    pub fn is_allowed(&self, session: &Session) -> bool {
        self.0.allowed.borrow().as_ref().iter().any(|name| name.matches(session))
    }

    pub fn is_denied(&self, session: &Session) -> bool {
        self.0.denied.borrow().as_ref().iter().any(|name| name.matches(session))
    }

    pub fn is_creator(&self, session: &Session) -> bool {
        self.creator().is_some_and(|creator| creator.matches(session))
    }

    pub fn is_member(&self, session: &Session) -> bool {
        self.0.members.borrow().as_ref().contains(session)
    }

    pub fn is_moderator(&self, session: &Session) -> bool {
        self.0.moderators.borrow().as_ref().iter().any(|name| name.matches(session))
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

    // Get a copy of the list of members, in the order they joined.
    pub fn members(&self) -> imbl::Vector<Session> {
        self.0.members.snapshot()
    }

    pub fn creation_time(&self) -> Timestamp {
        self.0.creation_time.snapshot()
    }

    pub fn set_creation_time(&self, value: Timestamp) {
        self.0.creation_time.set(value);
    }

    pub fn idle_since(&self) -> Timestamp {
        self.0.idle_since.snapshot()
    }

    pub fn set_idle_since(&self, value: Timestamp) {
        self.0.idle_since.set(value);
    }

    // Reset the idle-since timestamp to now.
    pub fn reset_idle_since(&self) {
        self.0.idle_since.set(Timestamp::now());
    }

    pub fn moderators(&self) -> imbl::Vector<Name> {
        self.0.moderators.snapshot()
    }

    pub fn set_moderators(&self, value: imbl::Vector<Name>) {
        self.0.moderators.set(value);
    }

    pub fn add_moderator(&self, name: Name) {
        Self::add_name(&self.0.moderators, name);
    }

    // Remove all the moderator entries which refer to a session.
    pub fn remove_moderator(&self, session: &Session) {
        Self::remove_names(&self.0.moderators, session);
    }

    pub fn allowed(&self) -> imbl::Vector<Name> {
        self.0.allowed.snapshot()
    }

    pub fn set_allowed(&self, value: imbl::Vector<Name>) {
        self.0.allowed.set(value);
    }

    pub fn add_allowed(&self, name: Name) {
        Self::add_name(&self.0.allowed, name);
    }

    // Remove all the allowed entries which refer to a session.
    pub fn remove_allowed(&self, session: &Session) {
        Self::remove_names(&self.0.allowed, session);
    }

    pub fn denied(&self) -> imbl::Vector<Name> {
        self.0.denied.snapshot()
    }

    pub fn set_denied(&self, value: imbl::Vector<Name>) {
        self.0.denied.set(value);
    }

    pub fn add_denied(&self, name: Name) {
        Self::add_name(&self.0.denied, name);
    }

    // Remove all the denied entries which refer to a session.
    pub fn remove_denied(&self, session: &Session) {
        Self::remove_names(&self.0.denied, session);
    }

    pub fn set_members(&self, value: imbl::Vector<Session>) {
        self.0.members.set(value);
    }

    // Add a member, after the others, unless already one.
    pub fn add_member(&self, session: Session) {
        self.0.members.insert(session);
    }

    pub fn remove_member(&self, session: &Session) {
        self.0.members.remove(session);
    }

    pub fn enqueue_others(&self, out: impl Into<Arc<Output>>, sender: &Session) {
        let out: Arc<Output> = out.into();
        for session in self.members() {
            if session != *sender {
                session.enqueue(out.clone());
            }
        }
    }

    pub fn destroy(&self, session: &Session, terminal: &mut Terminal) {
        let disc = self.name();

        if self.is_creator(session) || self.is_moderator(session) {
            Session::remove_discussion(self);
            self.set_destroyed(true);
            session.enqueue_others(DestroyNotify::new(self, session));
            terminal.output(&format!("You have destroyed discussion {disc}.\n"));
        } else {
            terminal.output(&format!("You are not a moderator of discussion {disc}.\n"));
        }
    }

    pub fn join(&self, session: &Session, terminal: &mut Terminal) {
        let disc = self.name();

        if self.is_member(session) {
            terminal.output(&format!("You are already a member of discussion {disc}.\n"));
        } else if self.is_permitted(session) {
            self.enqueue_others(JoinNotify::new(self, session), session);
            self.add_member(session.clone());
            terminal.output(&format!("You are now a member of discussion {disc}.\n"));
        } else {
            terminal.output(&format!("You are not permitted to join discussion {disc}.\n"));
        }
    }

    pub fn quit(&self, session: &Session, terminal: &mut Terminal) {
        let disc = self.name();

        if self.is_member(session) {
            self.remove_member(session);
            if session.signed_on() {
                self.enqueue_others(QuitNotify::new(self, session), session);
                terminal.output(&format!("You are no longer a member of discussion {disc}.\n"));
            }
        } else {
            terminal.output(&format!("You are not a member of discussion {disc}.\n"));
        }
    }

    pub fn permit(&self, session: &Session, terminal: &mut Terminal, args: &str) {
        let disc = self.name();

        if self.is_creator(session) || self.is_moderator(session) {
            // Parse names the same way as /send, and process each name.
            let mut names = String::new();
            parse_sendlist(args, &mut names);
            let mut count = 0;
            for user in names.split(SEPARATOR) {
                let mut user = user.trim_matches(isspace);
                if user.is_empty() {
                    continue; // Skip empty names.
                }
                count += 1;
                if match_(&mut user, "others", 6) {
                    if self.is_public() {
                        terminal.output(&format!("Discussion {disc} is already public.\n"));
                    } else {
                        self.set_public(true);
                        session.enqueue_others(PublicNotify::new(self, session));
                        terminal.output(&format!("You have made discussion {disc} public.\n"));
                    }
                } else {
                    let (found_session, matches) = session.find_session(user);
                    if let Some(s) = found_session {
                        let s_name = s.name();
                        let name = s.name_only();
                        if self.is_public() {
                            if self.is_denied(&s) {
                                self.remove_denied(&s);
                                s.enqueue(PermitNotify::new(self, session, true));
                                terminal.output(&format!("You have repermitted {name} to discussion {disc}.\n"));
                            } else if self.is_allowed(&s) {
                                terminal.output(&format!("{name} is already explicitly permitted to public discussion {disc}.\n"));
                            } else {
                                self.add_allowed(s_name);
                                s.enqueue(PermitNotify::new(self, session, false));
                                terminal.output(&format!("You have explicitly permitted {name} to public discussion {disc}.\n"));
                            }
                        } else if self.is_denied(&s) {
                            self.remove_denied(&s);
                            self.add_allowed(s_name);
                            s.enqueue(PermitNotify::new(self, session, true));
                            terminal.output(&format!("You have repermitted {name} to discussion {disc}.\n"));
                        } else if self.is_allowed(&s) {
                            terminal.output(&format!("{name} is already permitted to discussion {disc}.\n"));
                        } else {
                            self.add_allowed(s_name);
                            s.enqueue(PermitNotify::new(self, session, false));
                            terminal.output(&format!("You have permitted {name} to discussion {disc}.\n"));
                        }
                    } else {
                        session.session_matches(terminal, user, &matches);
                    }
                }
            }
            if count == 0 {
                terminal.output("Usage: /permit <disc> <person>[,<person>...]\n");
            }
        } else {
            terminal.output(&format!("You are not a moderator of discussion {disc}.\n"));
        }
    }

    // Remove a depermitted member, notifying the members (including the removed member).
    pub fn remove_depermitted_member(&self, session: &Session, terminal: &mut Terminal, s: &Session) {
        let disc = self.name();
        let name = s.name_only();
        self.enqueue_others(DepermitNotify::new(self, session, false, Some(s)), session);
        self.remove_member(s);
        terminal.output(&format!("You have depermitted and removed {name} from discussion {disc}.\n"));
    }

    pub fn depermit(&self, session: &Session, terminal: &mut Terminal, args: &str) {
        let disc = self.name();

        if self.is_creator(session) || self.is_moderator(session) {
            // Parse names the same way as /send, and process each name.
            let mut names = String::new();
            parse_sendlist(args, &mut names);
            let mut count = 0;
            for user in names.split(SEPARATOR) {
                let mut user = user.trim_matches(isspace);
                if user.is_empty() {
                    continue; // Skip empty names.
                }
                count += 1;
                if match_(&mut user, "others", 6) {
                    if self.is_public() {
                        self.set_public(false);
                        for s in self.members() {
                            if !self.is_allowed(&s) {
                                self.add_allowed(s.name());
                            }
                        }
                        session.enqueue_others(PrivateNotify::new(self, session));
                        terminal.output(&format!("You have made discussion {disc} private.\n"));
                    } else {
                        terminal.output(&format!("Discussion {disc} is already private.\n"));
                    }
                } else {
                    let (found_session, matches) = session.find_session(user);
                    if let Some(s) = found_session {
                        let name = s.name_only();
                        // (A session may be denied already, but still be a member, if another session for the same user
                        // was depermitted.)
                        if self.is_public() {
                            self.remove_allowed(&s);
                            if self.is_denied(&s) {
                                if self.is_member(&s) {
                                    self.remove_depermitted_member(session, terminal, &s);
                                } else {
                                    terminal.output(&format!("{name} is already depermitted from discussion {disc}.\n"));
                                }
                            } else {
                                self.add_denied(s.name());
                                if self.is_member(&s) {
                                    self.remove_depermitted_member(session, terminal, &s);
                                } else {
                                    s.enqueue(DepermitNotify::new(self, session, false, None));
                                    terminal.output(&format!("You have depermitted {name} from discussion {disc}.\n"));
                                }
                            }
                        } else if self.is_allowed(&s) {
                            self.remove_allowed(&s);
                            if self.is_member(&s) {
                                self.remove_depermitted_member(session, terminal, &s);
                            } else {
                                s.enqueue(DepermitNotify::new(self, session, false, None));
                                terminal.output(&format!("You have depermitted {name} from discussion {disc}.\n"));
                            }
                        } else if self.is_denied(&s) {
                            if self.is_member(&s) {
                                self.remove_depermitted_member(session, terminal, &s);
                            } else {
                                terminal.output(&format!("{name} is already explicitly depermitted from private discussion {disc}.\n"));
                            }
                        } else {
                            self.add_denied(s.name());
                            if self.is_member(&s) {
                                self.remove_depermitted_member(session, terminal, &s);
                            } else {
                                s.enqueue(DepermitNotify::new(self, session, true, None));
                                terminal.output(&format!("You have explicitly depermitted {name} from private discussion {disc}.\n"));
                            }
                        }
                    } else {
                        session.session_matches(terminal, user, &matches);
                    }
                }
            }
            if count == 0 {
                terminal.output("Usage: /depermit <disc> <person>[,<person>...]\n");
            }
        } else {
            terminal.output(&format!("You are not a moderator of discussion {disc}.\n"));
        }
    }

    pub fn appoint(&self, session: &Session, terminal: &mut Terminal, args: &str) {
        let disc = self.name();

        if self.is_creator(session) || self.is_moderator(session) || session.priv_level() >= 50 {
            // Parse names the same way as /send, and process each name.
            let mut names = String::new();
            parse_sendlist(args, &mut names);
            let mut count = 0;
            for user in names.split(SEPARATOR) {
                let user = user.trim_matches(isspace);
                if user.is_empty() {
                    continue; // Skip empty names.
                }
                count += 1;
                let (found_session, matches) = session.find_session(user);
                if let Some(s) = found_session {
                    let s_name = s.name();
                    let name = s.name_only();
                    if self.is_moderator(&s) {
                        terminal.output(&format!("{name} is already a moderator of discussion {disc}.\n"));
                    } else {
                        self.add_moderator(s_name);
                        let out: Arc<Output> = AppointNotify::new(self, session, &s).into();
                        self.enqueue_others(out.clone(), session);
                        // Also notify the session if it isn't a member.
                        if s != *session && !self.is_member(&s) {
                            s.enqueue(out);
                        }
                        terminal.output(&format!("You have appointed {name} as a moderator of discussion {disc}.\n"));
                    }
                } else {
                    session.session_matches(terminal, user, &matches);
                }
            }
            if count == 0 {
                terminal.output("Usage: /appoint <disc> <person>[,<person>...]\n");
            }
        } else {
            terminal.output(&format!("You are not a moderator of discussion {disc}.\n"));
        }
    }

    pub fn unappoint(&self, session: &Session, terminal: &mut Terminal, args: &str) {
        let disc = self.name();

        if self.is_creator(session) || self.is_moderator(session) {
            // Parse names the same way as /send, and process each name.
            let mut names = String::new();
            parse_sendlist(args, &mut names);
            let mut count = 0;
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
                        self.remove_moderator(&s);
                        let out: Arc<Output> = UnappointNotify::new(self, session, &s).into();
                        self.enqueue_others(out.clone(), session);
                        // Also notify the session if it isn't a member.
                        if s != *session && !self.is_member(&s) {
                            s.enqueue(out);
                        }
                        terminal.output(&format!("You have unappointed {name} as a moderator of discussion {disc}.\n"));
                    } else {
                        terminal.output(&format!("{name} is not a moderator of discussion {disc}.\n"));
                    }
                } else {
                    session.session_matches(terminal, user, &matches);
                }
            }
            if count == 0 {
                terminal.output("Usage: /unappoint <disc> <person>[,<person>...]\n");
            }
        } else {
            terminal.output(&format!("You are not a moderator of discussion {disc}.\n"));
        }
    }
}

const fn assert_send_sync_static<T: Send + Sync + 'static>() {}
const _: () = {
    assert_send_sync_static::<Discussion>();
    assert_send_sync_static::<DiscussionInner>();
};
