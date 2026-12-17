// -*- Rust -*-
//
// Discussions: groups of users who get the messages sent to the discussion.
//
// Copyright 1992-2026 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

use crate::atomic::{AtomicNameOption, AtomicText, AtomicTimestamp, AtomicVec};
use crate::constants::*;
use crate::name::Name;
use crate::output::*;
use crate::phoenix::match_;
use crate::sendlist::parse_sendlist;
use crate::session::Session;
use crate::terminal::Terminal;
use crate::text::{Text, fold_case};
use crate::timestamp::Timestamp;
use async_backtrace::framed;
use parking_lot::Mutex;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use tokio::runtime::Handle;
use tokio::sync::{mpsc, oneshot};
use tracing::{Instrument, info_span, instrument};

static DISCUSSION_COUNTER: AtomicUsize = AtomicUsize::new(1); // Next discussion ID.

// Discussion handle.  (This is cheap to clone; all clones refer to the same discussion.)
#[derive(Clone, Debug)]
pub struct Discussion(pub Arc<DiscussionInner>);

// Messages to a discussion.
#[derive(Debug)]
pub enum DiscussionMsg {
    Join(Request),                                      // add a session to the members
    Quit(Request),                                      // remove a session from the members
    Permit(Request),                                    // /permit command
    Depermit(Request),                                  // /depermit command
    Appoint(Request),                                   // /appoint command
    Unappoint(Request),                                 // /unappoint command
    Destroy(Request),                                   // /destroy command
    Leave(Session, oneshot::Sender<()>),                // remove a session which is closing, and reply when that is done
    Deliver(Arc<Output>, Session, oneshot::Sender<()>), // deliver a message to the members, except the sender, and reply when that is done
}

// Request from a session, made by an input line.
#[derive(Debug)]
pub struct Request {
    session: Session,                 // session which makes the request
    args: String,                     // arguments of the command
    terminal: Terminal,               // terminal of the session, lent to write the response
    reply: oneshot::Sender<Terminal>, // where to give the terminal back
}

impl Request {
    // The request has been carried out: give the terminal back.
    fn done(self) {
        let _ = self.reply.send(self.terminal);
    }
}

// Discussion actor: its task is the only one which changes the members, moderators and permissions of the discussion.
#[derive(Debug)]
pub struct DiscussionObj {
    discussion: Discussion,                     // handle of this discussion
    rx: mpsc::UnboundedReceiver<DiscussionMsg>, // mailbox of this discussion
}

// Data about a particular discussion.
#[derive(Debug)]
pub struct DiscussionInner {
    pub id: usize,                                                 // discussion ID, unique while the server runs
    pub tx: mpsc::UnboundedSender<DiscussionMsg>,                  // mailbox of this discussion
    pub rx: Mutex<Option<mpsc::UnboundedReceiver<DiscussionMsg>>>, // receiver for the mailbox, until the task starts
    pub name: Text,                                                // name of discussion
    pub folded_name: String,                                       // the same with its case folded, to search it
    pub title: AtomicText,                                         // title of discussion
    pub is_public: AtomicBool,                                     // public discussion?
    pub destroyed: AtomicBool,                                     // Has discussion been destroyed?
    pub creator: AtomicNameOption,                                 // creator of discussion
    pub members: AtomicVec<Session>,                               // members of discussion, in the order they joined
    pub moderators: AtomicVec<Name>,                               // moderators of discussion
    pub allowed: AtomicVec<Name>,                                  // explicitly allowed users
    pub denied: AtomicVec<Name>,                                   // explicitly denied users
    pub creation_time: AtomicTimestamp,                            // when discussion was created
    pub idle_since: AtomicTimestamp,                               // when discussion was last active
}

// Discussions are compared by identity, and ordered and hashed by ID.  (It comes to the same, since each has an ID of its own, but
// a long list can be searched without looking at any of the discussions in it.)
impl PartialEq for Discussion {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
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
        let mut members = Vec::new();
        let mut moderators = Vec::new();

        // Set creator and add initial member/moderator if provided.
        if let Some(s) = s {
            let creator_name = s.name();
            creator = Some(creator_name.clone());
            members.push(s.clone());
            moderators.push(creator_name);
        }

        let (tx, rx) = mpsc::unbounded_channel();
        Discussion(Arc::new(DiscussionInner {
            id,
            tx,
            rx: Mutex::new(Some(rx)),
            name: Text::new(name),
            folded_name: fold_case(name),
            title: AtomicText::new(Text::new(title)),
            is_public: AtomicBool::new(ispublic),
            destroyed: AtomicBool::new(false),
            creator: creator.into(),
            members: AtomicVec::new(members),
            moderators: AtomicVec::new(moderators),
            allowed: AtomicVec::empty(),
            denied: AtomicVec::empty(),
            creation_time: AtomicTimestamp::new(Timestamp::now()),
            idle_since: AtomicTimestamp::new(Timestamp::now()),
        }))
    }

    pub fn id(&self) -> usize {
        self.0.id
    }

    pub fn name(&self) -> Text {
        self.0.name.clone()
    }

    pub fn folded_name(&self) -> &str {
        &self.0.folded_name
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
    fn add_name(names: &AtomicVec<Name>, name: Name) {
        names.rcu(|current| {
            let mut next = current.clone();
            if !next.iter().any(|n| n.same(&name)) {
                next.push(name.clone());
            }
            next
        });
    }

    // Remove all the names which refer to a session from a list of names.  (A session can match more than one entry,
    // e.g. an entry granted to the session itself, and another granted to the same user under a reserved name.)
    fn remove_names(names: &AtomicVec<Name>, session: &Session) {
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
    pub fn members(&self) -> Arc<Vec<Session>> {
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

    pub fn moderators(&self) -> Arc<Vec<Name>> {
        self.0.moderators.snapshot()
    }

    pub fn set_moderators(&self, value: Vec<Name>) {
        self.0.moderators.set(value);
    }

    pub fn add_moderator(&self, name: Name) {
        Self::add_name(&self.0.moderators, name);
    }

    // Remove all the moderator entries which refer to a session.
    pub fn remove_moderator(&self, session: &Session) {
        Self::remove_names(&self.0.moderators, session);
    }

    pub fn allowed(&self) -> Arc<Vec<Name>> {
        self.0.allowed.snapshot()
    }

    pub fn set_allowed(&self, value: Vec<Name>) {
        self.0.allowed.set(value);
    }

    pub fn add_allowed(&self, name: Name) {
        Self::add_name(&self.0.allowed, name);
    }

    // Remove all the allowed entries which refer to a session.
    pub fn remove_allowed(&self, session: &Session) {
        Self::remove_names(&self.0.allowed, session);
    }

    pub fn denied(&self) -> Arc<Vec<Name>> {
        self.0.denied.snapshot()
    }

    pub fn set_denied(&self, value: Vec<Name>) {
        self.0.denied.set(value);
    }

    pub fn add_denied(&self, name: Name) {
        Self::add_name(&self.0.denied, name);
    }

    // Remove all the denied entries which refer to a session.
    pub fn remove_denied(&self, session: &Session) {
        Self::remove_names(&self.0.denied, session);
    }

    pub fn set_members(&self, value: Vec<Session>) {
        self.0.members.set(value);
    }

    // Add a member, after the others, unless already one.
    pub fn add_member(&self, session: Session) {
        self.0.members.insert(session);
    }

    pub fn remove_member(&self, session: &Session) {
        self.0.members.remove(session);
    }

    // Start the task of this discussion.  (Discussion A is created before there is anything to run tasks; its task is
    // started when the server runs.)
    pub fn spawn(&self) {
        if Handle::try_current().is_err() {
            return;
        }
        let rx = self.0.rx.lock().take();
        if let Some(rx) = rx {
            let span = info_span!(parent: None, "discussion", discussion = self.name().as_str());
            tokio::spawn(DiscussionObj { discussion: self.clone(), rx }.run().instrument(span));
        }
    }

    // Deliver a message to the members, except the sender.  (Everything sent to the members goes through the discussion's task, so
    // they all get it in the same order.)
    //
    // When this is done, the message is in the mailbox of every member.  So whatever the sender does next comes after it, even if
    // that goes straight to one of them.
    #[framed]
    pub async fn deliver(&self, out: Arc<Output>, sender: &Session) {
        let (reply, delivered) = oneshot::channel();
        let _ = self.0.tx.send(DiscussionMsg::Deliver(out, sender.clone(), reply));
        let _ = delivered.await; // (An error means that the discussion has been destroyed.)
    }

    // Remove a session which is closing, without telling anyone.  (Whatever the session sent to the members before this
    // has been delivered when this is done.)
    #[framed]
    pub async fn leave(&self, session: &Session) {
        let (reply, left) = oneshot::channel();
        let _ = self.0.tx.send(DiscussionMsg::Leave(session.clone(), reply));
        let _ = left.await;
    }

    // Commands about this discussion.  Each is carried out by the discussion's task, which is lent the terminal to write
    // the response.

    #[framed]
    pub async fn join(&self, session: &Session, terminal: &mut Terminal) {
        self.request(DiscussionMsg::Join, session, terminal, "").await;
    }

    #[framed]
    pub async fn quit(&self, session: &Session, terminal: &mut Terminal) {
        self.request(DiscussionMsg::Quit, session, terminal, "").await;
    }

    #[framed]
    pub async fn permit(&self, session: &Session, terminal: &mut Terminal, args: &str) {
        self.request(DiscussionMsg::Permit, session, terminal, args).await;
    }

    #[framed]
    pub async fn depermit(&self, session: &Session, terminal: &mut Terminal, args: &str) {
        self.request(DiscussionMsg::Depermit, session, terminal, args).await;
    }

    #[framed]
    pub async fn appoint(&self, session: &Session, terminal: &mut Terminal, args: &str) {
        self.request(DiscussionMsg::Appoint, session, terminal, args).await;
    }

    #[framed]
    pub async fn unappoint(&self, session: &Session, terminal: &mut Terminal, args: &str) {
        self.request(DiscussionMsg::Unappoint, session, terminal, args).await;
    }

    #[framed]
    pub async fn destroy(&self, session: &Session, terminal: &mut Terminal) {
        self.request(DiscussionMsg::Destroy, session, terminal, "").await;
        if self.destroyed() {
            // (The discussion's own task can't do this: it never waits for anyone.)
            session.server().destroy_discussion(self).await;
        }
    }

    // Send a request to the discussion's task, and wait until it has been carried out.
    #[framed]
    async fn request(&self, msg: fn(Request) -> DiscussionMsg, session: &Session, terminal: &mut Terminal, args: &str) {
        let (reply, returned) = oneshot::channel();
        let request = Request { session: session.clone(), args: args.to_string(), terminal: terminal.lend(), reply };
        let _ = self.0.tx.send(msg(request));
        if let Ok(returned) = returned.await {
            *terminal = returned;
        }
    }
}

impl DiscussionObj {
    // Act on the messages sent to this discussion, until it is destroyed.
    #[framed]
    pub async fn run(mut self) {
        while let Some(msg) = self.rx.recv().await {
            match msg {
                DiscussionMsg::Join(mut r) => {
                    self.join(&r.session, &mut r.terminal);
                    r.done();
                }
                DiscussionMsg::Quit(mut r) => {
                    self.quit(&r.session, &mut r.terminal);
                    r.done();
                }
                DiscussionMsg::Permit(mut r) => {
                    self.permit(&r.session, &mut r.terminal, &r.args);
                    r.done();
                }
                DiscussionMsg::Depermit(mut r) => {
                    self.depermit(&r.session, &mut r.terminal, &r.args);
                    r.done();
                }
                DiscussionMsg::Appoint(mut r) => {
                    self.appoint(&r.session, &mut r.terminal, &r.args);
                    r.done();
                }
                DiscussionMsg::Unappoint(mut r) => {
                    self.unappoint(&r.session, &mut r.terminal, &r.args);
                    r.done();
                }
                DiscussionMsg::Destroy(mut r) => {
                    self.destroy(&r.session, &mut r.terminal);
                    r.done();
                    if self.discussion.destroyed() {
                        return;
                    }
                }
                DiscussionMsg::Leave(session, reply) => {
                    self.discussion.remove_member(&session);
                    let _ = reply.send(());
                }
                DiscussionMsg::Deliver(out, sender, reply) => {
                    self.enqueue_others(out, &sender);
                    let _ = reply.send(());
                }
            }
        }
    }

    fn enqueue_others(&self, out: impl Into<Arc<Output>>, sender: &Session) {
        let out: Arc<Output> = out.into();
        for session in self.discussion.members().iter() {
            if session != sender {
                session.enqueue(out.clone());
            }
        }
    }

    #[instrument(level = "debug", skip_all, fields(session = session.id()))]
    fn destroy(&self, session: &Session, terminal: &mut Terminal) {
        let disc = self.discussion.name();

        if self.discussion.is_creator(session) || self.discussion.is_moderator(session) {
            self.discussion.set_destroyed(true);
            session.enqueue_others(DestroyNotify::new(&self.discussion, session));
            terminal.output(&format!("You have destroyed discussion {disc}.\n"));
        } else {
            terminal.output(&format!("You are not a moderator of discussion {disc}.\n"));
        }
    }

    #[instrument(level = "debug", skip_all, fields(session = session.id()))]
    fn join(&self, session: &Session, terminal: &mut Terminal) {
        let disc = self.discussion.name();

        if self.discussion.is_member(session) {
            terminal.output(&format!("You are already a member of discussion {disc}.\n"));
        } else if self.discussion.is_permitted(session) {
            self.enqueue_others(JoinNotify::new(&self.discussion, session), session);
            self.discussion.add_member(session.clone());
            terminal.output(&format!("You are now a member of discussion {disc}.\n"));
        } else {
            terminal.output(&format!("You are not permitted to join discussion {disc}.\n"));
        }
    }

    #[instrument(level = "debug", skip_all, fields(session = session.id()))]
    fn quit(&self, session: &Session, terminal: &mut Terminal) {
        let disc = self.discussion.name();

        if self.discussion.is_member(session) {
            self.discussion.remove_member(session);
            if session.signed_on() {
                self.enqueue_others(QuitNotify::new(&self.discussion, session), session);
                terminal.output(&format!("You are no longer a member of discussion {disc}.\n"));
            }
        } else {
            terminal.output(&format!("You are not a member of discussion {disc}.\n"));
        }
    }

    #[instrument(level = "debug", skip_all, fields(session = session.id()))]
    fn permit(&self, session: &Session, terminal: &mut Terminal, args: &str) {
        let disc = self.discussion.name();

        if self.discussion.is_creator(session) || self.discussion.is_moderator(session) {
            // Parse names the same way as /send, and process each name.
            let mut names = String::new();
            parse_sendlist(args, &mut names);
            let mut count = 0;
            for user in names.split(SEPARATOR) {
                let mut user = user.trim();
                if user.is_empty() {
                    continue; // Skip empty names.
                }
                count += 1;
                if match_(&mut user, "others", 6) {
                    if self.discussion.is_public() {
                        terminal.output(&format!("Discussion {disc} is already public.\n"));
                    } else {
                        self.discussion.set_public(true);
                        session.enqueue_others(PublicNotify::new(&self.discussion, session));
                        terminal.output(&format!("You have made discussion {disc} public.\n"));
                    }
                } else {
                    let (found_session, matches) = session.find_session(user);
                    if let Some(s) = found_session {
                        let s_name = s.name();
                        let name = s.name_only();
                        if self.discussion.is_public() {
                            if self.discussion.is_denied(&s) {
                                self.discussion.remove_denied(&s);
                                s.enqueue(PermitNotify::new(&self.discussion, session, true));
                                terminal.output(&format!("You have repermitted {name} to discussion {disc}.\n"));
                            } else if self.discussion.is_allowed(&s) {
                                terminal.output(&format!("{name} is already explicitly permitted to public discussion {disc}.\n"));
                            } else {
                                self.discussion.add_allowed(s_name);
                                s.enqueue(PermitNotify::new(&self.discussion, session, false));
                                terminal.output(&format!("You have explicitly permitted {name} to public discussion {disc}.\n"));
                            }
                        } else if self.discussion.is_denied(&s) {
                            self.discussion.remove_denied(&s);
                            self.discussion.add_allowed(s_name);
                            s.enqueue(PermitNotify::new(&self.discussion, session, true));
                            terminal.output(&format!("You have repermitted {name} to discussion {disc}.\n"));
                        } else if self.discussion.is_allowed(&s) {
                            terminal.output(&format!("{name} is already permitted to discussion {disc}.\n"));
                        } else {
                            self.discussion.add_allowed(s_name);
                            s.enqueue(PermitNotify::new(&self.discussion, session, false));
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
    fn remove_depermitted_member(&self, session: &Session, terminal: &mut Terminal, s: &Session) {
        let disc = self.discussion.name();
        let name = s.name_only();
        self.enqueue_others(DepermitNotify::new(&self.discussion, session, false, Some(s)), session);
        self.discussion.remove_member(s);
        terminal.output(&format!("You have depermitted and removed {name} from discussion {disc}.\n"));
    }

    #[instrument(level = "debug", skip_all, fields(session = session.id()))]
    fn depermit(&self, session: &Session, terminal: &mut Terminal, args: &str) {
        let disc = self.discussion.name();

        if self.discussion.is_creator(session) || self.discussion.is_moderator(session) {
            // Parse names the same way as /send, and process each name.
            let mut names = String::new();
            parse_sendlist(args, &mut names);
            let mut count = 0;
            for user in names.split(SEPARATOR) {
                let mut user = user.trim();
                if user.is_empty() {
                    continue; // Skip empty names.
                }
                count += 1;
                if match_(&mut user, "others", 6) {
                    if self.discussion.is_public() {
                        self.discussion.set_public(false);
                        for s in self.discussion.members().iter() {
                            if !self.discussion.is_allowed(s) {
                                self.discussion.add_allowed(s.name());
                            }
                        }
                        session.enqueue_others(PrivateNotify::new(&self.discussion, session));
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
                        if self.discussion.is_public() {
                            self.discussion.remove_allowed(&s);
                            if self.discussion.is_denied(&s) {
                                if self.discussion.is_member(&s) {
                                    self.remove_depermitted_member(session, terminal, &s);
                                } else {
                                    terminal.output(&format!("{name} is already depermitted from discussion {disc}.\n"));
                                }
                            } else {
                                self.discussion.add_denied(s.name());
                                if self.discussion.is_member(&s) {
                                    self.remove_depermitted_member(session, terminal, &s);
                                } else {
                                    s.enqueue(DepermitNotify::new(&self.discussion, session, false, None));
                                    terminal.output(&format!("You have depermitted {name} from discussion {disc}.\n"));
                                }
                            }
                        } else if self.discussion.is_allowed(&s) {
                            self.discussion.remove_allowed(&s);
                            if self.discussion.is_member(&s) {
                                self.remove_depermitted_member(session, terminal, &s);
                            } else {
                                s.enqueue(DepermitNotify::new(&self.discussion, session, false, None));
                                terminal.output(&format!("You have depermitted {name} from discussion {disc}.\n"));
                            }
                        } else if self.discussion.is_denied(&s) {
                            if self.discussion.is_member(&s) {
                                self.remove_depermitted_member(session, terminal, &s);
                            } else {
                                terminal.output(&format!("{name} is already explicitly depermitted from private discussion {disc}.\n"));
                            }
                        } else {
                            self.discussion.add_denied(s.name());
                            if self.discussion.is_member(&s) {
                                self.remove_depermitted_member(session, terminal, &s);
                            } else {
                                s.enqueue(DepermitNotify::new(&self.discussion, session, true, None));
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

    #[instrument(level = "debug", skip_all, fields(session = session.id()))]
    fn appoint(&self, session: &Session, terminal: &mut Terminal, args: &str) {
        let disc = self.discussion.name();

        if self.discussion.is_creator(session) || self.discussion.is_moderator(session) || session.priv_level() >= 50 {
            // Parse names the same way as /send, and process each name.
            let mut names = String::new();
            parse_sendlist(args, &mut names);
            let mut count = 0;
            for user in names.split(SEPARATOR) {
                let user = user.trim();
                if user.is_empty() {
                    continue; // Skip empty names.
                }
                count += 1;
                let (found_session, matches) = session.find_session(user);
                if let Some(s) = found_session {
                    let s_name = s.name();
                    let name = s.name_only();
                    if self.discussion.is_moderator(&s) {
                        terminal.output(&format!("{name} is already a moderator of discussion {disc}.\n"));
                    } else {
                        self.discussion.add_moderator(s_name);
                        let out: Arc<Output> = AppointNotify::new(&self.discussion, session, &s).into();
                        self.enqueue_others(out.clone(), session);
                        // Also notify the session if it isn't a member.
                        if s != *session && !self.discussion.is_member(&s) {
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

    #[instrument(level = "debug", skip_all, fields(session = session.id()))]
    fn unappoint(&self, session: &Session, terminal: &mut Terminal, args: &str) {
        let disc = self.discussion.name();

        if self.discussion.is_creator(session) || self.discussion.is_moderator(session) {
            // Parse names the same way as /send, and process each name.
            let mut names = String::new();
            parse_sendlist(args, &mut names);
            let mut count = 0;
            for user in names.split(SEPARATOR) {
                let user = user.trim();
                if user.is_empty() {
                    continue; // Skip empty names.
                }
                count += 1;
                let (found_session, matches) = session.find_session(user);
                if let Some(s) = found_session {
                    let name = s.name_only();
                    if self.discussion.is_creator(&s) {
                        terminal.output(&format!("{name} is the creator of discussion {disc} and may not be unappointed.\n"));
                    } else if self.discussion.is_moderator(&s) {
                        self.discussion.remove_moderator(&s);
                        let out: Arc<Output> = UnappointNotify::new(&self.discussion, session, &s).into();
                        self.enqueue_others(out.clone(), session);
                        // Also notify the session if it isn't a member.
                        if s != *session && !self.discussion.is_member(&s) {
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
    assert_send_sync_static::<DiscussionMsg>();
    assert_send_sync_static::<DiscussionObj>();
    assert_send_sync_static::<Request>();
};
