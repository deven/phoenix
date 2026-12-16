// -*- Rust -*-
//
// Sendlist class interface and implementation.
//
// Copyright 1992-2021 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

use crate::constants::*;
use crate::discussion::Discussion;
use crate::session::Session;
use crate::set::Set;
use crate::string::isspace;
use std::sync::Arc;

// Convert a typed sendlist to internal form, handling backslashes, quotes,
// underscores and commas.
#[allow(non_upper_case_globals)]
pub fn parse_sendlist(args: &str, slist: &mut String) {
    let mut p = args.chars();
    while let Some(c) = p.next() {
        match c {
            Backslash => slist.push(p.next().unwrap_or(Backslash)),
            Quote => {
                // (An unterminated quote ends at the end of the line.)
                while let Some(c) = p.next() {
                    if c == Quote {
                        break;
                    } else if c == Backslash {
                        let Some(c) = p.next() else { break };
                        slist.push(c);
                    } else {
                        slist.push(c);
                    }
                }
            }
            Underscore => slist.push(UnquotedUnderscore),
            Comma => slist.push(Separator),
            _ => slist.push(c),
        }
    }
}

#[derive(Debug, Default)]
pub struct Sendlist {
    pub errors: String,
    pub typed: String,
    pub sessions: Vec<Arc<Session>>,
    pub discussions: Vec<Arc<Discussion>>,
}

impl Sendlist {
    pub fn new(session: &Arc<Session>, sendlist: &str, multi: bool, do_sessions: bool, do_discussions: bool) -> Self {
        let mut this = Sendlist::default();
        this.set(session, sendlist, multi, do_sessions, do_discussions);
        this
    }

    pub fn set(&mut self, sender: &Arc<Session>, sendlist: &str, multi: bool, do_sessions: bool, do_discussions: bool) -> &mut Self {
        let mut sessionmatches = Vec::new();
        let mut discussionmatches = Vec::new();
        let mut nonmatches: Vec<String> = Vec::new();

        if self.typed == sendlist {
            return self; // Return if sendlist unchanged.
        }

        self.errors.clear(); // Otherwise, reinitialize.
        self.typed = sendlist.to_string();
        self.sessions.clear();
        self.discussions.clear();

        // Loop for each sendlist component.
        for start in sendlist.split(Separator) {
            sessionmatches.clear();
            discussionmatches.clear();

            // Ignore whitespace around names, and skip empty names.
            let start = start.trim_matches(isspace);
            if start.is_empty() {
                continue;
            }

            if let Some((session, discussion)) =
                sender.find_sendable(start, &mut sessionmatches, &mut discussionmatches, !multi, false, do_sessions, do_discussions)
            {
                if let Some(session) = session {
                    self.sessions.add(session);
                }
                if let Some(discussion) = discussion {
                    self.discussions.add(discussion);
                }
            } else {
                let tmp = start.replace(UnquotedUnderscore, "_");

                if !sessionmatches.is_empty() {
                    if multi {
                        for session in &sessionmatches {
                            self.sessions.add(session.clone());
                        }
                    } else {
                        let count = sessionmatches.len();
                        let s = if count == 1 { "" } else { "s" };
                        self.errors.push_str(&format!("\"{tmp}\" matches {count} name{s}: "));
                        for (i, session) in sessionmatches.iter().enumerate() {
                            if i > 0 {
                                self.errors.push_str(", ");
                            }
                            self.errors.push_str(&session.name());
                        }
                        if !discussionmatches.is_empty() {
                            self.errors.push_str("; ");
                        } else {
                            self.errors.push_str(".\n");
                        }
                    }
                }
                if !discussionmatches.is_empty() {
                    if multi {
                        for discussion in &discussionmatches {
                            self.discussions.add(discussion.clone());
                        }
                    } else {
                        if sessionmatches.is_empty() {
                            self.errors.push_str(&format!("\"{tmp}\" matches "));
                        }
                        let count = discussionmatches.len();
                        let s = if count == 1 { "" } else { "s" };
                        self.errors.push_str(&format!("{count} discussion{s}: "));
                        for (i, discussion) in discussionmatches.iter().enumerate() {
                            if i > 0 {
                                self.errors.push_str(", ");
                            }
                            self.errors.push_str(&discussion.name);
                        }
                        self.errors.push_str(".\n");
                    }
                }
                if sessionmatches.is_empty() && discussionmatches.is_empty() {
                    nonmatches.add(tmp);
                }
            }
        }

        let mut nonmatch = nonmatches.iter();
        if let Some(name) = nonmatch.next() {
            let last = nonmatch.next_back();

            self.errors.push_str("No names matched \"");
            self.errors.push_str(name);
            for name in nonmatch {
                self.errors.push_str("\", \"");
                self.errors.push_str(name);
            }
            if let Some(name) = last {
                self.errors.push_str("\" or \"");
                self.errors.push_str(name);
            }
            self.errors.push_str("\".\n");
        }

        self
    }

    // Return a copy of the sendlist without any sessions that have signed off,
    // discussions that have been destroyed, or discussions that the sender is
    // no longer a member of, since the sendlist was created, which are
    // described in "departed", or None if there are none.  (The sendlist itself
    // is not modified, since it may be shared with queued messages.)
    pub fn without_departed(&self, sender: &Arc<Session>, departed: &mut String) -> Option<Sendlist> {
        let mut copy = Sendlist { errors: self.errors.clone(), typed: self.typed.clone(), ..Sendlist::default() };
        let mut changed = false;

        for session in &self.sessions {
            if session.signed_on.load() {
                copy.sessions.push(session.clone());
            } else {
                let name = session.name();
                departed.push_str(&format!("{name} is no longer signed on.\n"));
                changed = true;
            }
        }

        for discussion in &self.discussions {
            let name = &discussion.name;
            if discussion.destroyed.load() {
                departed.push_str(&format!("Discussion {name} no longer exists.\n"));
                changed = true;
            } else if !discussion.members.lock().contains(sender) {
                departed.push_str(&format!("You are not a member of discussion {name}.\n"));
                changed = true;
            } else {
                copy.discussions.push(discussion.clone());
            }
        }

        changed.then_some(copy)
    }

    // Enqueues message to sendlist, returns count of recipients.
    pub fn expand(&self, who: &mut Vec<Arc<Session>>, sender: Option<&Arc<Session>>) -> usize {
        who.clear();

        for session in &self.sessions {
            who.add(session.clone());
        }

        for discussion in &self.discussions {
            for session in discussion.members() {
                if Some(&session) != sender {
                    who.add(session);
                }
            }
        }

        who.len()
    }
}
