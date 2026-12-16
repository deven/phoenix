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
use crate::outstr::OutputStream;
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

#[derive(Debug)]
pub struct Discussion {
    pub name: Text,
    pub title: Text,
    pub public: AtomicCell<bool>,
    pub destroyed: AtomicCell<bool>, // Has discussion been destroyed?
    pub creator: Option<Arc<Name>>,
    pub members: Mutex<Vec<Session>>,
    pub moderators: Mutex<Vec<Arc<Name>>>,
    pub allowed: Mutex<Vec<Arc<Name>>>,
    pub denied: Mutex<Vec<Arc<Name>>>,
    pub creation_time: Timestamp,
    pub idle_since: AtomicCell<Timestamp>,
    pub output: OutputStream,
}

// Discussions are compared by identity.
impl PartialEq for Discussion {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::eq(self, other)
    }
}

impl Discussion {
    pub fn new(s: Option<&Session>, name: &str, title: &str, ispublic: bool) -> Arc<Self> {
        let discussion = Discussion {
            name: Text::new(name),
            title: Text::new(title),
            public: AtomicCell::new(ispublic),
            destroyed: AtomicCell::new(false),
            creator: s.map(|s| s.name()),
            members: Mutex::new(Vec::new()),
            moderators: Mutex::new(Vec::new()),
            allowed: Mutex::new(Vec::new()),
            denied: Mutex::new(Vec::new()),
            creation_time: Timestamp::now(),
            idle_since: AtomicCell::new(Timestamp::now()),
            output: OutputStream::new(),
        };
        if let Some(s) = s {
            discussion.members.lock().add(s.clone());
            Self::add_name(&discussion.moderators, s.name());
        }
        Arc::new(discussion)
    }

    // Get a copy of the set of members.
    pub fn members(&self) -> Vec<Session> {
        self.members.lock().clone()
    }

    // Add a name to a list of names, unless the same name object is already in
    // it.
    fn add_name(names: &Mutex<Vec<Arc<Name>>>, name: Arc<Name>) {
        let mut names = names.lock();
        if !names.iter().any(|n| Arc::ptr_eq(n, &name)) {
            names.push(name);
        }
    }

    pub fn allowed(&self, session: &Session) -> Option<Arc<Name>> {
        self.allowed.lock().iter().find(|name| name.matches(session)).cloned()
    }

    pub fn denied(&self, session: &Session) -> Option<Arc<Name>> {
        self.denied.lock().iter().find(|name| name.matches(session)).cloned()
    }

    pub fn is_creator(&self, session: &Session) -> bool {
        self.creator.as_ref().is_some_and(|creator| creator.matches(session))
    }

    pub fn is_moderator(&self, session: &Session) -> Option<Arc<Name>> {
        self.moderators.lock().iter().find(|name| name.matches(session)).cloned()
    }

    pub fn permitted(&self, session: &Session) -> bool {
        if self.is_creator(session) || self.is_moderator(session).is_some() {
            return true;
        }
        if !self.public.load() && self.allowed(session).is_none() {
            return false;
        }
        if self.denied(session).is_some() {
            return false;
        }
        true
    }

    pub fn enqueue_others(&self, out: Arc<dyn OutputObj>, sender: &Session) {
        for session in self.members() {
            if session != *sender {
                session.enqueue(out.clone());
            }
        }
    }

    pub fn destroy(self: &Arc<Self>, session: &Session) {
        let disc = &self.name;

        if self.is_creator(session) || self.is_moderator(session).is_some() {
            Session::remove_discussion(self);
            self.destroyed.store(true);
            session.enqueue_others(DestroyNotify::new(self, session, 0));
            session.output(&format!("You have destroyed discussion {disc}.\n"));
        } else {
            session.output(&format!("You are not a moderator of discussion {disc}.\n"));
        }
    }

    pub fn join(self: &Arc<Self>, session: &Session) {
        let disc = &self.name;

        if self.members.lock().contains(session) {
            session.output(&format!("You are already a member of discussion {disc}.\n"));
        } else if self.permitted(session) {
            self.enqueue_others(JoinNotify::new(self, session, 0), session);
            self.members.lock().add(session.clone());
            session.output(&format!("You are now a member of discussion {disc}.\n"));
        } else {
            session.output(&format!("You are not permitted to join discussion {disc}.\n"));
        }
    }

    pub fn quit(self: &Arc<Self>, session: &Session) {
        let disc = &self.name;

        if self.members.lock().contains(session) {
            self.members.lock().retain(|member| member != session);
            if session.signed_on() {
                self.enqueue_others(QuitNotify::new(self, session, 0), session);
                session.output(&format!("You are no longer a member of discussion {disc}.\n"));
            }
        } else {
            session.output(&format!("You are not a member of discussion {disc}.\n"));
        }
    }

    pub fn permit(self: &Arc<Self>, session: &Session, args: &str) {
        let disc = &self.name;

        if self.is_creator(session) || self.is_moderator(session).is_some() {
            // Parse names the same way as /send, and process each name.
            let mut names = String::new();
            let mut count = 0;
            parse_sendlist(args, &mut names);
            for user in names.split(Separator) {
                let mut user = user.trim_matches(isspace);
                if user.is_empty() {
                    continue; // Skip empty names.
                }
                count += 1;
                if match_(&mut user, "others", 6) {
                    if self.public.load() {
                        session.output(&format!("Discussion {disc} is already public.\n"));
                    } else {
                        self.public.store(true);
                        session.enqueue_others(PublicNotify::new(self, session, 0));
                        session.output(&format!("You have made discussion {disc} public.\n"));
                    }
                } else {
                    let (found_session, matches) = session.find_session(user);
                    if let Some(s) = found_session {
                        let name = s.name_only();
                        if self.public.load() {
                            if self.denied(&s).is_some() {
                                self.denied.lock().retain(|name| !name.matches(&s)); // All matching entries.
                                s.enqueue(PermitNotify::new(self, session, true, 0));
                                session.output(&format!("You have repermitted {name} to discussion {disc}.\n"));
                            } else if self.allowed(&s).is_some() {
                                session.output(&format!("{name} is already explicitly permitted to public discussion {disc}.\n"));
                            } else {
                                Self::add_name(&self.allowed, s.name());
                                s.enqueue(PermitNotify::new(self, session, false, 0));
                                session.output(&format!("You have explicitly permitted {name} to public discussion {disc}.\n"));
                            }
                        } else if self.denied(&s).is_some() {
                            self.denied.lock().retain(|name| !name.matches(&s)); // All matching entries.
                            Self::add_name(&self.allowed, s.name());
                            s.enqueue(PermitNotify::new(self, session, true, 0));
                            session.output(&format!("You have repermitted {name} to discussion {disc}.\n"));
                        } else if self.allowed(&s).is_some() {
                            session.output(&format!("{name} is already permitted to discussion {disc}.\n"));
                        } else {
                            Self::add_name(&self.allowed, s.name());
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
    fn remove_member(self: &Arc<Self>, session: &Session, s: &Session) {
        self.enqueue_others(DepermitNotify::new(self, session, false, Some(s), 0), session);
        self.members.lock().retain(|member| member != s);
        let (name, disc) = (s.name_only(), &self.name);
        session.output(&format!("You have depermitted and removed {name} from discussion {disc}.\n"));
    }

    pub fn depermit(self: &Arc<Self>, session: &Session, args: &str) {
        let disc = &self.name;

        if self.is_creator(session) || self.is_moderator(session).is_some() {
            // Parse names the same way as /send, and process each name.
            let mut names = String::new();
            let mut count = 0;
            parse_sendlist(args, &mut names);
            for user in names.split(Separator) {
                let mut user = user.trim_matches(isspace);
                if user.is_empty() {
                    continue; // Skip empty names.
                }
                count += 1;
                if match_(&mut user, "others", 6) {
                    if self.public.load() {
                        self.public.store(false);
                        for s in self.members() {
                            if self.allowed(&s).is_none() {
                                Self::add_name(&self.allowed, s.name());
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
                        let member = self.members.lock().contains(&s);
                        let allowed = self.allowed(&s).is_some();
                        if allowed {
                            self.allowed.lock().retain(|name| !name.matches(&s)); // All matching entries.
                        }
                        let name = s.name_only();
                        if self.public.load() {
                            let denied = self.denied(&s).is_some();
                            if !denied {
                                Self::add_name(&self.denied, s.name());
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
                            let denied = self.denied(&s).is_some();
                            if !denied {
                                Self::add_name(&self.denied, s.name());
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

    pub fn appoint(self: &Arc<Self>, session: &Session, args: &str) {
        let disc = &self.name;

        if self.is_creator(session) || self.is_moderator(session).is_some() || session.priv_level() >= 50 {
            // Parse names the same way as /send, and process each name.
            let mut names = String::new();
            let mut count = 0;
            parse_sendlist(args, &mut names);
            for user in names.split(Separator) {
                let user = user.trim_matches(isspace);
                if user.is_empty() {
                    continue; // Skip empty names.
                }
                count += 1;
                let (found_session, matches) = session.find_session(user);
                if let Some(s) = found_session {
                    let name = s.name_only();
                    if self.is_moderator(&s).is_some() {
                        session.output(&format!("{name} is already a moderator of discussion {disc}.\n"));
                    } else {
                        Self::add_name(&self.moderators, s.name());
                        let out = AppointNotify::new(self, session, &s, 0);
                        self.enqueue_others(out.clone(), session);
                        // Also notify the session if it isn't a member.
                        if s != *session && !self.members.lock().contains(&s) {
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

    pub fn unappoint(self: &Arc<Self>, session: &Session, args: &str) {
        let disc = &self.name;

        if self.is_creator(session) || self.is_moderator(session).is_some() {
            // Parse names the same way as /send, and process each name.
            let mut names = String::new();
            let mut count = 0;
            parse_sendlist(args, &mut names);
            for user in names.split(Separator) {
                let user = user.trim_matches(isspace);
                if user.is_empty() {
                    continue; // Skip empty names.
                }
                count += 1;
                let (found_session, matches) = session.find_session(user);
                if let Some(s) = found_session {
                    let name = s.name_only();
                    if self.is_moderator(&s).is_some() {
                        self.moderators.lock().retain(|name| !name.matches(&s)); // All matching entries.
                        let out = UnappointNotify::new(self, session, &s, 0);
                        self.enqueue_others(out.clone(), session);
                        // Also notify the session if it isn't a member.
                        if s != *session && !self.members.lock().contains(&s) {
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
