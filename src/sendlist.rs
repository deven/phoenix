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
use crate::text::Text;
use std::fmt::Write;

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
    pub sessions: Vec<Session>,
    pub discussions: Vec<Discussion>,
}

impl Sendlist {
    pub fn new(session: &Session, sendlist: &str, multi: bool, do_sessions: bool, do_discussions: bool) -> Self {
        let mut this = Sendlist::default();
        this.set(session, sendlist, multi, do_sessions, do_discussions);
        this
    }

    pub fn set(&mut self, sender: &Session, sendlist: &str, multi: bool, do_sessions: bool, do_discussions: bool) -> &mut Self {
        let mut nonmatches: Vec<Text> = Vec::new();

        if self.typed == sendlist {
            return self; // Return if sendlist unchanged.
        }

        self.errors.clear(); // Otherwise, reinitialize.
        self.typed = sendlist.to_string();
        self.sessions.clear();
        self.discussions.clear();

        // Loop for each sendlist component.
        for start in sendlist.split(Separator) {
            // Ignore whitespace around names, and skip empty names.
            let start = start.trim_matches(isspace);
            if start.is_empty() {
                continue;
            }

            let (session, sessionmatches, discussion, discussionmatches) = sender.find_sendable(start, !multi, false, do_sessions, do_discussions);

            if session.is_some() || discussion.is_some() {
                if let Some(session) = session {
                    self.sessions.add(session);
                }
                if let Some(discussion) = discussion {
                    self.discussions.add(discussion);
                }
            } else {
                let tmp = start.replace(UnquotedUnderscore, "_");
                let sessions = sessionmatches.len();
                let discussions = discussionmatches.len();

                if multi {
                    for session in &sessionmatches {
                        self.sessions.add(session.clone());
                    }

                    for discussion in &discussionmatches {
                        self.discussions.add(discussion.clone());
                    }
                } else {
                    if sessions > 0 {
                        for (i, session) in sessionmatches.iter().enumerate() {
                            match i {
                                0 => {
                                    let s = if sessions == 1 { "" } else { "s" };
                                    let _ = write!(self.errors, "\"{tmp}\" matches {sessions} name{s}: ");
                                }
                                _ if i == sessions - 1 => self.errors += " and ",
                                _ => self.errors += ", ",
                            }

                            self.errors += &session.name_only();
                        }

                        self.errors += if discussions > 0 { "; " } else { ".\n" };
                    } else if discussions > 0 {
                        let _ = write!(self.errors, "\"{tmp}\" matches ");
                    }

                    if discussions > 0 {
                        for (i, discussion) in discussionmatches.iter().enumerate() {
                            match i {
                                0 => {
                                    let s = if discussions == 1 { "" } else { "s" };
                                    let _ = write!(self.errors, "{discussions} discussion{s}: ");
                                }
                                _ if i == discussions - 1 => self.errors += " and ",
                                _ => self.errors += ", ",
                            }

                            self.errors += &discussion.name();
                        }

                        self.errors += ".\n";
                    }
                }

                if sessions == 0 && discussions == 0 {
                    nonmatches.add(Text::from(tmp));
                }
            }
        }

        if !nonmatches.is_empty() {
            for (i, name) in nonmatches.iter().enumerate() {
                self.errors += match i {
                    0 => "No names matched \"",
                    _ if i == nonmatches.len() - 1 => "\" or \"",
                    _ => "\", \"",
                };

                self.errors += name;
            }

            self.errors += "\".\n";
        }

        self
    }

    // Return a copy of the sendlist without any sessions that have signed off,
    // discussions that have been destroyed, or discussions that the sender is
    // no longer a member of, since the sendlist was created, which are
    // described in "departed", or None if there are none.  (The sendlist itself
    // is not modified, since it may be shared with queued messages.)
    pub fn without_departed(&self, sender: &Session, departed: &mut String) -> Option<Sendlist> {
        let mut copy = Sendlist { errors: self.errors.clone(), typed: self.typed.clone(), ..Sendlist::default() };
        let mut changed = false;

        for session in &self.sessions {
            if session.signed_on() {
                copy.sessions.push(session.clone());
            } else {
                let name = session.name_only();
                departed.push_str(&format!("{name} is no longer signed on.\n"));
                changed = true;
            }
        }

        for discussion in &self.discussions {
            let name = discussion.name();
            if discussion.destroyed() {
                departed.push_str(&format!("Discussion {name} no longer exists.\n"));
                changed = true;
            } else if !discussion.is_member(sender) {
                departed.push_str(&format!("You are not a member of discussion {name}.\n"));
                changed = true;
            } else {
                copy.discussions.push(discussion.clone());
            }
        }

        changed.then_some(copy)
    }

    // Enqueues message to sendlist, returns count of recipients.
    pub fn expand(&self, who: &mut Vec<Session>, sender: Option<&Session>) -> usize {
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

const fn assert_send_sync_static<T: Send + Sync + 'static>() {}
const _: () = {
    assert_send_sync_static::<Sendlist>();
};
