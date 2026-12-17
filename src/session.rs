// -*- Rust -*-
//
// Session class interface and implementation.
//
// Copyright 1992-2026 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

use crate::VERSION;
use crate::atomic::{
    AtomicAwayState, AtomicEditorOption, AtomicHashMap, AtomicMessageOption, AtomicName, AtomicSendlistOption, AtomicText, AtomicTimestamp, AtomicUserOption,
};
use crate::config::Config;
use crate::constants::*;
use crate::directory::{Directory, Named};
use crate::discussion::Discussion;
use crate::editor::Editor;
use crate::format_text;
use crate::login::{Login, LoginMsg};
use crate::name::Name;
use crate::output::*;
use crate::outstr::OutputStream;
use crate::phoenix::{getword, match_, system_uptime, trim};
use crate::sendlist::{Sendlist, parse_sendlist};
use crate::server::Server;
use crate::set::{OrderedSet, Set};
use crate::string::{atoi, isalpha, isdigit, isspace, length};
use crate::tasks::task_list;
use crate::terminal::Terminal;
use crate::text::{Text, fold_case};
use crate::timestamp::Timestamp;
use crate::user::{USER_MANAGER, User, UserError};
use async_backtrace::framed;
use parking_lot::Mutex;
use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock};
use tokio::sync::mpsc;
use tracing::{Instrument, Span, info, info_span, instrument, warn};

// Degrees of "away" status.
repr_u8_enum! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
    pub enum AwayState {
        Here = 0,
        Away = 1,
        Busy = 2,
        Gone = 3,
    }
    default = Here
}

// Session and/or discussion found to match a sendlist string, each with the set of sessions or discussions which
// matched it.
pub type Sendable = (Option<Session>, Vec<Session>, Option<Discussion>, Vec<Discussion>);

pub const REPORT_IDLE_DEFAULT: i64 = 10; // Report idle time of this many minutes or more.

pub static SESSION_COUNTER: AtomicUsize = AtomicUsize::new(1); // Next session ID.

// default session-level system variables
pub static DEFAULTS: LazyLock<AtomicHashMap<String, String>> = LazyLock::new(|| {
    // Default session-level system variables for all users.
    let mut map = HashMap::new();
    map.insert(String::from("time_format"), String::from("verbose"));
    AtomicHashMap::new(map)
});

const RECENT_MAX: usize = 8; // Recent messages to remember, in case they arrive again.

// Messages to a session.
#[derive(Debug)]
pub enum SessionMsg {
    Enqueue(Arc<Output>),        // output for the session history
    Acknowledged(Editor, usize), // the editor's connection has acknowledged this many more entries of the history
    InputLine(Terminal),         // an input line, in the terminal it was typed on
    SignOn(Terminal, Editor),    // a login has created this session for its connection, and is finished with it
    Attach(Terminal, Editor),    // a login attaches its connection to this session, and is finished with it
    Detached(Editor, bool),      // the editor's connection has closed, or is closing (and whether that was intended)
    Nuke(Nuke),                  // !nuke command
    UserRemoved,                 // the session's user has been removed from the password file
    Closed,                      // the session has closed
}

// Request to nuke a session.
#[derive(Debug)]
pub struct Nuke {
    by: Name,      // who is doing this
    by_user: Text, // and their user name, for the log
    drain: bool,   // drain the connection first?
}

// Session actor: the state of a session which only its own task uses.  The task lasts for as long as the session is
// signed on, attached to a connection or not.
#[derive(Debug)]
pub struct SessionObj {
    session: Session,                        // handle of this session
    rx: mpsc::UnboundedReceiver<SessionMsg>, // mailbox of this session
    history: OutputStream,                   // session history: output which hasn't been acknowledged
    to: Option<Editor>,                      // editor which the history is sent to, while attached
    recent: VecDeque<Arc<Output>>,           // recent messages which could arrive again
}

impl SessionObj {
    // Act on the messages sent to this session, until it has closed.
    #[framed]
    pub async fn run(mut self) {
        let mut batch = VecDeque::new();
        loop {
            let msg = match batch.pop_front() {
                Some(msg) => msg,
                None => match self.rx.recv().await {
                    Some(msg) => msg,
                    None => return,
                },
            };
            match msg {
                SessionMsg::Enqueue(out) => {
                    self.receive(out);

                    // Take whatever other output is waiting, so that the editor gets all of it together.
                    while let Ok(msg) = self.rx.try_recv() {
                        batch.push_back(msg);
                    }
                    while let Some(SessionMsg::Enqueue(_)) = batch.front()
                        && let Some(SessionMsg::Enqueue(out)) = batch.pop_front()
                    {
                        self.receive(out);
                    }
                    self.history.send(self.to.as_ref());
                }
                SessionMsg::Acknowledged(editor, count) => {
                    // (An acknowledgement from a connection which the session has left means nothing now.)
                    if self.to.as_ref() == Some(&editor) {
                        for _ in 0..count {
                            self.history.acknowledge();
                        }
                    }
                }
                SessionMsg::InputLine(mut terminal) => {
                    self.history.dequeue(); // Dequeue all acknowledged output.

                    let line = terminal.take_line();
                    if self.session.signed_on() {
                        let passwd = self.session.0.passwd.lock().take();
                        match passwd {
                            Some(state) => self.session.handle_passwd_input(&mut terminal, state, &line).await,
                            None => self.session.process_input(&mut terminal, &line).await,
                        }
                    }
                    let line = terminal.line_echoed().then_some(line);
                    self.respond(terminal, line);
                    self.session.server().notify();
                }
                SessionMsg::SignOn(mut terminal, editor) => {
                    editor.logged_in(&self.session);
                    terminal.set_prompt(""); // A session has no prompt.
                    self.session.sign_on(&mut terminal).await;
                    self.respond(terminal, None); // (The blurb was typed at the last prompt of the login, so it isn't recorded.)
                    self.session.server().notify();
                }
                SessionMsg::Attach(terminal, editor) => self.attach(terminal, editor),
                SessionMsg::Detached(editor, intentional) => {
                    self.detach(&editor, intentional).await;
                    self.session.server().notify();
                }
                SessionMsg::Nuke(nuke) => {
                    self.nuke(nuke).await;
                    self.session.server().notify();
                }
                SessionMsg::UserRemoved => {
                    USER_MANAGER.update_all().await; // Update user accounts.  (The user may be back.)
                    if self.session.editor().is_none() && self.session.user().is_some_and(|user| user.removed()) {
                        let who = self.session.name_user();
                        info!("Closing detached session {who}; account removed.");
                        self.session.close(true, None).await;
                    }
                    self.session.server().notify();
                }
                SessionMsg::Closed => {
                    // A login could be attaching its connection to this session just now.
                    self.rx.close();
                    while let Ok(msg) = self.rx.try_recv() {
                        batch.push_back(msg);
                    }
                    for msg in batch {
                        if let SessionMsg::Attach(terminal, editor) = msg {
                            Login::again(&self.session.server(), &editor, terminal);
                        }
                    }
                    return;
                }
            }
        }
    }

    // Add output to the session history, unless it is another copy of a message which has already arrived.  A message to
    // several discussions, or to a discussion and to this session by name, is delivered once for each.
    //
    // (Copies are the same object: two messages which say the same thing are both kept.  Only messages which could
    // arrive again are remembered, and only the most recent ones, so at worst a late copy is displayed twice.)
    fn receive(&mut self, out: Arc<Output>) {
        if out.multi_path(&self.session) {
            if self.recent.iter().any(|recent| Arc::ptr_eq(recent, &out)) {
                return;
            }
            if self.recent.len() == RECENT_MAX {
                self.recent.pop_front();
            }
            self.recent.push_back(out.clone());
        }
        self.history.enqueue(None, out);
    }

    // Attach the session to the connection of a login, which gives up the connection and its terminal.  If the session is
    // attached to another connection, it is transferred from that one.
    #[instrument(level = "debug", skip_all)]
    fn attach(&mut self, mut terminal: Terminal, editor: Editor) {
        terminal.set_prompt(""); // A session has no prompt.
        *self.session.0.passwd.lock() = None; // (Not even if it had one for a password on another connection.)

        let who = self.session.name_user();
        let conn = editor.conn();
        Span::current().record("conn", conn); // (The span of this task.)
        let old = self.session.editor();
        self.session.set_editor(Some(editor.clone()));
        if let Some(old) = old {
            let old_conn = old.conn();
            info!("Transfer: {who} from conn {old_conn}.");
            old.set_session(None);
            old.display("*** This session has been transferred to a new connection. ***\n");
            old.close(true);
            self.session.enqueue_others(TransferNotify::new(self.session.name()));
        } else {
            info!("Attach: {who}.");
            self.session.enqueue_others(AttachNotify::new(self.session.name()));
        }
        editor.logged_in(&self.session); // (Before the terminal goes home, and the next input line comes.)
        terminal.release();

        // Review detached output.
        self.history.enqueue(None, TextOutput::new("*** End of reviewed output. ***\n").into());
        self.history.attach(Some(&editor));
        self.to = Some(editor);
    }

    // Detach the session from a connection, or close the session if it can't be attached again.
    #[instrument(level = "debug", skip_all, fields(intentional = intentional))]
    #[framed]
    async fn detach(&mut self, editor: &Editor, intentional: bool) {
        if self.session.editor().as_ref() != Some(editor) {
            return; // (The session has already left this connection.)
        }
        USER_MANAGER.update_all().await; // Update user accounts.
        if self.session.priv_level() > 0 && !self.session.user().is_some_and(|user| user.removed()) {
            let who = self.session.name_user();
            if intentional {
                info!("Detach: {who}. (intentional)");
            } else {
                info!("Detach: {who}. (accidental)");
            }
            self.session.enqueue_others(DetachNotify::new(self.session.name(), intentional));
            self.session.set_editor(None);
            self.to = None;
            Span::current().record("conn", ""); // (No connection.)
        } else {
            self.session.close(true, None).await;
        }
    }

    // Nuke the session: detach it (unintentionally), notifying others, or close it if it can't be detached, and close its
    // connection.
    #[instrument(level = "debug", skip_all)]
    #[framed]
    async fn nuke(&mut self, nuke: Nuke) {
        let Nuke { by, by_user, drain } = nuke;
        let who = self.session.name_user();
        if let Some(editor) = self.session.editor() {
            info!("{who} has been nuked by {by_user}.");
            if drain {
                editor.display(&format!("\x07\x07\x07*** You have been nuked by {by}. ***\n"));
            }
            editor.close(drain); // (Immediately, without sending anything more, unless the connection is drained first.)
            self.detach(&editor, false).await;
        } else {
            info!("{who}, detached, has been nuked by {by_user}.");
            self.session.close(true, None).await;
        }
    }

    // Send the terminal home with the response to an input line, after recording the line and its response in the
    // session history, if they are to be recorded.
    fn respond(&self, mut terminal: Terminal, line: Option<String>) {
        if terminal.recorded() && self.session.signed_on() && self.session.editor().is_some() {
            let response = terminal.take_response();
            if line.as_ref().is_some_and(|line| !line.is_empty()) || !response.is_empty() {
                let entry: Arc<Output> = Interaction::new(terminal.id(), line.map(Text::from), response).into();
                self.history.enqueue_sent(entry.clone());
                terminal.set_entry(entry);
            }
        }
        terminal.release();
    }
}

// Session handle.  (This is cheap to clone; all clones refer to the same session.)
#[derive(Clone)]
pub struct Session(pub Arc<SessionInner>);

// A session handle is formatted for debugging as a one-line summary, and not as the data of the session.  Sessions are
// referred to by many things which they refer to in turn (their connection, their user, the members of their
// discussions, the recipients of their messages), so formatting the data would recurse without end.
impl fmt::Debug for Session {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let id = self.id();
        write!(f, "Session(#{id})")
    }
}

// Data about a particular session.
#[derive(Debug)]
pub struct SessionInner {
    pub id: usize,                                // session ID, unique while the server runs
    pub server: Server,                           // server this session belongs to
    pub user: AtomicUserOption,                   // user this session belongs to
    pub editor: AtomicEditorOption,               // editor of the connection for this session
    pub tx: mpsc::UnboundedSender<SessionMsg>,    // mailbox of this session
    pub user_vars: AtomicHashMap<String, String>, // session-level user variables
    pub sys_vars: AtomicHashMap<String, String>,  // session-level system variables
    pub login_time: AtomicTimestamp,              // time logged in
    pub idle_since: AtomicTimestamp,              // time session has been idle since
    pub away: AtomicAwayState,                    // here/away/busy/gone state
    pub signal_public: AtomicBool,                // Signal for public messages?
    pub signal_private: AtomicBool,               // Signal for private messages?
    pub signed_on: AtomicBool,                    // Session signed on?
    pub closing: AtomicBool,                      // Session closing?
    pub priv_level: AtomicI32,                    // current privilege level
    pub name: AtomicName,                         // current user name (pseudo) and blurb
    pub last_message: AtomicMessageOption,        // last message sent
    pub default_sendlist: AtomicSendlistOption,   // current default sendlist
    pub last_sendlist: AtomicSendlistOption,      // last explicit sendlist
    pub last_explicit: AtomicText,                // last explicit sendlist typed
    pub reply_sendlist: AtomicText,               // last explicit sendlist typed
    pub oops_text: AtomicText,                    // /oops message text
    pub passwd: Mutex<Option<PasswdState>>,       // what /passwd is waiting for, if anything
}

// Which password /passwd is waiting for.  (Passwords are only kept encrypted.)
#[derive(Clone, Debug)]
pub enum PasswdState {
    Current,
    New { old: Text },
    Again { old: Text, new: String },
}

// Sessions are compared by identity, and ordered and hashed by ID.  (It comes to the same, since each has an ID of its own, but
// a long list can be searched without looking at any of the sessions in it.)
impl PartialEq for Session {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for Session {}

impl PartialOrd for Session {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Session {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.id().cmp(&other.id())
    }
}

impl std::hash::Hash for Session {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.id().hash(state);
    }
}

impl Session {
    // constructor: a session is created when a login is completed.
    pub fn new(server: &Server, user: &User, name: &Text, t: &Editor, created: Timestamp) -> Self {
        let id = SESSION_COUNTER.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = mpsc::unbounded_channel();
        let session = Session(Arc::new(SessionInner {
            id,
            server: server.clone(),
            user: AtomicUserOption::new(Some(user.clone())),
            editor: AtomicEditorOption::new(Some(t.clone())), // Save Editor handle.
            tx,
            user_vars: AtomicHashMap::empty(),
            sys_vars: AtomicHashMap::empty(),
            login_time: AtomicTimestamp::new(created),
            idle_since: AtomicTimestamp::new(created),
            away: AtomicAwayState::new(AwayState::Here), // Default to "here".
            signal_public: AtomicBool::new(true),        // Default public signal on. (for now)
            signal_private: AtomicBool::new(true),       // Default private signal on.
            signed_on: AtomicBool::new(true),            // Session is signed on.
            closing: AtomicBool::new(false),
            priv_level: AtomicI32::new(user.priv_level()), // Initialize privilege level from User.
            name: AtomicName::new(Name::with_owner(Some(user.clone()), id, name.clone(), None)), // Save user's name.
            last_message: AtomicMessageOption::new(None),
            default_sendlist: AtomicSendlistOption::new(None),
            last_sendlist: AtomicSendlistOption::new(None),
            last_explicit: AtomicText::new(Text::default()),
            reply_sendlist: AtomicText::new(Text::default()),
            // Set default /oops text.
            oops_text: AtomicText::new(Text::from("Oops!  Sorry, that last message was intended for someone else...")),
            passwd: Mutex::new(None),
        }));

        // Start the task of this session.
        let obj = SessionObj { session: session.clone(), rx, history: OutputStream::new(), to: Some(t.clone()), recent: VecDeque::new() };
        let span = info_span!(parent: None, "session", conn = t.conn(), session = session.id());
        tokio::spawn(obj.run().instrument(span));

        session
    }

    // Get the list of signed-on sessions, as it is now.
    pub fn sessions() -> Arc<Vec<Session>> {
        Directory::current().sessions().clone()
    }

    // Get the list of active discussions, as it is now.
    pub fn discussions() -> Arc<Vec<Discussion>> {
        Directory::current().discussions().clone()
    }

    // Get the session ID.
    pub fn id(&self) -> usize {
        self.0.id
    }

    // Get the server this session belongs to.
    pub fn server(&self) -> Server {
        self.0.server.clone()
    }

    // Get the user this session belongs to, if any.
    pub fn user(&self) -> Option<User> {
        self.0.user.snapshot()
    }

    pub fn set_user(&self, value: Option<User>) {
        self.0.user.set(value);
    }

    // Get the editor of the connection for this session, if attached.
    pub fn editor(&self) -> Option<Editor> {
        self.0.editor.snapshot()
    }

    pub fn set_editor(&self, value: Option<Editor>) {
        self.0.editor.set(value);
    }

    // Return a single-character detached indicator.
    pub fn detached_indicator(&self) -> &str {
        if self.editor().is_some() { " " } else { "~" }
    }

    pub fn get_user_var(&self, key: impl AsRef<str>) -> Option<String> {
        self.0.user_vars.get(key.as_ref())
    }

    pub fn set_user_var(&self, key: impl Into<String>, value: impl Into<String>) {
        self.0.user_vars.insert(key.into(), value.into());
    }

    pub fn remove_user_var(&self, key: impl AsRef<str>) -> Option<String> {
        self.0.user_vars.remove(key.as_ref())
    }

    pub fn clear_user_vars(&self) {
        self.0.user_vars.set(HashMap::new());
    }

    pub fn get_sys_var(&self, key: impl AsRef<str>) -> Option<String> {
        self.0.sys_vars.get(key.as_ref())
    }

    pub fn set_sys_var(&self, key: impl Into<String>, value: impl Into<String>) {
        self.0.sys_vars.insert(key.into(), value.into());
    }

    pub fn remove_sys_var(&self, key: impl AsRef<str>) -> Option<String> {
        self.0.sys_vars.remove(key.as_ref())
    }

    pub fn clear_sys_vars(&self) {
        self.0.sys_vars.set(HashMap::new());
    }

    pub fn login_time(&self) -> Timestamp {
        self.0.login_time.snapshot()
    }

    pub fn set_login_time(&self, value: Timestamp) {
        self.0.login_time.set(value);
    }

    pub fn idle_since(&self) -> Timestamp {
        self.0.idle_since.snapshot()
    }

    pub fn set_idle_since(&self, value: Timestamp) {
        self.0.idle_since.set(value);
    }

    pub fn away(&self) -> AwayState {
        self.0.away.get()
    }

    pub fn set_away(&self, value: AwayState) {
        self.0.away.set(value);
    }

    pub fn signal_public(&self) -> bool {
        self.0.signal_public.load(Ordering::Relaxed)
    }

    pub fn set_signal_public(&self, value: bool) {
        self.0.signal_public.store(value, Ordering::Relaxed);
    }

    pub fn signal_private(&self) -> bool {
        self.0.signal_private.load(Ordering::Relaxed)
    }

    pub fn set_signal_private(&self, value: bool) {
        self.0.signal_private.store(value, Ordering::Relaxed);
    }

    pub fn signed_on(&self) -> bool {
        self.0.signed_on.load(Ordering::Relaxed)
    }

    pub fn set_signed_on(&self, value: bool) {
        self.0.signed_on.store(value, Ordering::Relaxed);
    }

    pub fn closing(&self) -> bool {
        self.0.closing.load(Ordering::Relaxed)
    }

    pub fn set_closing(&self, value: bool) {
        self.0.closing.store(value, Ordering::Relaxed);
    }

    pub fn priv_level(&self) -> i32 {
        self.0.priv_level.load(Ordering::Relaxed)
    }

    pub fn set_priv_level(&self, value: i32) {
        self.0.priv_level.store(value, Ordering::Relaxed);
    }

    // Check if the session has privileged access.
    pub fn privileged(&self) -> bool {
        self.priv_level() >= 50
    }

    // Get the current Name object: the user name (pseudo) with the blurb.
    pub fn name(&self) -> Name {
        self.0.name.snapshot()
    }

    // Get the current user name (pseudo) without the blurb.
    pub fn name_only(&self) -> Text {
        self.name().name().clone()
    }

    // Set the current user name (pseudo), keeping the blurb.
    pub fn set_name(&self, value: impl AsRef<str>) {
        let name = self.name();
        self.0.name.set(Name::for_session(self, value, name.blurb().cloned()));
    }

    // Does the user have a blurb?
    pub fn has_blurb(&self) -> bool {
        self.name().has_blurb()
    }

    // Get the current user blurb, if any.
    pub fn blurb(&self) -> Option<Text> {
        self.name().blurb().cloned()
    }

    // Set the current user blurb, keeping the name.
    pub fn set_blurb(&self, value: Option<Text>) {
        let name = self.name();
        self.0.name.set(Name::for_session(self, name.name(), value));
    }

    // Remove the current user blurb, if any.
    pub fn remove_blurb(&self) {
        if self.has_blurb() {
            self.set_blurb(None);
        }
    }

    // Set both name and blurb at once.
    pub fn set_name_and_blurb(&self, name: impl AsRef<str>, blurb: Option<Text>) {
        self.0.name.set(Name::for_session(self, name, blurb));
    }

    pub fn last_message(&self) -> Option<Message> {
        self.0.last_message.snapshot()
    }

    pub fn set_last_message(&self, value: Option<Message>) {
        self.0.last_message.set(value);
    }

    pub fn default_sendlist(&self) -> Option<Sendlist> {
        self.0.default_sendlist.snapshot()
    }

    pub fn set_default_sendlist(&self, value: Option<Sendlist>) {
        self.0.default_sendlist.set(value);
    }

    pub fn last_sendlist(&self) -> Option<Sendlist> {
        self.0.last_sendlist.snapshot()
    }

    pub fn set_last_sendlist(&self, value: Option<Sendlist>) {
        self.0.last_sendlist.set(value);
    }

    pub fn last_explicit(&self) -> Text {
        self.0.last_explicit.snapshot()
    }

    pub fn set_last_explicit(&self, value: impl Into<Text>) {
        self.0.last_explicit.set(value.into());
    }

    pub fn reply_sendlist(&self) -> Text {
        self.0.reply_sendlist.snapshot()
    }

    pub fn set_reply_sendlist(&self, sendlist: impl Into<Text>) {
        self.0.reply_sendlist.set(sendlist.into());
    }

    pub fn oops_text(&self) -> Text {
        self.0.oops_text.snapshot()
    }

    pub fn set_oops_text(&self, value: impl Into<Text>) {
        self.0.oops_text.set(value.into());
    }

    // Get the account name of the user this session belongs to.
    pub fn user_name(&self) -> Text {
        self.user().map(|user| user.username()).unwrap_or_default()
    }

    // Get the current user name with the account name, as used in the log.
    pub fn name_user(&self) -> Text {
        let name = self.name_only();
        let user_name = self.user_name();
        format_text!("{name} ({user_name})")
    }

    // Sign on: the session has just been added to the signed-on list.
    #[instrument(level = "debug", skip_all)]
    #[framed]
    pub async fn sign_on(&self, terminal: &mut Terminal) {
        let (Some(user), Some(editor)) = (self.user(), self.editor()) else { return };

        user.add_session(self.clone()); // Add session to user list.

        self.notify_entry(); // Notify other users of entry.

        // Print welcome banner and do a /who list and a /howmany.
        terminal.output("\n\nWelcome to Phoenix.  Type \"/help\" for a list of commands.\n\n");

        // Make sure discussion A exists, in case it was destroyed.
        self.server().ensure_discussion_a().await;

        // Automatic commands: (all enqueue output)
        self.do_join(terminal, "A").await;
        self.do_send(terminal, "A").await;
        self.do_who(terminal, "").await;
        self.do_howmany(terminal, "").await;

        editor.clear_history(); // Reset input history.
    }

    // Close session.
    //
    // If this is done by an input line of the session itself, its terminal is given: the connection is then closed when
    // the response to that line has been displayed, not at once.
    #[instrument(level = "debug", skip_all, fields(drain = drain))]
    #[framed]
    pub async fn close(&self, drain: bool, terminal: Option<&mut Terminal>) {
        self.server().exit(self).await;

        // Quit all discussions. (silently)  This is done first, so that anything this session sent to them has been
        // delivered before anyone is told that it has gone.
        for d in Self::discussions().iter() {
            if d.is_member(self) {
                d.leave(self).await;
            }
        }

        if self.signed_on() {
            self.notify_exit(); // Notify and log exit if signed on.
        }
        self.set_signed_on(false);

        // Close connection if attached.
        let editor = self.editor();
        self.set_editor(None);
        match (editor, terminal) {
            (Some(_), Some(terminal)) => terminal.close(drain),
            (Some(t), None) => t.close(drain),
            (None, _) => {}
        }

        // Disassociate from user.
        let user = self.user();
        self.set_user(None);
        if let Some(user) = user {
            user.remove_session(self);
        }

        // Release saved messages, sendlists and pending output, which could refer to other sessions (and to this one),
        // forming reference cycles.
        self.set_last_message(None);
        self.set_default_sendlist(None);
        self.set_last_sendlist(None);
        self.send(SessionMsg::Closed);
    }

    // Make sure discussion A exists.
    pub fn ensure_discussion_a() {
        if Directory::current().find("A").is_none() {
            // Silently create the discussion. (no creator)
            let discussion = Discussion::new(None, "A", "General Discussion", true);
            if Directory::add_discussion(&discussion) {
                discussion.spawn();
            }
        }
    }

    // Print to all sessions.
    pub fn announce(msg: &str) {
        for session in Self::sessions().iter() {
            session.enqueue(TextOutput::new(msg));
        }

        for login in Login::logins().iter() {
            login.send(LoginMsg::Announce(msg.to_string()));
        }
    }

    // Send a message to this session.  (If the session has closed, the message means nothing.)
    pub fn send(&self, msg: SessionMsg) {
        let _ = self.0.tx.send(msg);
    }

    // Enqueue an output object.  (It joins the session history when the session receives it: if the session is
    // processing an input line, that is after the line and its response.)
    pub fn enqueue(&self, out: impl Into<Arc<Output>>) {
        self.send(SessionMsg::Enqueue(out.into()));
    }

    // Enqueue output to others.
    pub fn enqueue_others(&self, out: impl Into<Arc<Output>>) {
        let out: Arc<Output> = out.into();
        for session in Self::sessions().iter() {
            if session != self {
                session.enqueue(out.clone());
            }
        }
    }

    // Find sessions/discussions matching sendlist string.
    pub fn find_sendable(&self, sendlist: &str, member: bool, exact: bool, do_sessions: bool, do_discussions: bool) -> Sendable {
        Self::find_sendable_for(Some(self), sendlist, member, exact, do_sessions, do_discussions)
    }

    // Find sessions/discussions matching sendlist string, on behalf of a session (if any; a login has none yet).
    pub fn find_sendable_for(me: Option<&Session>, sendlist: &str, member: bool, exact: bool, do_sessions: bool, do_discussions: bool) -> Sendable {
        let mut sessionmatches = Vec::new();
        let mut discussionmatches = Vec::new();
        let mut count = 0;
        let mut sessionlead = None;
        let mut discussionlead = None;
        let mut session = None;
        let mut discussion = None;

        if do_sessions
            && let Some(me) = me
            && sendlist.eq_ignore_ascii_case("me")
        {
            return (Some(me.clone()), vec![me.clone()], None, discussionmatches);
        }

        // A whole name comes before any part of another.
        let directory = Directory::current();
        let can_use = |d: &Discussion| !member || me.is_some_and(|me| d.is_member(me));
        match directory.find(sendlist) {
            Some(Named::Session(s)) if do_sessions => return (Some(s.clone()), vec![s.clone()], None, discussionmatches),
            Some(Named::Discussion(d)) if do_discussions && can_use(d) => return (None, sessionmatches, Some(d.clone()), vec![d.clone()]),
            _ if exact => return (None, sessionmatches, None, discussionmatches),
            _ => {}
        }

        let part = fold_case(sendlist);
        if do_sessions {
            for s in directory.sessions().iter() {
                if let Some(pos) = match_name(s.name().folded(), &part) {
                    if pos == 0 {
                        count += 1;
                        sessionlead = Some(s.clone());
                    }
                    sessionmatches.push(s.clone());
                }
            }
        }

        if do_discussions {
            for d in directory.discussions().iter().filter(|d| can_use(d)) {
                if let Some(pos) = match_name(d.folded_name(), &part) {
                    if pos == 0 {
                        count += 1;
                        discussionlead = Some(d.clone());
                    }
                    discussionmatches.push(d.clone());
                }
            }
        }

        if count == 1 {
            return (sessionlead, sessionmatches, discussionlead, discussionmatches);
        }

        if sessionmatches.len() + discussionmatches.len() == 1 {
            session = sessionmatches.first().cloned();
            discussion = discussionmatches.first().cloned();
        }

        (session, sessionmatches, discussion, discussionmatches)
    }

    // Find sessions matching sendlist string.
    pub fn find_session(&self, sendlist: &str) -> (Option<Session>, Vec<Session>) {
        let (session, matches, _, _) = self.find_sendable(sendlist, false, false, true, false);
        (session, matches)
    }

    // Find discussions matching sendlist string.
    pub fn find_discussion(&self, sendlist: &str, member: bool) -> (Option<Discussion>, Vec<Discussion>) {
        let (_, _, discussion, matches) = self.find_sendable(sendlist, member, false, false, true);
        (discussion, matches)
    }

    // Print a set of sessions.
    pub fn print_sessions<'a>(&self, terminal: &mut Terminal, sessions: impl IntoIterator<Item = &'a Session>) {
        for (i, session) in sessions.into_iter().enumerate() {
            if i > 0 {
                terminal.output(", ");
            }
            terminal.output(&session.name_only());
        }
    }

    // Print a set of discussions.
    pub fn print_discussions<'a>(&self, terminal: &mut Terminal, discussions: impl IntoIterator<Item = &'a Discussion>) {
        for (i, discussion) in discussions.into_iter().enumerate() {
            if i > 0 {
                terminal.output(", ");
            }
            terminal.output(&discussion.name());
        }
    }

    // Print sessions matching sendlist string.
    pub fn session_matches(&self, terminal: &mut Terminal, name: &str, matches: &[Session]) {
        let tmp = name.replace(UNQUOTED_UNDERSCORE, "_");

        if !matches.is_empty() {
            let count = matches.len();

            for (i, session) in matches.iter().enumerate() {
                match i {
                    0 if count == 1 => terminal.output(&format!("\"{tmp}\" matches one name: ")),
                    0 => terminal.output(&format!("\"{tmp}\" matches {count} names: ")),
                    _ if i == count - 1 => terminal.output(" and "),
                    _ => terminal.output(", "),
                }

                terminal.output(&session.name_only());
            }

            terminal.output(".\n");
        } else {
            terminal.output(&format!("No names matched \"{tmp}\".\n"));
        }
    }

    // Print discussions matching sendlist string.
    pub fn discussion_matches(&self, terminal: &mut Terminal, name: &str, matches: &[Discussion]) {
        let tmp = name.replace(UNQUOTED_UNDERSCORE, "_");

        if !matches.is_empty() {
            let count = matches.len();

            for (i, discussion) in matches.iter().enumerate() {
                match i {
                    0 if count == 1 => terminal.output(&format!("\"{tmp}\" matches one discussion: ")),
                    0 => terminal.output(&format!("\"{tmp}\" matches {count} discussions: ")),
                    _ if i == count - 1 => terminal.output(" and "),
                    _ => terminal.output(", "),
                }

                terminal.output(&discussion.name());
            }

            terminal.output(".\n");
        } else {
            terminal.output(&format!("No discussions matched \"{tmp}\".\n"));
        }
    }

    // Process normal input.
    #[framed]
    pub async fn process_input(&self, terminal: &mut Terminal, input: &str) {
        let mut line = input;

        // XXX Make ! normal for average users?  normal if not a valid command?
        if line.starts_with('!') {
            trim(&mut line);
            // XXX add !priv command?
            // XXX do individual privilege levels for each !command?
            if self.priv_level() < 50 {
                terminal.output("Sorry, all !commands are privileged.\n");
                return;
            }

            if match_(&mut line, "!restart", 8) {
                self.do_restart(terminal, line).await;
            } else if match_(&mut line, "!down", 5) {
                self.do_down(terminal, line).await;
            } else if match_(&mut line, "!nuke", 5) {
                self.do_nuke(terminal, line).await;
            } else if match_(&mut line, "!passwd", 7) {
                self.do_restore_passwd(terminal, line).await;
            } else if match_(&mut line, "!set", 4) {
                self.do_set_server(terminal, line).await;
            } else if match_(&mut line, "!display", 5) {
                self.do_display_server(terminal, line).await;
            } else if match_(&mut line, "!tasks", 6) {
                self.do_tasks(terminal, line).await;
            } else {
                terminal.output("Unknown !command.\n");
            }
        } else if line.starts_with('/') {
            trim(&mut line);
            if match_(&mut line, "/who", 2) {
                self.do_who(terminal, line).await;
            } else if match_(&mut line, "/idle", 2) {
                self.do_idle(terminal, line).await;
            } else if match_(&mut line, "/blurb", 3) {
                self.do_blurb(terminal, line, false).await;
            } else if match_(&mut line, "/here", 2) {
                self.do_here(terminal, line).await;
            } else if match_(&mut line, "/away", 2) {
                self.do_away(terminal, line).await;
            } else if match_(&mut line, "/busy", 2) {
                self.do_busy(terminal, line).await;
            } else if match_(&mut line, "/gone", 2) {
                self.do_gone(terminal, line).await;
            } else if match_(&mut line, "/help", 2) {
                self.do_help(terminal, line).await;
            } else if match_(&mut line, "/send", 2) {
                self.do_send(terminal, line).await;
            } else if match_(&mut line, "/bye", 4) {
                self.do_bye(terminal, line).await;
            } else if match_(&mut line, "/what", 3) {
                self.do_what(terminal, line).await;
            } else if match_(&mut line, "/join", 2) {
                self.do_join(terminal, line).await;
            } else if match_(&mut line, "/quit", 2) {
                self.do_quit(terminal, line).await;
            } else if match_(&mut line, "/create", 3) {
                self.do_create(terminal, line).await;
            } else if match_(&mut line, "/destroy", 4) {
                self.do_destroy(terminal, line).await;
            } else if match_(&mut line, "/permit", 4) {
                self.do_permit(terminal, line).await;
            } else if match_(&mut line, "/depermit", 4) {
                self.do_depermit(terminal, line).await;
            } else if match_(&mut line, "/appoint", 4) {
                self.do_appoint(terminal, line).await;
            } else if match_(&mut line, "/unappoint", 10) {
                self.do_unappoint(terminal, line).await;
            } else if match_(&mut line, "/passwd", 5) {
                self.do_passwd(terminal, line).await;
            } else if match_(&mut line, "/rename", 7) {
                self.do_rename(terminal, line).await;
            } else if match_(&mut line, "/clear", 3) {
                self.do_clear(terminal, line).await;
            } else if match_(&mut line, "/unidle", 7) {
                self.do_unidle(terminal, line).await;
            } else if match_(&mut line, "/detach", 4) {
                self.do_detach(terminal, line).await;
            } else if match_(&mut line, "/howmany", 3) {
                self.do_howmany(terminal, line).await;
            } else if match_(&mut line, "/why", 4) {
                self.do_why(terminal, line).await;
            } else if match_(&mut line, "/date", 3) {
                self.do_date(terminal, line).await;
            } else if match_(&mut line, "/signal", 3) {
                self.do_signal(terminal, line).await;
            } else if match_(&mut line, "/set", 4) {
                self.do_set(terminal, line).await;
            } else if match_(&mut line, "/display", 2) {
                self.do_display(terminal, line).await;
            } else if match_(&mut line, "/also", 3) {
                self.do_also(terminal, line).await;
            } else if match_(&mut line, "/oops", 3) {
                self.do_oops(terminal, line).await;
            } else {
                terminal.output("Unknown /command.  Type /help for help.\n");
            }
        } else if line == " " {
            self.do_reset(terminal).await;
        } else if !line.is_empty() {
            self.do_message(terminal, line).await;
        }
    }

    // Notify other users of entry and log.
    pub fn notify_entry(&self) {
        let who = self.name_user();
        let session = self.id();
        if let Some(editor) = self.editor() {
            let conn = editor.conn();
            info!(conn, session, "Enter: {who}.");
        } else {
            info!(session, "Enter: {who}, detached.");
        }
        let now = Timestamp::now();
        self.set_login_time(now);
        self.set_idle_since(now);
        self.enqueue_others(EntryNotify::new(self.name(), now.time()));
    }

    // Notify other users of exit and log.
    pub fn notify_exit(&self) {
        let who = self.name_user();
        let session = self.id();
        if let Some(editor) = self.editor() {
            let conn = editor.conn();
            info!(conn, session, "Exit: {who}.");
        } else {
            info!(session, "Exit: {who}, detached.");
        }
        self.enqueue_others(ExitNotify::new(self.name()));
    }

    // Print time value, long format.
    pub fn print_time_long(&self, terminal: &mut Terminal, minutes: i64) {
        let mut format = 0; // 0 = verbose, 1 = both, 2 = terse.

        // Determine time format to use.
        let time_format = self.get_sys_var("time_format");
        let time_format = time_format.or_else(|| DEFAULTS.get("time_format")).unwrap_or_default();

        if time_format == "verbose" {
            format = 0;
        }
        if time_format == "both" {
            format = 1;
        }
        if time_format == "terse" {
            format = 2;
        }

        // Print time in one or both formats.
        let mut minutes = minutes;
        let mut hours = minutes / 60;
        let days = hours / 24;
        minutes -= hours * 60;
        hours -= days * 24;
        if format <= 1 {
            if days != 0 || hours != 0 || minutes != 0 {
                if minutes == 0 {
                    terminal.output(" exactly");
                }
                if days != 0 {
                    let s = if days == 1 { "" } else { "s" };
                    let and = if hours != 0 && minutes != 0 {
                        ","
                    } else if hours != 0 || minutes != 0 {
                        " and"
                    } else {
                        ""
                    };
                    terminal.output(&format!(" {days} day{s}{and}"));
                }
                if hours != 0 {
                    let s = if hours == 1 { "" } else { "s" };
                    let and = if minutes != 0 { " and" } else { "" };
                    terminal.output(&format!(" {hours} hour{s}{and}"));
                }
                if minutes != 0 {
                    let s = if minutes == 1 { "" } else { "s" };
                    terminal.output(&format!(" {minutes} minute{s}"));
                }
            } else {
                terminal.output(" under a minute");
            }
        }
        if format >= 1 {
            terminal.output(" ");
        }
        if format == 1 {
            terminal.output("(");
        }
        if format >= 1 {
            if days != 0 {
                terminal.output(&format!("{days}d{hours:02}:{minutes:02}"));
            } else {
                terminal.output(&format!("{hours}:{minutes:02}"));
            }
        }
        if format == 1 {
            terminal.output(")");
        }
    }

    // Reset/return idle time, maybe report.
    pub fn reset_idle(&self, terminal: &mut Terminal, min: i64) -> i64 {
        let now = Timestamp::now();
        let idle = (now - self.idle_since()) / 60;

        if min != 0 && idle >= min {
            terminal.output("[You were idle for");
            self.print_time_long(terminal, idle);
            terminal.output(".]\n");
        }

        self.set_idle_since(now);
        idle
    }

    // Set idle time.
    pub fn set_idle(&self, terminal: &mut Terminal, args: &str) {
        let now = Timestamp::now();
        let args = args.as_bytes();
        let mut pos = 0;
        let (mut days, mut hours) = (0i64, 0i64);
        let mut idle = (now - self.idle_since()) / 60;

        let skip_space = |pos: &mut usize| {
            while *pos < args.len() && isspace(args[*pos] as char) {
                *pos += 1;
            }
        };
        // Parse a number.  (It saturates if it is too large, as does the arithmetic below.  The C++ code limits each number
        // to 8 digits and answers "Time specification too large." instead.)
        let get_number = |pos: &mut usize| {
            let mut num = 0i64;
            while *pos < args.len() && isdigit(args[*pos] as char) {
                num = num.saturating_mul(10).saturating_add(i64::from(args[*pos] - b'0'));
                *pos += 1;
            }
            num
        };

        skip_space(&mut pos);
        if pos >= args.len() || !isdigit(args[pos] as char) {
            terminal.output("Syntax error in time specification.  Format: <d>d<hh>:<mm>\n");
            return;
        }
        let mut num = get_number(&mut pos);
        skip_space(&mut pos);
        if pos < args.len() && (args[pos] == b'd' || args[pos] == b'D') {
            days = num;
            pos += 1;
            skip_space(&mut pos);
            num = get_number(&mut pos);
            skip_space(&mut pos);
        }
        if pos < args.len() && args[pos] == b':' {
            hours = num;
            pos += 1;
            skip_space(&mut pos);
            num = get_number(&mut pos);
            skip_space(&mut pos);
        }
        if pos < args.len() {
            // Anything else is an error.
            terminal.output("Syntax error in time specification.  Format: <d>d<hh>:<mm>\n");
            return;
        }
        let minutes = num;
        let seconds = days.saturating_mul(24).saturating_add(hours).saturating_mul(60).saturating_add(minutes).saturating_mul(60);
        let when = now.time().saturating_sub(seconds);

        if when < self.login_time().time() && self.priv_level() < 50 {
            terminal.output("Sorry, you can't be idle longer than you've been signed on.\n");
            return;
        } else {
            // No earlier than the start of 1970.  (A time of 0 would mean "now".)
            self.set_idle_since(Timestamp::new(when.max(1)));
            if self.idle_since() < self.login_time() {
                self.set_login_time(self.idle_since());
            }
        }

        if idle != 0 && idle != (now - self.idle_since()) / 60 {
            terminal.output("[You were idle for");
            self.print_time_long(terminal, idle);
            terminal.output(".]\n");
        }

        if idle == (now - self.idle_since()) / 60 {
            terminal.output("Your idle time is still");
            self.print_time_long(terminal, idle);
            terminal.output(".\n");
        } else {
            idle = (now - self.idle_since()) / 60;
            if idle != 0 {
                terminal.output("Your idle time has been set to");
                self.print_time_long(terminal, idle);
                terminal.output(".\n");
            } else {
                terminal.output("Your idle time has been reset.\n");
                self.set_idle_since(now);
            }
        }
    }

    // Parse a number of seconds for !restart or !down, defaulting to 30 seconds.  Returns None if the argument isn't a
    // positive number.
    pub fn parse_seconds(args: &str) -> Option<i64> {
        if args.is_empty() {
            return Some(30);
        }
        let mut seconds = 0;
        let mut args = args;
        while let Some(digit) = args.chars().next().and_then(|c| c.to_digit(10)) {
            if seconds > 9_999_999 {
                return None; // Limit to 8 digits.
            }
            seconds = seconds * 10 + i64::from(digit);
            args = &args[1..];
        }
        (args.trim_start_matches(isspace).is_empty() && seconds > 0).then_some(seconds)
    }

    // Do !restart command.
    #[instrument(level = "debug", skip_all)]
    #[framed]
    pub async fn do_restart(&self, terminal: &mut Terminal, args: &str) {
        let mut args = args;
        let who = self.name_user();
        let name = self.name();

        if args == "!" {
            Self::announce(&format!("*** {name} has restarted Phoenix! ***\n"));
            self.server().schedule_restart(who, None);
        } else if match_(&mut args, "cancel", 0) {
            match self.server().cancel_shutdown() {
                Some(false) => {
                    info!("Shutdown cancelled by {who}.");
                    Self::announce(&format!("*** {name} has cancelled the server shutdown. ***\n"));
                }
                Some(true) => {
                    info!("Restart cancelled by {who}.");
                    Self::announce(&format!("*** {name} has cancelled the server restart. ***\n"));
                }
                None => terminal.output("The server was not about to shut down.\n"),
            }
        } else {
            let Some(seconds) = Self::parse_seconds(args) else {
                terminal.output("Usage: !restart [<seconds>|!|cancel]\n");
                return;
            };
            Self::announce(&format!("*** {name} has restarted Phoenix! ***\n"));
            self.server().schedule_restart(who, Some(seconds));
        }
    }

    // Do !down command.
    #[instrument(level = "debug", skip_all)]
    #[framed]
    pub async fn do_down(&self, terminal: &mut Terminal, args: &str) {
        let mut args = args;
        let who = self.name_user();
        let name = self.name();

        if args == "!" {
            Self::announce(&format!("*** {name} has shut down Phoenix! ***\n"));
            self.server().schedule_shutdown(who, None);
        } else if match_(&mut args, "cancel", 0) {
            match self.server().cancel_shutdown() {
                Some(false) => {
                    info!("Shutdown cancelled by {who}.");
                    Self::announce(&format!("*** {name} has cancelled the server shutdown. ***\n"));
                }
                Some(true) => {
                    info!("Restart cancelled by {who}.");
                    Self::announce(&format!("*** {name} has cancelled the server restart. ***\n"));
                }
                None => terminal.output("The server was not about to shut down.\n"),
            }
        } else {
            let Some(seconds) = Self::parse_seconds(args) else {
                terminal.output("Usage: !down [<seconds>|!|cancel]\n");
                return;
            };
            Self::announce(&format!("*** {name} has shut down Phoenix! ***\n"));
            self.server().schedule_shutdown(who, Some(seconds));
        }
    }

    // Do !set command: change a setting of the server, until it is restarted.
    #[instrument(level = "debug", skip_all)]
    #[framed]
    pub async fn do_set_server(&self, terminal: &mut Terminal, args: &str) {
        let mut args = args;
        let Some(name) = getword(&mut args, EQUALS).filter(|_| !args.is_empty()) else {
            terminal.output("Usage: !set <setting>=<value>\n");
            return;
        };
        let name = name.to_ascii_lowercase().replace('-', "_");
        let setting = |config: &Config| config.settings().into_iter().find(|(other, _, _)| *other == name).map(|(_, value, _)| value);
        if setting(&self.server().config()).is_none() {
            terminal.output(&format!("Unknown setting: \"{name}\"\n"));
            return;
        }
        match self.server().set(&name, args.trim_end_matches(isspace)).await {
            Some(Ok(before)) => {
                let who = self.name_user();
                let (before, value) = (setting(&before).unwrap_or_default(), setting(&self.server().config()).unwrap_or_default());
                info!("Setting {name} changed by {who}: {value} (was {before}).");
                terminal.output(&format!("{name} is now {value}, until the server is restarted.  (It was {before}.)\n"));
            }
            Some(Err(err)) => terminal.output(&format!("{err}.  (not changed)\n")),
            None => terminal.output("The server is shutting down.  (not changed)\n"),
        }
    }

    // Do !display command: display settings of the server.
    #[instrument(level = "debug", skip_all)]
    #[framed]
    pub async fn do_display_server(&self, terminal: &mut Terminal, args: &str) {
        let settings = self.server().config().settings();
        if args.is_empty() {
            terminal.output("Settings of the server:\n\n");
            for (name, value, changeable) in settings {
                let readonly = if changeable { "" } else { "  (can't be changed with !set)" };
                terminal.output(&format!("   {name:<18} = {value}{readonly}\n"));
            }
            return;
        }
        let mut args = args;
        while let Some(name) = getword(&mut args, COMMA) {
            let name = name.to_ascii_lowercase().replace('-', "_");
            match settings.iter().find(|(other, _, _)| *other == name) {
                Some((name, value, _)) => terminal.output(&format!("{name} = {value}\n")),
                None => terminal.output(&format!("Unknown setting: \"{name}\"\n")),
            }
        }
    }

    // Do !tasks command: list the running tasks, and what they are waiting for.
    #[instrument(level = "debug", skip_all)]
    #[framed]
    pub async fn do_tasks(&self, terminal: &mut Terminal, args: &str) {
        if !args.is_empty() {
            terminal.output("Usage: !tasks\n");
            return;
        }
        terminal.skip_history(); // This is about right now.
        terminal.output(&task_list());
    }

    // Do !passwd command.
    #[instrument(level = "debug", skip_all)]
    #[framed]
    pub async fn do_restore_passwd(&self, terminal: &mut Terminal, args: &str) {
        let mut args = args;
        if !match_(&mut args, "restore", 0) || !args.is_empty() {
            terminal.output("Usage: !passwd restore\n");
            return;
        }
        match USER_MANAGER.restore().await {
            Ok(()) => {
                let who = self.name_user();
                info!("Password file restored by {who}.");
                terminal.output("The password file has been restored.  (Any damaged one is \"passwd.bak\" now.)\n");
            }
            Err(err) => terminal.output(&format!("{err}.  (not restored)\n")),
        }
    }

    // Do !nuke command.
    #[instrument(level = "debug", skip_all)]
    #[framed]
    pub async fn do_nuke(&self, terminal: &mut Terminal, args: &str) {
        let (drain, args) = match args.strip_prefix('!') {
            Some(args) => (false, args),
            None => (true, args),
        };

        // Parse name the same way as /send.
        let mut target = String::new();
        parse_sendlist(args, &mut target);
        let target = target.trim_matches(isspace);

        match self.find_session(target) {
            (Some(session), _) => {
                let name = session.name_only();

                // Nuke target session.  // XXX Should require confirmation!
                if drain {
                    terminal.output(&format!("\"{name}\" has been nuked.\n"));
                } else {
                    terminal.output(&format!("\"{name}\" has been nuked immediately.\n"));
                }

                session.send(SessionMsg::Nuke(Nuke { by: self.name(), by_user: self.name_user(), drain }));
            }
            (_, matches) => {
                terminal.output("\x07\x07");
                self.session_matches(terminal, target, &matches);
            }
        }
    }

    // Do /bye command.
    #[instrument(level = "debug", skip_all)]
    #[framed]
    pub async fn do_bye(&self, terminal: &mut Terminal, _args: &str) {
        self.close(true, Some(terminal)).await; // Close session.
    }

    // Do /set command.
    #[instrument(level = "debug", skip_all)]
    #[framed]
    pub async fn do_set(&self, terminal: &mut Terminal, args: &str) {
        let Some(editor) = self.editor() else { return };
        let mut args = args;

        let var = getword(&mut args, EQUALS);
        let Some(mut var) = var.filter(|_| !args.is_empty()) else {
            terminal.output("Usage: /set <variable>=<value>\n");
            return;
        };

        if var.starts_with(DOLLAR_SIGN) {
            self.set_user_var(var.to_string(), args.to_string());
        } else if match_(&mut var, "echo", 0) {
            terminal.skip_history(); // This is about the terminal itself.

            // Check for "on" or "off" value for echo.
            let value = getword(&mut args, NULL);
            if value.is_some_and(|mut value| match_(&mut value, "on", 0)) {
                editor.set_echo(true);
                terminal.output("Remote echoing is now enabled.\n");
            } else if value.is_some_and(|mut value| match_(&mut value, "off", 0)) {
                editor.set_echo(false);
                terminal.output("Remote echoing is now disabled.\n");
            } else {
                terminal.output("Usage: /set echo=[on|off]\n");
            }
        } else if match_(&mut var, "height", 0) {
            if atoi(args) <= 0 {
                terminal.output("Usage: /set height=<number of rows>\n");
                return;
            }
            terminal.skip_history(); // This is about the terminal itself.
            let height = terminal.set_new_height(atoi(args));
            terminal.output(&format!("Terminal height is now set to {height}.\n"));
        } else if match_(&mut var, "idle", 0) {
            self.set_idle(terminal, args);
        } else if match_(&mut var, "time_format", 0) {
            if match_(&mut args, "verbose", 0) {
                self.set_sys_var(String::from("time_format"), String::from("verbose"));
            } else if match_(&mut args, "both", 0) {
                self.set_sys_var(String::from("time_format"), String::from("both"));
            } else if match_(&mut args, "terse", 0) {
                self.set_sys_var(String::from("time_format"), String::from("terse"));
            } else if match_(&mut args, "default", 0) {
                self.remove_sys_var("time_format");
            } else {
                terminal.output("Usage: /set time_format [terse|verbose|both|default]\n");
            }
        } else if match_(&mut var, "uptime", 0) {
            terminal.output("Server uptime is a readonly variable.\n");
        } else if match_(&mut var, "width", 0) {
            if atoi(args) <= 0 {
                terminal.output("Usage: /set width=<number of columns>\n");
                return;
            }
            terminal.skip_history(); // This is about the terminal itself.
            let width = terminal.set_new_width(atoi(args));
            terminal.output(&format!("Terminal width is now set to {width}.\n"));
        } else {
            terminal.output(&format!("Unknown system variable: \"{var}\"\n"));
        }
    }

    // Do /display command.
    #[instrument(level = "debug", skip_all)]
    #[framed]
    pub async fn do_display(&self, terminal: &mut Terminal, args: &str) {
        let Some(editor) = self.editor() else { return };
        let mut args = args;

        if args.is_empty() {
            terminal.output("Usage: /display <variable>[,<variable>...]\n");
            return;
        }

        // Count the variables which are about the terminal itself; if they all are, this isn't recorded.
        let mut variables = 0;
        let mut terminal_variables = 0;

        while let Some(mut var) = getword(&mut args, COMMA) {
            variables += 1;
            if var.starts_with(DOLLAR_SIGN) {
                let value = self.get_user_var(var);
                if let Some(value) = value {
                    terminal.output(&format!("{var} = \"{value}\"\n"));
                } else {
                    terminal.output(&format!("Unknown user variable: \"{var}\"\n"));
                }
            } else if match_(&mut var, "echo", 0) {
                terminal_variables += 1;
                if editor.get_echo() {
                    terminal.output("Remote echoing is currently enabled.\n");
                } else {
                    terminal.output("Remote echoing is currently disabled.\n");
                }
            } else if match_(&mut var, "height", 0) {
                terminal_variables += 1;
                let height = terminal.set_new_height(-1);
                terminal.output(&format!("Terminal height is currently set to {height}.\n"));
            } else if match_(&mut var, "idle", 0) {
                let now = Timestamp::now();

                terminal.output("Your idle time is");
                self.print_time_long(terminal, (now - self.idle_since()) / 60);
                terminal.output(".\n");
            } else if match_(&mut var, "time_format", 0) {
                terminal.output("Your time format is ");
                let mut time_format = self.get_sys_var("time_format");
                if time_format.is_none() {
                    time_format = DEFAULTS.get("time_format");
                    terminal.output("the default: ");
                }
                match time_format.as_deref() {
                    Some("verbose") => terminal.output("verbose.\n"),
                    Some("both") => terminal.output("both verbose and terse.\n"),
                    Some("terse") => terminal.output("terse.\n"),
                    _ => {}
                }
            } else if match_(&mut var, "uptime", 0) {
                let mut system = system_uptime();
                let server = self.server();
                let uptime = if system != 0 && server.server_start_uptime() != 0 {
                    (system - server.server_start_uptime()) / 60
                } else {
                    let now = Timestamp::now();

                    (now.time() - server.server_start_time()) / 60
                };

                terminal.output("This server has been running for");
                self.print_time_long(terminal, uptime);
                terminal.output(".\n");

                if system != 0 {
                    system /= 60;
                    terminal.output("(This machine has been running for");
                    self.print_time_long(terminal, system);
                    terminal.output(".)\n");
                }
            } else if match_(&mut var, "version", 0) {
                terminal.output(&format!("Phoenix server version: {VERSION}\n"));
            } else if match_(&mut var, "width", 0) {
                terminal_variables += 1;
                let width = terminal.set_new_width(-1);
                terminal.output(&format!("Terminal width is currently set to {width}.\n"));
            } else {
                terminal.output(&format!("Unknown system variable: \"{var}\"\n"));
            }
        }

        if terminal_variables == variables {
            terminal.skip_history(); // This is only about the terminal itself.
        }
    }

    // Do /clear command.
    #[instrument(level = "debug", skip_all)]
    #[framed]
    pub async fn do_clear(&self, terminal: &mut Terminal, _args: &str) {
        terminal.skip_history(); // This is about the terminal itself.

        // Clear the screen, if the terminal can.
        if let Some(terminal_type) = terminal.kind() {
            let mut out = String::new();
            terminal_type.clear_screen(&mut out);
            terminal.output(&out);
        }
    }

    // Do /detach command.
    #[instrument(level = "debug", skip_all)]
    #[framed]
    pub async fn do_detach(&self, terminal: &mut Terminal, _args: &str) {
        USER_MANAGER.update_all().await; // Update user accounts.
        if self.priv_level() > 0 && self.user().is_some_and(|user| user.removed()) {
            terminal.output("Your account has been removed, so you cannot detach.  Use /bye to sign off.\n");
        } else if self.priv_level() > 0 {
            self.reset_idle(terminal, REPORT_IDLE_DEFAULT);
            terminal.output("You have been detached.\n");
            terminal.close(true); // Drain connection, then close.
        } else {
            terminal.output("Guest users are not allowed to detach from the system.  Use /bye to sign off.\n");
        }
    }

    // Do /howmany command.
    #[instrument(level = "debug", skip_all)]
    #[framed]
    pub async fn do_howmany(&self, terminal: &mut Terminal, _args: &str) {
        let (mut here, mut away, mut busy, mut gone, mut attached, mut detached, mut total) = (0, 0, 0, 0, 0, 0, 0);

        for s in Self::sessions().iter() {
            match s.away() {
                AwayState::Here => here += 1,
                AwayState::Away => away += 1,
                AwayState::Busy => busy += 1,
                AwayState::Gone => gone += 1,
            }
            if s.editor().is_some() {
                attached += 1;
            } else {
                detached += 1;
            }
            total += 1;
        }

        // Return a count as a percentage of the total, rounded to the nearest integer.  (The C++ code would divide by
        // zero if nobody was signed on.)
        let percent = |count: i32| if total != 0 { (count * 200 + total) / (total * 2) } else { 0 };

        terminal.output("\nActive Users:\n\n  \"Here\"     \"Away\"     \"Busy\"     \"Gone\"    Attached   Detached    Total\n");
        let here_pct = percent(here);
        let away_pct = percent(away);
        let busy_pct = percent(busy);
        let gone_pct = percent(gone);
        let attached_pct = percent(attached);
        let detached_pct = percent(detached);
        terminal.output(&format!(" {here:3} {here_pct:3}%   {away:3} {away_pct:3}%   {busy:3} {busy_pct:3}%   {gone:3} {gone_pct:3}%   {attached:3} {attached_pct:3}%   {detached:3} {detached_pct:3}%   {total:3} 100%\n"));
        let disc_count = Self::discussions().len();
        terminal.output(&format!("\nDiscussions in use: {disc_count}\n\n"));
    }

    // Output an item from a list.
    pub fn list_item(&self, terminal: &mut Terminal, flag: &mut bool, last: &mut String, str: &str) {
        if *flag {
            if !last.is_empty() {
                terminal.output(", ");
                terminal.output(last);
            }
            *last = str.to_string();
        } else {
            terminal.output(str);
            *flag = true;
        }
    }

    // Find the next comma which isn't quoted or escaped with a backslash, the same way as parse_sendlist().  Returns None
    // if there isn't one.
    pub fn find_unquoted_comma(p: &str) -> Option<usize> {
        let mut chars = p.char_indices();
        while let Some((pos, c)) = chars.next() {
            match c {
                BACKSLASH => {
                    chars.next();
                }
                QUOTE => loop {
                    match chars.next() {
                        None => return None, // Unterminated quote.
                        Some((_, QUOTE)) => break,
                        Some((_, BACKSLASH)) => {
                            chars.next()?;
                        }
                        Some(_) => {}
                    }
                },
                COMMA => return Some(pos),
                _ => {}
            }
        }
        None
    }

    // Get sessions for /who arguments.
    pub fn get_who_set(&self, terminal: &mut Terminal, args: &str, who: &mut OrderedSet<Session>, errors: &mut String, msg: &mut String) -> bool {
        let mut args = args;
        let mut send = String::new();
        let now = Timestamp::now();

        who.clear();
        errors.clear();
        msg.clear();

        // Check if anyone is signed on at all.  (One snapshot of the list serves the count and the traversal below, so
        // that they describe the same instant.)
        let sessions = Self::sessions();
        if sessions.is_empty() {
            terminal.output("Nobody is signed on.\n");
            return true;
        }

        let mut everyone = args.is_empty();
        let (mut here, mut away, mut busy, mut gone, mut attached, mut detached) = (false, false, false, false, false, false);
        let (mut active, mut inactive, mut doidle, mut unidle, mut privileged, mut guests) = (false, false, false, false, false, false);
        while !args.is_empty() {
            let mark = Self::find_unquoted_comma(args); // Commas may be quoted in names.
            let rest = mark.map(|mark| &args[mark + 1..]);
            if let Some(mark) = mark {
                args = &args[..mark];
            }

            // Check for categorical keywords (which may be separated by spaces); anything else is treated as a name, up
            // to the next comma.
            while !args.is_empty() {
                args = args.trim_start_matches(isspace); // Skip leading whitespace.
                if args.is_empty() {
                    break;
                }

                if match_(&mut args, "here", 4) {
                    here = true;
                } else if match_(&mut args, "away", 4) {
                    away = true;
                } else if match_(&mut args, "busy", 4) {
                    busy = true;
                } else if match_(&mut args, "gone", 4) {
                    gone = true;
                } else if match_(&mut args, "attached", 8) {
                    attached = true;
                } else if match_(&mut args, "detached", 8) {
                    detached = true;
                } else if match_(&mut args, "active", 6) {
                    active = true;
                } else if match_(&mut args, "inactive", 8) {
                    inactive = true;
                } else if match_(&mut args, "idle", 4) {
                    doidle = true;
                } else if match_(&mut args, "unidle", 6) {
                    unidle = true;
                } else if match_(&mut args, "privileged", 10) {
                    privileged = true;
                } else if match_(&mut args, "guests", 6) {
                    guests = true;
                } else if match_(&mut args, "everyone", 8) {
                    everyone = true;
                } else if match_(&mut args, "all", 3) {
                    active = true;
                    attached = true;
                } else {
                    if !send.is_empty() {
                        send.push(SEPARATOR);
                    }
                    parse_sendlist(args, &mut send); // Parse names the same way as /send.
                    break;
                }
            }
            args = rest.unwrap_or("");
        }
        let count =
            [here, away, busy, gone, attached, detached, active, inactive, doidle, unidle, privileged, guests, everyone].iter().filter(|&&flag| flag).count();

        let sendlist = Sendlist::new(self, &send, true, true, true);
        sendlist.expand(who, None);

        for s in sessions.iter().cloned() {
            let idle = (now - s.idle_since()) / 60;
            let editor = s.editor().is_some();
            let away_state = s.away();
            let is_active =
                (away_state == AwayState::Here && (idle < if editor { 60 } else { 10 })) || (away_state == AwayState::Away && editor && (idle < 10));
            if (here && away_state == AwayState::Here)
                || (away && away_state == AwayState::Away)
                || (busy && away_state == AwayState::Busy)
                || (gone && away_state == AwayState::Gone)
                || (attached && editor)
                || (detached && !editor)
                || (active && is_active)
                || (inactive && !is_active)
                || (doidle && idle >= 10)
                || (unidle && idle < 10)
                || (privileged && s.privileged())
                || (guests && s.priv_level() == 0)
                || everyone
            {
                who.add(s);
            }
        }

        if who.is_empty() {
            if count != 0 {
                let mut flag = false;
                let mut last = String::new();

                terminal.output("Nobody is ");
                if here {
                    self.list_item(terminal, &mut flag, &mut last, "\"here\"");
                }
                if away {
                    self.list_item(terminal, &mut flag, &mut last, "\"away\"");
                }
                if busy {
                    self.list_item(terminal, &mut flag, &mut last, "\"busy\"");
                }
                if gone {
                    self.list_item(terminal, &mut flag, &mut last, "\"gone\"");
                }
                if attached {
                    self.list_item(terminal, &mut flag, &mut last, "attached");
                }
                if detached {
                    self.list_item(terminal, &mut flag, &mut last, "detached");
                }
                if active {
                    self.list_item(terminal, &mut flag, &mut last, "active");
                }
                if inactive {
                    self.list_item(terminal, &mut flag, &mut last, "inactive");
                }
                if doidle {
                    self.list_item(terminal, &mut flag, &mut last, "idle");
                }
                if unidle {
                    self.list_item(terminal, &mut flag, &mut last, "unidle");
                }
                if privileged {
                    self.list_item(terminal, &mut flag, &mut last, "privileged");
                }
                if guests {
                    self.list_item(terminal, &mut flag, &mut last, "a guest");
                }
                if !last.is_empty() {
                    terminal.output(" or ");
                    terminal.output(&last);
                }
                terminal.output(".\n");
            }
            if !sendlist.errors().is_empty() {
                terminal.output("\x07\x07");
                terminal.output(&sendlist.errors());
            }
            return true;
        }

        *errors = sendlist.errors().to_string();

        if count != 0 {
            let sessions = sessions.len();
            if sessions == who.len() + 1 {
                *msg = String::from("(There is 1 other person signed on.)\n");
            } else if sessions > who.len() {
                let others = sessions - who.len();
                *msg = format!("(There are {others} other people signed on.)\n");
            }
        }

        false
    }

    // Do /who command.
    #[instrument(level = "debug", skip_all)]
    #[framed]
    pub async fn do_who(&self, terminal: &mut Terminal, args: &str) {
        let mut who = OrderedSet::new();
        let (mut errors, mut msg) = (String::new(), String::new());
        let now = Timestamp::now();
        let mut extend = 0;

        // Handle arguments.
        if self.get_who_set(terminal, args, &mut who, &mut errors, &mut msg) {
            return;
        }

        // Scan users for long idle times.
        for session in who.iter() {
            let days = (now - session.idle_since()) / 86400;
            if days == 0 {
                continue;
            }
            let mut i = days.to_string().len();
            if session.editor().is_none() || (now - session.login_time()) >= 31536000 {
                i += 1;
            }
            if i > extend {
                extend = i;
            }
        }

        // Output /who header.
        let pad = "";
        terminal.output(&format!(
            "\n Name                              On Since{pad:extend$}  Idle  Away\n ----                              --------{pad:extend$}  ----  ----\n"
        ));

        for session in who.iter() {
            let editor = session.editor().is_some();

            // Detached indicator.
            let detached = session.detached_indicator();
            terminal.output(detached);

            let tmp = session.name();
            terminal.output(tmp.column_display());
            if editor {
                let login_time = session.login_time();
                if (now - login_time) < 86400 {
                    terminal.output(&login_time.date(11, 8));
                } else if (now - login_time) < 31536000 {
                    terminal.output_char(SPACE);
                    terminal.output(&login_time.date(4, 6));
                    terminal.output_char(SPACE);
                } else {
                    terminal.output(&login_time.date(4, 4));
                    terminal.output(&login_time.date(20, 4));
                }
            } else {
                terminal.output("detached");
            }
            let idle = (now - session.idle_since()) / 60;
            if idle != 0 {
                let mut hours = idle / 60;
                let minutes = idle - hours * 60;
                let days = hours / 24;
                hours -= days * 24;
                if days != 0 {
                    terminal.output(&format!("{days:extend$}d{hours:02}:{minutes:02}  "));
                } else if hours != 0 {
                    let width = extend + 3;
                    terminal.output(&format!("{hours:width$}:{minutes:02}  "));
                } else {
                    let width = extend + 6;
                    terminal.output(&format!("{minutes:width$}  "));
                }
            } else {
                let width = extend + 8;
                terminal.output(&format!("{pad:width$}"));
            }
            match session.away() {
                AwayState::Here => terminal.output("Here\n"),
                AwayState::Away => terminal.output("Away\n"),
                AwayState::Busy => terminal.output("Busy\n"),
                AwayState::Gone => terminal.output("Gone\n"),
            }
            if length(&tmp) > 33 && who.len() == 1 {
                let rest = tmp.chars().skip(32).collect::<String>();
                terminal.output(&format!(">{rest}\n"));
            }
        }
        terminal.output(&msg);
        if !errors.is_empty() {
            terminal.output("\x07\x07");
            terminal.output(&errors);
        }
    }

    // Do /why command.
    #[instrument(level = "debug", skip_all)]
    #[framed]
    pub async fn do_why(&self, terminal: &mut Terminal, args: &str) {
        let mut who = OrderedSet::new();
        let (mut errors, mut msg) = (String::new(), String::new());
        let now = Timestamp::now();
        let mut extend = 0;

        if self.priv_level() < 50 {
            terminal.output("Why not?\n");
            return;
        }

        // Handle arguments.
        if self.get_who_set(terminal, args, &mut who, &mut errors, &mut msg) {
            return;
        }

        // Scan users for long idle times.
        for session in who.iter() {
            let days = (now - session.idle_since()) / 86400;
            if days == 0 {
                continue;
            }
            let mut i = days.to_string().len();
            if (now - session.login_time()) >= 31536000 {
                i += 1;
            }
            if i > extend {
                extend = i;
            }
        }

        // Output /why header.
        let pad = "";
        terminal.output(&format!(
            concat!(
                "\n Name                              On Since{pad:extend$}  Idle  Away  User      FD  Priv\n",
                " ----                              --------{pad:extend$}  ----  ----  ----      --  ----\n"
            ),
            pad = pad,
            extend = extend
        ));

        for session in who.iter() {
            let editor = session.editor();

            // Detached indicator.
            let detached = session.detached_indicator();
            terminal.output(detached);

            let tmp = session.name();
            terminal.output(tmp.column_display());
            let login_time = session.login_time();
            if (now - login_time) < 86400 {
                terminal.output(&login_time.date(11, 8));
            } else if (now - login_time) < 31536000 {
                terminal.output_char(SPACE);
                terminal.output(&login_time.date(4, 6));
                terminal.output_char(SPACE);
            } else {
                terminal.output(&login_time.date(4, 4));
                terminal.output(&login_time.date(20, 4));
            }
            let idle = (now - session.idle_since()) / 60;
            if idle != 0 {
                let mut hours = idle / 60;
                let minutes = idle - hours * 60;
                let days = hours / 24;
                hours -= days * 24;
                if days != 0 {
                    terminal.output(&format!("{days:extend$}d{hours:02}:{minutes:02}  "));
                } else if hours != 0 {
                    let width = extend + 3;
                    terminal.output(&format!("{hours:width$}:{minutes:02}  "));
                } else {
                    let width = extend + 6;
                    terminal.output(&format!("{minutes:width$}  "));
                }
            } else {
                let width = extend + 8;
                terminal.output(&format!("{pad:width$}"));
            }
            match session.away() {
                AwayState::Here => terminal.output("Here  "),
                AwayState::Away => terminal.output("Away  "),
                AwayState::Busy => terminal.output("Busy  "),
                AwayState::Gone => terminal.output("Gone  "),
            }
            let user_name = session.user_name();
            terminal.output(&format!("{user_name:<8}  "));
            if let Some(editor) = editor {
                let fd = editor.fd();
                terminal.output(&format!("{fd:2} "));
            } else {
                terminal.output("-- ");
            }
            let user_privilege = session.user().map(|user| user.priv_level());
            terminal.output(if Some(session.priv_level()) == user_privilege { " " } else { "*" });
            let privilege = session.priv_level();
            terminal.output(&format!("{privilege:4}\n"));
        }
        terminal.output(&msg);
        if !errors.is_empty() {
            terminal.output("\x07\x07");
            terminal.output(&errors);
        }
    }

    // Do /idle command.
    #[instrument(level = "debug", skip_all)]
    #[framed]
    pub async fn do_idle(&self, terminal: &mut Terminal, args: &str) {
        let mut who = OrderedSet::new();
        let (mut errors, mut msg) = (String::new(), String::new());
        let now = Timestamp::now();
        let mut col = false;

        // Handle arguments.
        if self.get_who_set(terminal, args, &mut who, &mut errors, &mut msg) {
            return;
        }

        // Output /idle header.
        if who.len() == 1 {
            terminal.output(concat!("\n", " Name                              Idle\n", " ----                              ----\n"));
        } else {
            terminal.output(concat!(
                "\n",
                " Name                              Idle ",
                " Name                              Idle\n",
                " ----                              ---- ",
                " ----                              ----\n"
            ));
        }

        // Output data about each user.
        for session in who.iter() {
            // Detached indicator.
            let detached = session.detached_indicator();
            terminal.output(detached);

            // The idle time follows the name without a space between.
            let tmp = session.name();
            terminal.output(tmp.column_display().as_str().trim_suffix(' '));
            let idle = (now - session.idle_since()) / 60;
            if idle != 0 {
                let mut hours = idle / 60;
                let minutes = idle - hours * 60;
                let days = hours / 24;
                hours -= days * 24;
                if days > 9 {
                    terminal.output(&format!("{days:2}d{hours:02}"));
                } else if days != 0 {
                    terminal.output(&format!("{days}d{hours:02}h"));
                } else if hours != 0 {
                    terminal.output(&format!("{hours:2}:{minutes:02}"));
                } else {
                    terminal.output(&format!("   {minutes:2}"));
                }
            } else {
                terminal.output("     ");
            }
            terminal.output_char(if col { NEWLINE } else { SPACE });
            col = !col;
        }
        if col {
            terminal.output_char(NEWLINE);
        }
        terminal.output(&msg);
        if !errors.is_empty() {
            terminal.output("\x07\x07");
            terminal.output(&errors);
        }
    }

    // Do /what command.
    #[instrument(level = "debug", skip_all)]
    #[framed]
    pub async fn do_what(&self, terminal: &mut Terminal, args: &str) {
        let mut slist = String::new();
        parse_sendlist(args, &mut slist); // Parse names the same way as /send.

        let sendlist = Sendlist::new(self, &slist, true, false, true);
        let now = Timestamp::now();
        let mut extend = 0;

        // Check if any discussions exist.
        if Self::discussions().is_empty() {
            terminal.output("No discussions currently exist.\n");
            return;
        }

        if !args.is_empty() && sendlist.discussions().is_empty() {
            terminal.output(&sendlist.errors());
            return;
        }

        // Handle arguments.
        if args.is_empty() {
            for disc in Self::discussions().iter() {
                sendlist.add_discussion(disc.clone());
            }
        }

        // Scan users for long idle times.
        for discussion in sendlist.discussions().iter() {
            let days = (now - discussion.idle_since()) / 86400;
            if days == 0 {
                continue;
            }
            let i = days.to_string().len();
            if i > extend {
                extend = i;
            }
        }

        // Output /what header.
        let pad = "";
        terminal.output(&format!("\n Name            Users{pad:extend$}  Idle  Title\n ----            -----{pad:extend$}  ----  -----\n"));

        for discussion in sendlist.discussions().iter() {
            terminal.output_char(SPACE);
            let (members, member) = {
                let members = discussion.members();
                (members.len(), members.contains(self))
            };
            let disc = &discussion.name();
            let plus = if length(disc) > 15 { '+' } else { ' ' };
            let star = if member { '*' } else { SPACE };
            terminal.output(&format!("{disc:<15.15}{plus}{members:3}{star} "));
            let idle = (now - discussion.idle_since()) / 60;
            if idle != 0 {
                let mut hours = idle / 60;
                let minutes = idle - hours * 60;
                let days = hours / 24;
                hours -= days * 24;
                if days != 0 {
                    terminal.output(&format!("{days:extend$}d{hours:02}:{minutes:02}  "));
                } else if hours != 0 {
                    let width = extend + 3;
                    terminal.output(&format!("{hours:width$}:{minutes:02}  "));
                } else {
                    let width = extend + 6;
                    terminal.output(&format!("{minutes:width$}  "));
                }
            } else {
                let width = extend + 8;
                terminal.output(&format!("{pad:width$}"));
            }
            if discussion.is_permitted(self) {
                let title = &discussion.title();
                if length(title) > 49 {
                    terminal.output(&format!("{title:<48.48}+\n"));
                } else {
                    terminal.output(&format!("{title}\n"));
                }
            } else {
                terminal.output("<Private>\n");
            }
        }
        if !sendlist.errors().is_empty() {
            terminal.output("\x07\x07");
            terminal.output(&sendlist.errors());
        }
    }

    // Do /date command.
    #[instrument(level = "debug", skip_all)]
    #[framed]
    pub async fn do_date(&self, terminal: &mut Terminal, _args: &str) {
        let t = Timestamp::now();

        let date = t.date(0, 0);
        terminal.output(&format!("{date}\n")); // Print current date and time.
    }

    // Do /signal command.
    #[instrument(level = "debug", skip_all)]
    #[framed]
    pub async fn do_signal(&self, terminal: &mut Terminal, args: &str) {
        let mut args = args;

        if match_(&mut args, "on", 2) {
            self.set_signal_public(true);
            self.set_signal_private(true);
            terminal.output("All signals are now on.\n");
        } else if match_(&mut args, "off", 2) {
            self.set_signal_public(false);
            self.set_signal_private(false);
            terminal.output("All signals are now off.\n");
        } else if match_(&mut args, "public", 2) {
            if match_(&mut args, "on", 2) {
                self.set_signal_public(true);
                terminal.output("Signals for public messages are now on.\n");
            } else if match_(&mut args, "off", 2) {
                self.set_signal_public(false);
                terminal.output("Signals for public messages are now off.\n");
            } else if !args.is_empty() {
                terminal.output("Usage: /signal public [on|off]\n");
            } else {
                let on = if self.signal_public() { "on" } else { "off" };
                terminal.output(&format!("Signals are {on} for public messages.\n"));
            }
        } else if match_(&mut args, "private", 2) {
            if match_(&mut args, "on", 2) {
                self.set_signal_private(true);
                terminal.output("Signals for private messages are now on.\n");
            } else if match_(&mut args, "off", 2) {
                self.set_signal_private(false);
                terminal.output("Signals for private messages are now off.\n");
            } else if !args.is_empty() {
                terminal.output("Usage: /signal private [on|off]\n");
            } else {
                let on = if self.signal_private() { "on" } else { "off" };
                terminal.output(&format!("Signals are {on} for private messages.\n"));
            }
        } else if !args.is_empty() {
            terminal.output("Usage: /signal [public|private] [on|off]\n");
        } else if self.signal_public() == self.signal_private() {
            let on = if self.signal_public() { "on" } else { "off" };
            terminal.output(&format!("Signals are {on} for both public and private messages.\n"));
        } else {
            let pub_on = if self.signal_public() { "on" } else { "off" };
            let priv_on = if self.signal_private() { "on" } else { "off" };
            terminal.output(&format!("Signals are {pub_on} for public messages and {priv_on} for private messages.\n"));
        }
    }

    // Do /send command.
    #[instrument(level = "debug", skip_all)]
    #[framed]
    pub async fn do_send(&self, terminal: &mut Terminal, args: &str) {
        let mut slist = String::new();

        if args.is_empty() {
            // Display current sendlist.
            if self.default_sendlist().is_some() {
                terminal.output("You are sending to ");
            } else {
                terminal.output("You have no default sendlist.\n");
                return;
            }
        } else if args.eq_ignore_ascii_case("off") {
            // Turn sendlist off.
            self.set_default_sendlist(None);
            terminal.output("Your default sendlist has been turned off.\n");
            return;
        } else {
            // Set new sendlist.
            parse_sendlist(args, &mut slist);
            let sendlist = Sendlist::new(self, &slist, false, true, true);
            if !sendlist.errors().is_empty() {
                terminal.output("\x07\x07");
                terminal.output(&sendlist.errors());
            }
            if (sendlist.sessions().is_empty() && sendlist.discussions().is_empty()) || !sendlist.errors().is_empty() {
                terminal.output("Your default sendlist is unchanged.\n");
                return;
            }
            self.set_default_sendlist(Some(sendlist));
            terminal.output("You are now sending to ");
        }
        let default_sendlist = self.default_sendlist();
        if let Some(default_sendlist) = default_sendlist {
            self.print_sendlist(terminal, &default_sendlist);
        }
        terminal.output(".\n");
    }

    // Print the sessions and discussions of a sendlist.
    pub fn print_sendlist(&self, terminal: &mut Terminal, sendlist: &Sendlist) {
        if !sendlist.sessions().is_empty() {
            self.print_sessions(terminal, sendlist.sessions().iter());
            if !sendlist.discussions().is_empty() {
                let s = if sendlist.discussions().len() == 1 { "" } else { "s" };
                terminal.output(&format!(" and discussion{s} "));
                self.print_discussions(terminal, sendlist.discussions().iter());
            }
        } else {
            self.print_discussions(terminal, sendlist.discussions().iter());
        }
    }

    // Do /blurb command (or blurb set on entry).
    #[instrument(level = "debug", skip_all)]
    #[framed]
    pub async fn do_blurb(&self, terminal: &mut Terminal, start: &str, entry: bool) {
        USER_MANAGER.update_all().await; // Update user accounts.  (The name is checked against the reserved names.)
        let start = start.trim_start_matches(isspace);
        if !start.is_empty() {
            let blurb = start.trim_end_matches(isspace);
            if blurb.eq_ignore_ascii_case("off") {
                if entry || self.has_blurb() {
                    self.reset_idle(terminal, REPORT_IDLE_DEFAULT);
                    self.remove_blurb();
                    if !entry {
                        terminal.output("Your blurb has been turned off.\n");
                    }
                } else if !entry {
                    terminal.output("Your blurb was already turned off.\n");
                }
            } else {
                let quoted = blurb.len() > 1 && blurb.starts_with('"') && blurb.ends_with('"');
                let bracketed = blurb.starts_with('[') && blurb.ends_with(']');
                self.reset_idle(terminal, REPORT_IDLE_DEFAULT);
                self.set_blurb(Some(Text::new(if quoted || bracketed { &blurb[1..blurb.len() - 1] } else { blurb })));
                if !entry && let Some(blurb) = self.blurb() {
                    terminal.output(&format!("Your blurb has been set to [{blurb}].\n"));
                }
            }
        } else if entry {
            self.reset_idle(terminal, REPORT_IDLE_DEFAULT);
            self.remove_blurb();
        } else if let Some(blurb) = self.blurb() {
            terminal.output(&format!("Your blurb is currently set to [{blurb}].\n"));
        } else {
            terminal.output("You do not currently have a blurb set.\n");
        }
    }

    // Do /here command.
    #[instrument(level = "debug", skip_all)]
    #[framed]
    pub async fn do_here(&self, terminal: &mut Terminal, args: &str) {
        self.reset_idle(terminal, REPORT_IDLE_DEFAULT);
        let args = args.trim_start_matches(SPACE);
        if !args.is_empty() {
            self.do_blurb(terminal, args, false).await;
        }
        terminal.output("You are now \"here\".\n");
        self.set_away(AwayState::Here);
        self.enqueue_others(HereNotify::new(self.name()));
    }

    // Do /away command.
    #[instrument(level = "debug", skip_all)]
    #[framed]
    pub async fn do_away(&self, terminal: &mut Terminal, args: &str) {
        self.reset_idle(terminal, REPORT_IDLE_DEFAULT);
        let args = args.trim_start_matches(SPACE);
        if !args.is_empty() {
            self.do_blurb(terminal, args, false).await;
        }
        terminal.output("You are now \"away\".\n");
        self.set_away(AwayState::Away);
        self.enqueue_others(AwayNotify::new(self.name()));
    }

    // Do /busy command.
    #[instrument(level = "debug", skip_all)]
    #[framed]
    pub async fn do_busy(&self, terminal: &mut Terminal, args: &str) {
        self.reset_idle(terminal, REPORT_IDLE_DEFAULT);
        let args = args.trim_start_matches(SPACE);
        if !args.is_empty() {
            self.do_blurb(terminal, args, false).await;
        }
        terminal.output("You are now \"busy\".\n");
        self.set_away(AwayState::Busy);
        self.enqueue_others(BusyNotify::new(self.name()));
    }

    // Do /gone command.
    #[instrument(level = "debug", skip_all)]
    #[framed]
    pub async fn do_gone(&self, terminal: &mut Terminal, args: &str) {
        self.reset_idle(terminal, REPORT_IDLE_DEFAULT);
        let args = args.trim_start_matches(SPACE);
        if !args.is_empty() {
            self.do_blurb(terminal, args, false).await;
        }
        terminal.output("You are now \"gone\".\n");
        self.set_away(AwayState::Gone);
        self.enqueue_others(GoneNotify::new(self.name()));
    }

    // Do /unidle idle time reset.
    #[instrument(level = "debug", skip_all)]
    #[framed]
    pub async fn do_unidle(&self, terminal: &mut Terminal, _args: &str) {
        if self.reset_idle(terminal, 1) == 0 {
            terminal.output("Your idle time has been reset.\n");
        }
    }

    // Do /create command.
    #[instrument(level = "debug", skip_all)]
    #[framed]
    pub async fn do_create(&self, terminal: &mut Terminal, args: &str) {
        let Some(user) = self.user() else { return };
        let mut args = args;
        let mut public = true;

        if match_(&mut args, "-public", 3) {
            public = true;
        } else if match_(&mut args, "-private", 3) {
            public = false;
        } else if match_(&mut args, "public", 6) {
            public = true;
        } else if match_(&mut args, "private", 7) {
            public = false;
        }
        let name = getword(&mut args, NULL);
        let Some(name) = name.filter(|_| !args.is_empty()) else {
            terminal.output("Usage: /create [public|private] <name> <title>\n");
            return;
        };
        if name.eq_ignore_ascii_case("me") {
            terminal.output("The keyword \"me\" is reserved.  (not created)\n");
            return;
        }
        if name.eq_ignore_ascii_case("default") {
            terminal.output("The keyword \"default\" is reserved.  (not created)\n");
            return;
        }
        USER_MANAGER.update_all().await; // Update user accounts.
        if let Some((reserved, u)) = USER_MANAGER.find_reserved(name) {
            let a = if user == u { "your" } else { "a" };
            terminal.output(&format!("\"{reserved}\" is {a} reserved name. (not created)\n"));
            return;
        }
        // If someone else gets the name first, check it again, to say who has it.
        let discussion = loop {
            match self.find_sendable(name, false, true, true, true) {
                (Some(session), _, _, _) => {
                    let found_name = session.name_only();
                    terminal.output(&format!("There is already someone named \"{found_name}\". (not created)\n"));
                    return;
                }
                (_, _, Some(discussion), _) => {
                    let found_name = &discussion.name();
                    terminal.output(&format!("There is already a discussion named \"{found_name}\". (not created)\n"));
                    return;
                }
                _ => {}
            }
            if let Some(discussion) = self.server().create_discussion(self, name, args, public).await {
                break discussion;
            }
        };
        self.enqueue_others(CreateNotify::new(discussion.clone()));
        let disc = &discussion.name();
        let title = &discussion.title();
        terminal.output(&format!("You have created discussion {disc}, \"{title}\".\n"));
    }

    // Do /destroy command.
    #[instrument(level = "debug", skip_all)]
    #[framed]
    pub async fn do_destroy(&self, terminal: &mut Terminal, args: &str) {
        let mut args = args;

        if args.is_empty() {
            terminal.output("Usage: /destroy <disc>[,<disc>...]\n");
            return;
        }

        // Process each discussion name, skipping empty names.
        let mut count = 0;
        while !args.is_empty() {
            let Some(name) = getword(&mut args, COMMA) else { continue };
            count += 1;

            match self.find_discussion(name, false) {
                (Some(discussion), _) => discussion.destroy(self, terminal).await,
                (_, matches) => match self.find_discussion(name, true) {
                    (Some(discussion), _) => discussion.destroy(self, terminal).await,
                    _ => self.discussion_matches(terminal, name, &matches),
                },
            }
        }

        if count == 0 {
            terminal.output("Usage: /destroy <disc>[,<disc>...]\n");
        }
    }

    // Do /join command.
    #[instrument(level = "debug", skip_all)]
    #[framed]
    pub async fn do_join(&self, terminal: &mut Terminal, args: &str) {
        let mut args = args;

        if args.is_empty() {
            terminal.output("Usage: /join <disc>[,<disc>...]\n");
            return;
        }

        // Process each discussion name, skipping empty names.
        let mut count = 0;
        while !args.is_empty() {
            let Some(name) = getword(&mut args, COMMA) else { continue };
            count += 1;

            match self.find_discussion(name, false) {
                (Some(discussion), _) => discussion.join(self, terminal).await,
                (_, matches) => self.discussion_matches(terminal, name, &matches),
            }
        }

        if count == 0 {
            terminal.output("Usage: /join <disc>[,<disc>...]\n");
        }
    }

    // Do /quit command.
    #[instrument(level = "debug", skip_all)]
    #[framed]
    pub async fn do_quit(&self, terminal: &mut Terminal, args: &str) {
        let mut args = args;

        if args.is_empty() {
            terminal.output("Usage: /quit <disc>[,<disc>...]\n");
            return;
        }

        // Process each discussion name, skipping empty names.
        let mut count = 0;
        while !args.is_empty() {
            let Some(name) = getword(&mut args, COMMA) else { continue };
            count += 1;

            match self.find_discussion(name, false) {
                (Some(discussion), _) => discussion.quit(self, terminal).await,
                (_, matches) => match self.find_discussion(name, true) {
                    (Some(discussion), _) => discussion.quit(self, terminal).await,
                    _ => self.discussion_matches(terminal, name, &matches),
                },
            }
        }

        if count == 0 {
            terminal.output("Usage: /quit <disc>[,<disc>...]\n");
        }
    }

    // Do /permit command.
    #[instrument(level = "debug", skip_all)]
    #[framed]
    pub async fn do_permit(&self, terminal: &mut Terminal, args: &str) {
        let mut args = args;

        let name = getword(&mut args, NULL).unwrap_or_default();
        if args.is_empty() {
            terminal.output("Usage: /permit <disc> <person>[,<person>...]\n");
            return;
        }

        match self.find_discussion(name, false) {
            (Some(discussion), _) => discussion.permit(self, terminal, args).await,
            (_, matches) => match self.find_discussion(name, true) {
                (Some(discussion), _) => discussion.permit(self, terminal, args).await,
                _ => self.discussion_matches(terminal, name, &matches),
            },
        }
    }

    // Do /depermit command.
    #[instrument(level = "debug", skip_all)]
    #[framed]
    pub async fn do_depermit(&self, terminal: &mut Terminal, args: &str) {
        let mut args = args;

        let name = getword(&mut args, NULL).unwrap_or_default();
        if args.is_empty() {
            terminal.output("Usage: /depermit <disc> <person>[,<person>...]\n");
            return;
        }

        match self.find_discussion(name, false) {
            (Some(discussion), _) => discussion.depermit(self, terminal, args).await,
            (_, matches) => match self.find_discussion(name, true) {
                (Some(discussion), _) => discussion.depermit(self, terminal, args).await,
                _ => self.discussion_matches(terminal, name, &matches),
            },
        }
    }

    // Do /appoint command.
    #[instrument(level = "debug", skip_all)]
    #[framed]
    pub async fn do_appoint(&self, terminal: &mut Terminal, args: &str) {
        let mut args = args;

        let name = getword(&mut args, NULL).unwrap_or_default();
        if args.is_empty() {
            terminal.output("Usage: /appoint <disc> <person>[,<person>...]\n");
            return;
        }

        match self.find_discussion(name, false) {
            (Some(discussion), _) => discussion.appoint(self, terminal, args).await,
            (_, matches) => match self.find_discussion(name, true) {
                (Some(discussion), _) => discussion.appoint(self, terminal, args).await,
                _ => self.discussion_matches(terminal, name, &matches),
            },
        }
    }

    // Do /unappoint command.
    #[instrument(level = "debug", skip_all)]
    #[framed]
    pub async fn do_unappoint(&self, terminal: &mut Terminal, args: &str) {
        let mut args = args;

        let name = getword(&mut args, NULL).unwrap_or_default();
        if args.is_empty() {
            terminal.output("Usage: /unappoint <disc> <person>[,<person>...]\n");
            return;
        }

        match self.find_discussion(name, false) {
            (Some(discussion), _) => discussion.unappoint(self, terminal, args).await,
            (_, matches) => match self.find_discussion(name, true) {
                (Some(discussion), _) => discussion.unappoint(self, terminal, args).await,
                _ => self.discussion_matches(terminal, name, &matches),
            },
        }
    }

    // Do /passwd command: ask for the current password, and for the new one twice.
    #[instrument(level = "debug", skip_all)]
    #[framed]
    pub async fn do_passwd(&self, terminal: &mut Terminal, args: &str) {
        let Some(editor) = self.editor() else { return };
        if !args.is_empty() {
            terminal.output("Usage: /passwd  (You will be asked for the passwords.)\n");
            return;
        }
        USER_MANAGER.update_all().await; // Update user accounts.

        // An account without a password can be used by anyone, so nobody can set one for all others.
        if self.user().and_then(|user| user.password()).is_none_or(|password| password.is_empty()) {
            terminal.output("Your account has no password.  Only an administrator can set one.\n");
            return;
        }
        terminal.output("(Press Ctrl-C or Enter at any prompt to leave your password unchanged.)\n");
        editor.prompt_for_password(terminal, "Current password: ");
        *self.0.passwd.lock() = Some(PasswdState::Current);
    }

    // Process a password typed for /passwd.
    #[instrument(level = "debug", skip_all)]
    #[framed]
    pub async fn handle_passwd_input(&self, terminal: &mut Terminal, state: PasswdState, line: &str) {
        terminal.output_char(NEWLINE); // Send newline.

        let next = if line.is_empty() { Err(String::from("Password not changed.")) } else { self.next_passwd_state(state, line).await };
        match next {
            Ok(Some(state)) => {
                terminal.set_prompt(if matches!(state, PasswdState::New { .. }) { "New password: " } else { "New password again: " });
                *self.0.passwd.lock() = Some(state);
                return;
            }
            Ok(None) => {
                let who = self.name_user();
                info!("Password changed by {who}.");
                terminal.output("Your password has been changed.\n");
            }
            Err(problem) => terminal.output(&format!("{problem}\n")),
        }
        terminal.set_echo(true); // Enable echoing.
        terminal.set_prompt(""); // A session has no prompt.
    }

    // Find out what /passwd is waiting for after a password has been typed.  Returns None if the password has been changed, or
    // what to tell the user if it won't be.
    #[framed]
    async fn next_passwd_state(&self, state: PasswdState, line: &str) -> Result<Option<PasswdState>, String> {
        let not_changed = |err: UserError| format!("{err}.  (password not changed)");
        let Some(user) = self.user() else { return Err(not_changed(UserError::AccountChanged)) };
        match state {
            PasswdState::Current => {
                let old = user.password().unwrap_or_default();
                if !USER_MANAGER.check_password(line, &old).await {
                    let who = self.name_user();
                    warn!("Wrong password for /passwd by {who}.");
                    return Err(String::from("Password incorrect.  (password not changed)"));
                }
                Ok(Some(PasswdState::New { old }))
            }
            PasswdState::New { old } => {
                let new = USER_MANAGER.hash_password(line).await.map_err(not_changed)?;
                Ok(Some(PasswdState::Again { old, new }))
            }
            PasswdState::Again { old, new } => {
                if !USER_MANAGER.check_password(line, &new).await {
                    return Err(String::from("The new passwords aren't the same.  (password not changed)"));
                }
                USER_MANAGER.change_password(user.username(), old, new).await.map_err(not_changed)?;
                Ok(None)
            }
        }
    }

    // Do /rename command.
    #[instrument(level = "debug", skip_all)]
    #[framed]
    pub async fn do_rename(&self, terminal: &mut Terminal, args: &str) {
        let Some(user) = self.user() else { return };
        let args = args.trim_matches(isspace);

        if args.is_empty() {
            terminal.output("Usage: /rename <name>\n");
            return;
        }
        if args.eq_ignore_ascii_case("me") {
            terminal.output("The keyword \"me\" is reserved.  (name unchanged)\n");
            return;
        }
        if args.eq_ignore_ascii_case("default") {
            terminal.output("The keyword \"default\" is reserved.  (name unchanged)\n");
            return;
        }
        if args.eq_ignore_ascii_case("A") {
            terminal.output("\"A\" is a reserved discussion name.  (name unchanged)\n");
            return;
        }
        USER_MANAGER.update_all().await; // Update user accounts.
        if let Some((reserved, u)) = USER_MANAGER.find_reserved(args)
            && user != u
        {
            terminal.output(&format!("\"{reserved}\" is a reserved name.  (name unchanged)\n"));
            return;
        }
        // If someone else gets the name first, check it again, to say who has it.
        let old_name = self.name_only();
        loop {
            match self.find_sendable(args, false, true, true, true) {
                (Some(session), _, _, _) => {
                    if session != *self {
                        let found_name = session.name_only();
                        terminal.output(&format!("The name \"{found_name}\" is already in use.  (name unchanged)\n"));
                        return;
                    }
                }
                (_, _, Some(discussion), _) => {
                    let found_name = &discussion.name();
                    terminal.output(&format!("There is already a discussion named \"{found_name}\". (name unchanged)\n"));
                    return;
                }
                _ => {}
            }
            if self.server().rename(self, args).await {
                break;
            }
        }
        self.enqueue_others(RenameNotify::new(&old_name, args));
        terminal.output(&format!("You have changed your name to \"{args}\".\n"));
    }

    // Do /also command.
    #[instrument(level = "debug", skip_all)]
    #[framed]
    pub async fn do_also(&self, terminal: &mut Terminal, args: &str) {
        if args.is_empty() {
            terminal.output("Usage: /also <sendlist>\n");
            return;
        }

        let last_message = self.last_message();
        let Some(last_message) = last_message else {
            terminal.output("You have no previous message to resend.\n");
            return;
        };

        let mut slist = String::new();
        parse_sendlist(args, &mut slist);
        let sendlist = Sendlist::new(self, &slist, false, true, true);

        self.send_message(terminal, &sendlist, last_message.text());
    }

    // Do /oops command.
    #[instrument(level = "debug", skip_all)]
    #[framed]
    pub async fn do_oops(&self, terminal: &mut Terminal, args: &str) {
        let mut args = args;

        if args.is_empty() {
            terminal.output("Usage: /oops <sendlist> OR /oops text [<message>]\n");
        } else if match_(&mut args, "text", 0) {
            trim(&mut args);
            if !args.is_empty() {
                self.set_oops_text(args);
                terminal.output(&format!("Your /oops text is now \"{args}\".\n"));
            } else {
                let oops_text = self.oops_text();
                terminal.output(&format!("Your /oops text is currently \"{oops_text}\".\n"));
            }
        } else {
            let last_message = self.last_message();
            let Some(last_message) = last_message else {
                terminal.output("You have no previous message to resend.\n");
                return;
            };

            let mut slist = String::new();
            parse_sendlist(args, &mut slist);

            let sendlist = Sendlist::new(self, &slist, false, true, true);
            let oops_text = self.oops_text();
            let mut recipients = OrderedSet::new();

            // Don't send the /oops text unless the message can be resent.
            if sendlist.expand(&mut recipients, Some(self)) == 0 {
                if !sendlist.errors().is_empty() {
                    terminal.output("\x07\x07");
                    terminal.output(&sendlist.errors());
                }
                terminal.output("(message not sent)\n");
                return;
            }

            self.send_message(terminal, last_message.to(), &oops_text);
            self.send_message(terminal, &sendlist, last_message.text());
            self.set_last_sendlist(Some(sendlist));
        }
    }

    // Do /help command.
    #[instrument(level = "debug", skip_all)]
    #[framed]
    pub async fn do_help(&self, terminal: &mut Terminal, args: &str) {
        let mut args = args;

        if match_(&mut args, "/who", 2) || match_(&mut args, "who", 3) || match_(&mut args, "/idle", 2) || match_(&mut args, "idle", 4) {
            terminal.output(
                r#"The /who and /idle commands are used to list users on Phoenix.  Both /who
and /idle take identical arguments, but the output differs.  /who will give
more information, while /idle will give a more compact presentation.

Both /who and /idle will accept either categorical keywords or strings to
match against names and discussions; all matches found are listed.  If any
discussions are matched, all users in the discussions are listed.  The known
categorical keywords for /who and /idle are:

   here   away   attached   active     idle     privileged   all
   busy   gone   detached   inactive   unidle   guests       everyone

The categorical keywords match users in the given state.  The "active"
state is special, and defined as follows:
   "here", attached, idle < 1 hour; or
   "here", detached, idle < 10 minutes; or
   "away", attached, idle < 10 minutes.
The keyword "all" is treated as "active,attached", while "everyone"
matches all users.  "unidle" matches users with idle < 10 minutes.  The
default if no arguments are given is to match "everyone" for now.  (When
more people are using the system, the default will change back to "active".)
Match strings and multiple categorical keywords can be piled together as
desired.  When only a single person is printed by /who, long blurbs are
printed in full.
"#,
            );
        } else if match_(&mut args, "/blurb", 3) || match_(&mut args, "blurb", 5) {
            terminal.output(
                r#"The /blurb command allows you to set a descriptive "blurb".  It is usually
printed along with your name in most messages and notifications.  There is
no set limit to blurb length, but out of courtesy, try to keep it short.
Under 30 characters is a good size.  Long blurbs are normally truncated in
/who and /idle listings, so your entire blurb may not be seen at all times.
When only one person is printed by /who, long blurbs are printed in full.

Syntax: /blurb [blurb]
        /blurb "blurb"
        /blurb blurb

"/blurb off" turns off your blurb.  "/blurb" alone reports your blurb.

In many cases, it is preferable to use one of the away-state commands (/here,
/away, /busy, /gone) instead of /blurb.  All of the away-state commands will
take blurb arguments exactly like /blurb, but will set a meaningful status
at the same time, so their use is encouraged.  Also, every away-state command
may be abbreviated to a single letter, while /bl is the minimum abbreviation
for the /blurb command, since /busy abbreviates to /b.

See also: /here, /away, /busy, /gone.
"#,
            );
        } else if match_(&mut args, "/here", 2) || match_(&mut args, "here", 4) {
            terminal.output(
                r#"The /here command accepts /blurb arguments to set the blurb, and then sets
your away status to "here".  Even if you are already "here", others will
still be notified that you are now "here".

Being "here" implies that you are willing to engage in new conversations,
and that you are reasonably likely to respond to messages quickly.

If you wish to actively talk to certain people but not anyone else in general,
then you should use /busy instead.

Since people sometimes forget to set a new away status when they leave, the
default /who target of "active" will only list "here" people if they are
under one hour idle if attached, or if they are under ten minutes idle if
detached.  (On the assumption they intend to return almost immediately.)
Overly-idle "here" people aren't normally listed, so their away state is
not changed due to idle time.

The /here command may be abbreviated to /h.

See also: /blurb, /away, /busy, /gone.
"#,
            );
        } else if match_(&mut args, "/away", 2) || match_(&mut args, "away", 4) {
            terminal.output(
                r#"The /away command accepts /blurb arguments to set the blurb, and then sets
your away status to "away".  Even if you are already "away", others will
still be notified you are now "away".

Being "away" implies you are either gone for a brief period (maybe around
5-10 minutes), or you are around but likely to be inattentive.  It implies
you are not unwilling to engage in new conversations, but may well be slow
to respond.  "away" is a good state to use if you're reading Usenet news
in another window, watching TV across the room from the keyboard, or taking
a shower.  Your blurb should reflect your present activity, ideally.

If you wish to actively talk to certain people but not anyone else in general,
then you should use /busy instead.

Since people sometimes forget to set a new away status when they leave, the
default /who target of "active" will only list "away" people if they are
attached and under ten minutes idle.  Overly-idle "away" people aren't
normally listed, so their away state is not changed due to idle time.

The /away command may be abbreviated to /a.

See also: /blurb, /here, /busy, /gone.
"#,
            );
        } else if match_(&mut args, "/busy", 2) || match_(&mut args, "busy", 4) {
            terminal.output(
                r#"The /busy command accepts /blurb arguments to set the blurb, and then sets
your away status to "busy".  Even if you are already "busy", others will
still be notified you are now "busy".

Being "busy" implies you are either engaged in conversation with others
on the system, or around but busy doing something else.  In either case,
"busy" implies you would not appreciate interruptions that aren't very
inportant, especially if they would require a reply.  Those whose messages
are welcome would already know so.  Don't bother a person who is "busy"
without having a reason to do so.  "busy" is a good state if you're in a
deep conversation with someone, or if you're washing dishes, for example.
Your blurb should reflect what you're busy with, ideally.

The default /who target of "active" will never list "busy" people on the
assumption that they do not wish to be unduly disturbed.  Idle time will not
cause the away state to change, but if you become unidle while "busy" and
at least ten minutes idle, you will get a warning message that you are still
listed as "busy", in case it no longer applies and you forgot about it.

The /busy command may be abbreviated to /b.

See also: /blurb, /here, /away, /gone.
"#,
            );
        } else if match_(&mut args, "/gone", 2) || match_(&mut args, "gone", 4) {
            terminal.output(
                r#"The /gone command accepts /blurb arguments to set the blurb, and then sets
your away status to "gone".  Even if you are already "gone", others will
still be notified you are now "gone".

Being "gone" implies you are gone and should not be expected to respond to
messages at all until you return, regardless of whether you are attached or
detached.  "gone" implies you are not having any conversations at all, and
all messages received will be seen later, much like an answering machine.
"gone" is a good state to use if you're asleep, off to work or class, etc.
Your blurb should reflect where you went, ideally.  (e.g. "/gone [-> work]")

If you wish to actively talk to certain people but not anyone else in general,
then you should use /busy instead.

The default /who target of "active" will never list "gone" people on the
assumption that they are truly gone.  Idle time will not cause the away state
to change, but if you send a message while "gone", you will be warned,
for every message you send while "gone".

The /gone command may be abbreviated to /g.

See also: /blurb, /here, /away, /busy.
"#,
            );
        } else if match_(&mut args, "/help", 2) || match_(&mut args, "help", 4) {
            terminal.output(
                r#"The /help command is used to request helpful information about commands or
concepts.  For example, for help on the /gone command, you can type either
"/help gone" or "/help /gone".  If the slash form for command help is
used, the command name may be abbreviated in the same way as the actual
command.  Since the minimum abbreviation for /gone is /g, "/help /g" is
sufficient, although "/help g" is not.
"#,
            );
        } else if match_(&mut args, "/send", 2) || match_(&mut args, "send", 4) {
            terminal.output(
                r#"The /send command is used to redirect your "default sendlist".  Simply type
"/send <sendlist>" and <sendlist> becomes the new destination for any
message which does not contain an explicit sendlist, including recognized
smileys.  (See "/help smileys".)  "/send off" will turn off your default
sendlist completely.  "/send" alone will display your current default
sendlist without changing it.  /send may be abbreviated to /s.
"#,
            );
        } else if match_(&mut args, "/bye", 4) || match_(&mut args, "bye", 3) {
            terminal.output(
                r#"The /bye command is used to leave Phoenix completely.  If you sign off, you
will be disconnected from the system and unable to receive messages at all.
You may wish to consider using the /detach command instead.
"#,
            );
        } else if match_(&mut args, "/what", 3) || match_(&mut args, "what", 4) {
            terminal.output(
                r#"The /what command is used to list currently existing discussions.
"#,
            );
        } else if match_(&mut args, "/join", 2) || match_(&mut args, "join", 4) {
            terminal.output(
                r#"The /join command is used to join one or more discussions.
"#,
            );
        } else if match_(&mut args, "/quit", 2) || match_(&mut args, "quit", 4) {
            terminal.output(
                r#"The /quit command is used to quit one or more discussions.
"#,
            );
        } else if match_(&mut args, "/create", 3) || match_(&mut args, "create", 6) {
            terminal.output(
                r#"The /create command is used to create a new discussion.
"#,
            );
        } else if match_(&mut args, "/destroy", 4) || match_(&mut args, "destroy", 7) {
            terminal.output(
                r#"The /destroy command is used to destroy one or more discussions.
"#,
            );
        } else if match_(&mut args, "/permit", 4) || match_(&mut args, "permit", 6) {
            terminal.output(
                r#"The /permit command is used to permit one or more members to a discussion.
"#,
            );
        } else if match_(&mut args, "/depermit", 4) || match_(&mut args, "depermit", 8) {
            terminal.output(
                r#"The /depermit command is used to depermit one or more members from a
discussion.
"#,
            );
        } else if match_(&mut args, "/appoint", 4) || match_(&mut args, "appoint", 7) {
            terminal.output(
                r#"The /appoint command is used to appoint one or more moderators to a
discussion.
"#,
            );
        } else if match_(&mut args, "/unappoint", 10) || match_(&mut args, "unappoint", 9) {
            terminal.output(
                r#"The /unappoint command is used to unappoint one or more moderators from a
discussion.
"#,
            );
        } else if match_(&mut args, "/passwd", 5) || match_(&mut args, "passwd", 4) {
            terminal.output(
                r#"The /passwd command is used to change the password of your account.  You are
asked for your current password, and for the new one twice.  Press Ctrl-C,
Escape or just Enter at any of these prompts to leave your password unchanged.
"#,
            );
        } else if match_(&mut args, "/rename", 7) || match_(&mut args, "rename", 6) {
            terminal.output(
                r#"The /rename command is used to change your name in the system.  There are
currently some bugs with this, so use of /rename is presently discouraged
until those bugs are fixed.
"#,
            );
        } else if match_(&mut args, "/clear", 3) || match_(&mut args, "clear", 5) {
            terminal.output(
                r#"The /clear command simply clears the terminal screen.

Alternatively, type Escape then Control-L to clear the screen.
"#,
            );
        } else if match_(&mut args, "/unidle", 7) || match_(&mut args, "unidle", 6) {
            terminal.output(
                r#"The /unidle command simply resets your idle time as if you sent a message.

Alternatively, send a line consisting of a single space only.  There is a
slight difference in that <space><return> is silent if idle under one minute,
while /unidle will report that the idle time was reset.  For both, if the
idle time was at least one minute, it is reported before being reset.

In general, when you become unidle, you will receive a report of the previous
idle time if it exceeded the normal threshold of ten minutes.
"#,
            );
        } else if match_(&mut args, "/detach", 4) || match_(&mut args, "detach", 6) {
            terminal.output(
                r#"The /detach command is used to disconnect from Phoenix without signing off.
You can still receive messages while detached, to be reviewed later.  When
the /detach command is used, others are notified that you intentionally
detached.  If any other event causes you to become detached (e.g. network
failure), then others are notified that you accidentally detached.

To reattach to a detached session, simply sign back on with the same account
and name, and you will be automatically attached.  Currently, all pending
output will be output very quickly; local scrollback is highly recommended.
If you miss some of the detached output, do NOT press return, but disconnect
instead locally.  When you reattach, the same output will be reviewed again.
Output is only discarded when it has crossed the network (acknowledgements
are used) and the user has entered an input line.
"#,
            );
        } else if match_(&mut args, "/howmany", 3) || match_(&mut args, "howmany", 7) || match_(&mut args, "how", 3) {
            terminal.output(
                r#"The /howmany command shows how many users are "here", "away", "busy"
and "gone", how many users are attached and detached, total number of
users signed on, and how many discussions are active.
"#,
            );
        } else if match_(&mut args, "/why", 4) || match_(&mut args, "why", 3) {
            terminal.output(
                r#"The /why command is pretty self-explanatory. (try it!)
"#,
            );
        } else if match_(&mut args, "/date", 3) || match_(&mut args, "date", 4) {
            terminal.output(
                r#"The /date command prints the current date and time like the date(1) command.
"#,
            );
        } else if match_(&mut args, "/signal", 3) || match_(&mut args, "signal", 6) {
            terminal.output(
                r#"The /signal command is used to control whether or not to ring the terminal
bell when incoming messages arrive.  There are separate controls for public
and private messages.  The default is on for both.

Syntax: /signal [public|private] [on|off]
"#,
            );
        } else if match_(&mut args, "smileys", 6) {
            terminal.output(
                r#"The following are recognized smileys:

   :-)   :-(   :-P   ;-)   :_)   :_(   :)   :(   :P   ;)

When a message begins with one of these recognized smileys, either alone or
followed immediately by whitespace, the smiley as assumed to be part of the
message and sent to the default sendlist, instead of attempting to interpret
the smiley as an explicit sendlist.  This does not attempt to special-case
every type of smiley, but it does attempt to catch the common ones likely
to be typed reflexively.  Only smileys containing a semicolon or colon are
an issue here, since a smiley like "8-)" will already go to the default.

In general, any message can be forced to be interpreted as either explicit
or default sendlist sending by proper use of a space.  If a space leads the
input line, it guarantees sending to the default sendlist.  If a space is
immediately following a semicolon or colon in what would otherwise be one
of the recognized smileys, it guarantees the explicit sendlist interpretation.
In all cases, a single leading space in the message text will be removed
if it is present, to allow such control over sending without changing the
body of the message.

Since this technique makes a single space alone on a line effectively the
same as a blank line, this special case was used instead to reset idle time
without actually sending any message.  (See "/help unidle".)
"#,
            );
        } else if match_(&mut args, "/set", 0) || match_(&mut args, "set", 0) {
            if match_(&mut args, "uptime", 0) {
                terminal.output(
                    r#"Server uptime is a readonly system variable and cannot be set.
"#,
                );
            } else if match_(&mut args, "idle", 0) {
                terminal.output(
                    r#"The "/set idle" command is used to set an arbitrary idle time.  Arguments
are a time specification in the format used by /who. (<d>d<hh>:<mm>)  You
may not make yourself idle longer than you've been signed on.  Use of this
command is actually discouraged.  In fact, it exists solely to discourage
people from using idle time as a reason not to be active on the system.
Idle time has no inherent value, and to hoard it is silly.  Yet this has
been done, if only because of the time needed to build up a high idle time.
This command is intended to take all the fun out of this game by eliminating
the challenge of accumulating a high idle time, to discourage such misuse.
"#,
                );
            } else if match_(&mut args, "time_format", 0) {
                terminal.output(
                    r#"The "/set time_format" command will set the current format used to display
times in a verbose context.

Valid options are: terse, verbose, both, default.
"#,
                );
            } else if !args.is_empty() {
                terminal.output(&format!("No help available for \"/set {args}\".\n"));
            } else {
                terminal.output(
                    r#"The /set command is used to set both system variables and user variables.
System variables are specified with predefined keywords, and user variables
must be prefixed with a dollar sign.  (e.g. "idle" is a system variable
with a predefined purpose, and "$idle" is a user variable with no such
predefined purpose.)

Known system variables:

   uptime   idle     time_format
   width    height   echo
"#,
                );
            }
        } else if match_(&mut args, "/display", 2) || match_(&mut args, "display", 0) {
            if match_(&mut args, "uptime", 0) {
                terminal.output(
                    r#"The "/display uptime" command will display how long the server has been
running, and may also display how long the machine has been running.
"#,
                );
            } else if match_(&mut args, "idle", 0) {
                terminal.output(
                    r#"The "/display idle" command will display your idle time.
"#,
                );
            } else if match_(&mut args, "time_format", 0) {
                terminal.output(
                    r#"The "/display time_format" command will display the current format used to
display times in a verbose context.

Valid options are: terse, verbose, both, default.
"#,
                );
            } else if !args.is_empty() {
                terminal.output(&format!("No help available for \"/display {args}\".\n"));
            } else {
                terminal.output(
                    r#"The /display command is used to display both system variables and user
variables.  System variables are specified with predefined keywords, and
user variables must be prefixed with a dollar sign.  (e.g. "idle" is a
system variable with a predefined purpose, and "$idle" is a user variable
with no such predefined purpose.)

Known system variables:

   uptime   idle     time_format
   width    height   echo     version
"#,
                );
            }
        } else if match_(&mut args, "/also", 3) || match_(&mut args, "also", 0) {
            terminal.output(
                r#"The /also command is used to send a copy of the last message to another
sendlist.
"#,
            );
        } else if match_(&mut args, "/oops", 3) || match_(&mut args, "oops", 0) {
            terminal.output(
                r#"The /oops command is used to send an "oops" message to the (unintended)
recipient of the last message, and to resend the last message to another
sendlist.  The "/oops text <message>" form can be used to change the
text of the "oops" message.
"#,
            );
        } else if !args.is_empty() {
            terminal.output(&format!("No help available for \"{args}\".\n"));
        } else {
            terminal.output(
                r#"Known commands:

   /who     /blurb    /create    /permit     /clear     /howmany
   /what    /here     /destroy   /depermit   /unidle    /detach
   /why     /away     /join      /appoint    /date      /bye
   /idle    /busy     /quit      /unappoint  /set       /passwd
   /help    /gone     /send      /rename     /signal

Type "/help <command>" for more information about a particular command.
"#,
            );
        }
    }

    // Do <space><return> idle reset.
    #[instrument(level = "debug", skip_all)]
    #[framed]
    pub async fn do_reset(&self, terminal: &mut Terminal) {
        self.reset_idle(terminal, 1);
    }

    // Do message send.
    #[instrument(level = "debug", skip_all)]
    #[framed]
    pub async fn do_message(&self, terminal: &mut Terminal, line: &str) {
        let mut sendlist = None;
        let mut send = String::new();
        let mut is_explicit = false; // Assume implicit sendlist.

        let mut last_explicit = self.last_explicit();
        let line = message_start(line, &mut send, &mut last_explicit, &mut is_explicit);
        self.set_last_explicit(last_explicit);

        // Remove trailing whitespace.  (Only a single leading space is removed, by message_start().)
        let line = line.trim_end_matches(isspace);

        // Use last sendlist if none specified.
        if send.is_empty() {
            sendlist = self.last_sendlist();
            if sendlist.is_none() {
                terminal.output("\x07\x07You have no previous sendlist. (message not sent)\n");
                return;
            }
        }

        // Use default sendlist if indicated.
        if send.eq_ignore_ascii_case("default") {
            sendlist = self.default_sendlist();
            if sendlist.is_none() {
                terminal.output("\x07\x07You have no default sendlist. (message not sent)\n");
                return;
            }
        }

        let sendlist = sendlist.unwrap_or_else(|| Sendlist::new(self, &send, false, true, true));

        // Save last sendlist if explicit.
        if is_explicit {
            self.set_last_sendlist(Some(sendlist.clone()));
        }

        self.send_message(terminal, &sendlist, line);
    }

    // Send message to sendlist.
    pub fn send_message(&self, terminal: &mut Terminal, sendlist: &Sendlist, msg: &str) {
        let mut recipients = OrderedSet::new();
        let now = Timestamp::now();
        let mut departed = String::new();

        // Remove users who have signed off, and discussions that have been destroyed or that you are no longer a member
        // of, since the sendlist was created, also updating the default and last sendlists, so the same departures
        // aren't reported again.  (If no recipients remain, turn off the default or last sendlist instead.)
        let remaining = sendlist.without_departed(self, &mut departed);
        if let Some(remaining) = &remaining {
            let empty = remaining.sessions().is_empty() && remaining.discussions().is_empty();
            let updated = (!empty).then(|| remaining.clone());
            if self.default_sendlist().is_some_and(|default_sendlist| default_sendlist.same(sendlist)) {
                self.set_default_sendlist(updated.clone());
            }
            if self.last_sendlist().is_some_and(|last_sendlist| last_sendlist.same(sendlist)) {
                self.set_last_sendlist(updated);
            }
        }
        let sendlist = remaining.as_ref().unwrap_or(sendlist);
        let count = sendlist.expand(&mut recipients, Some(self));

        if count == 0 {
            if !sendlist.errors().is_empty() || !departed.is_empty() {
                terminal.output("\x07\x07");
                terminal.output(&sendlist.errors());
                terminal.output(&departed);
            }
            terminal.output("(message not sent)\n");
            return;
        }

        if self.away() == AwayState::Gone {
            terminal.output("[Warning: you are listed as \"gone\".]\n");
        } else if self.away() == AwayState::Busy && (now - self.idle_since()) >= 600 {
            terminal.output_char(BELL);
            terminal.output("[Warning: you are still listed as \"busy\".]\n");
        }

        self.reset_idle(terminal, REPORT_IDLE_DEFAULT);

        terminal.output("(message sent to ");
        let mut first = true;
        for session in sendlist.sessions().iter() {
            if first {
                first = false;
            } else {
                terminal.output(", ");
            }
            let mut flag = false;
            terminal.output(&session.name());
            if session.editor().is_none() {
                terminal.output(if flag { ", " } else { " (" });
                flag = true;
                terminal.output("detached");
            }
            if session.away() != AwayState::Here {
                terminal.output(if flag { ", " } else { " (" });
                flag = true;
                match session.away() {
                    AwayState::Here => {}
                    AwayState::Away => terminal.output("\"away\""),
                    AwayState::Busy => terminal.output("\"busy\""),
                    AwayState::Gone => terminal.output("\"gone\""),
                }
            }
            let idle = (now - session.idle_since()) / 60;
            if idle != 0 {
                terminal.output(if flag { ", " } else { " (" });
                flag = true;
                terminal.output("idle: ");
                let mut hours = idle / 60;
                let minutes = idle - hours * 60;
                let days = hours / 24;
                hours -= days * 24;
                if days != 0 {
                    terminal.output(&format!("{days}d{hours:02}:{minutes:02}"));
                } else if hours != 0 {
                    terminal.output(&format!("{hours}:{minutes:02}"));
                } else {
                    let s = if minutes == 1 { "" } else { "s" };
                    terminal.output(&format!("{minutes} minute{s}"));
                }
            }
            if flag {
                terminal.output(")");
            }
        }

        if !sendlist.discussions().is_empty() {
            if !first {
                terminal.output("; ");
            }
            let s = if sendlist.discussions().len() == 1 { "" } else { "s" };
            terminal.output(&format!("discussion{s} "));
            self.print_discussions(terminal, sendlist.discussions().iter());

            for discussion in sendlist.discussions().iter() {
                discussion.set_idle_since(now);
            }
        }

        if count > 1 {
            terminal.output(&format!(".) [{count} people]\n"));
        } else if count == 1 && !sendlist.discussions().is_empty() {
            terminal.output(".) [1 person]\n");
        } else {
            terminal.output(".)\n");
        }

        if !sendlist.errors().is_empty() || !departed.is_empty() {
            terminal.output("\x07\x07");
            terminal.output(&sendlist.errors());
            terminal.output(&departed);
        }

        let last_message = Message::new(MessageType::Private, self.name(), Arc::new(sendlist.clone()), msg);
        self.set_last_message(Some(last_message.clone()));
        let out: Arc<Output> = last_message.into();

        // Send the message to the sessions first, and then to the members of each discussion.  (Each session displays a
        // message once, however many ways it arrives.)
        for session in sendlist.sessions().iter() {
            session.enqueue(out.clone());
        }
        for discussion in sendlist.discussions().iter() {
            discussion.deliver(out.clone(), Some(self.clone()));
        }
    }
}

// Find part of a name.  Returns where it starts, if it was found.  (The case of both must have been folded.)
pub fn match_name(name: &str, part: &str) -> Option<usize> {
    if part.is_empty() {
        return None;
    }
    if !part.contains(UNQUOTED_UNDERSCORE) {
        return name.find(part);
    }
    name.char_indices().map(|(start, _)| start).find(|&start| {
        let mut name = name[start..].chars();
        part.chars().all(|p| {
            // Let an unquoted underscore match a space or an underscore.
            name.next().is_some_and(|n| n == p || (p == UNQUOTED_UNDERSCORE && (n == SPACE || n == UNDERSCORE)))
        })
    })
}

// Find the start of message text following possible explicit sendlist.
pub fn message_start<'a>(line: &'a str, sendlist: &mut String, last_explicit_sendlist: &mut Text, is_explicit: &mut bool) -> &'a str {
    *is_explicit = false; // Assume implicit sendlist.

    // Attempt to detect smileys that shouldn't be sendlists...
    if !line.starts_with(|c| isalpha(c) || isspace(c)) {
        // Only compare initial non-whitespace characters.
        let smiley = &line[..line.find(isspace).unwrap_or(line.len())];

        // Just special-case a few smileys... (The smiley must match exactly.)
        if [":-)", ":-(", ":-P", ";-)", ":_)", ":_(", ":)", ":(", ":P", ";)"].contains(&smiley) {
            *sendlist = String::from("default");
            return line;
        }
    }

    // Doesn't appear to be a smiley, check for explicit sendlist.
    let mut p = line.char_indices();
    while let Some((pos, c)) = p.next() {
        match c {
            SPACE | TAB => {
                *sendlist = String::from("default");
                return line.trim_prefix(SPACE);
            }
            COLON | SEMICOLON => {
                *is_explicit = true;
                *last_explicit_sendlist = Text::new(&line[..pos]);
                return p.as_str().trim_prefix(SPACE);
            }
            BACKSLASH => {
                if let Some((_, c)) = p.next() {
                    sendlist.push(c);
                } else {
                    *sendlist = String::from("default");
                    return line;
                }
            }
            QUOTE => {
                while let Some((_, c)) = p.next() {
                    if c == QUOTE {
                        break;
                    } else if c == BACKSLASH {
                        if let Some((_, c)) = p.next() {
                            sendlist.push(c);
                        }
                    } else {
                        sendlist.push(c);
                    }
                }
            }
            UNDERSCORE => sendlist.push(UNQUOTED_UNDERSCORE),
            COMMA => sendlist.push(SEPARATOR),
            _ => sendlist.push(c),
        }
    }
    *sendlist = String::from("default");
    line.trim_prefix(SPACE)
}

const fn assert_send_sync_static<T: Send + Sync + 'static>() {}
const _: () = {
    assert_send_sync_static::<Sendable>();
    assert_send_sync_static::<AwayState>();
    assert_send_sync_static::<Nuke>();
    assert_send_sync_static::<PasswdState>();
    assert_send_sync_static::<SessionMsg>();
    assert_send_sync_static::<SessionObj>();
    assert_send_sync_static::<Session>();
    assert_send_sync_static::<SessionInner>();
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_match_name() {
        let match_name = |name, part| match_name(&fold_case(name), &fold_case(part));
        assert_eq!(match_name("Alice", "alice"), Some(0));
        assert_eq!(match_name("Alice", "LIC"), Some(1));
        assert_eq!(match_name("Alice", "bob"), None);
        assert_eq!(match_name("Alice", ""), None);
        assert_eq!(match_name("Some One", "some\u{80}one"), Some(0));
        assert_eq!(match_name("Some_One", "e\u{80}o"), Some(3));
        assert_eq!(match_name("SomeOne", "some\u{80}one"), None);

        // Case is folded by the Unicode rules.
        assert_eq!(match_name("\u{c9}cole", "\u{e9}co"), Some(0));
        assert_eq!(match_name("\u{e9}cole", "\u{c9}COLE"), Some(0));
        assert_eq!(match_name("\u{c9}cole", "COLE"), Some(2)); // (The accented letter takes two bytes.)
        assert_eq!(match_name("Stra\u{df}e", "strass"), Some(0));
        assert_eq!(match_name("STRASSE", "stra\u{df}"), Some(0));
        assert_eq!(match_name("\u{c9}cole", "ecole"), None);
    }

    fn start(line: &str) -> (String, String, String, bool) {
        let (mut sendlist, mut last_explicit, mut is_explicit) = (String::new(), Text::from("unchanged"), false);
        let text = message_start(line, &mut sendlist, &mut last_explicit, &mut is_explicit);
        (text.to_string(), sendlist, last_explicit.to_string(), is_explicit)
    }

    #[test]
    fn test_find_unquoted_comma() {
        assert_eq!(Session::find_unquoted_comma("a,b"), Some(1));
        assert_eq!(Session::find_unquoted_comma("abc"), None);
        assert_eq!(Session::find_unquoted_comma("\"a,b\",c"), Some(5));
        assert_eq!(Session::find_unquoted_comma("a\\,b,c"), Some(4));
        assert_eq!(Session::find_unquoted_comma("\"a\\\",b\",c"), Some(7));
        assert_eq!(Session::find_unquoted_comma("\"unterminated, x"), None);
        assert_eq!(Session::find_unquoted_comma("\"a\\"), None);
        assert_eq!(Session::find_unquoted_comma("a\\"), None);
        assert_eq!(Session::find_unquoted_comma(","), Some(0));
        assert_eq!(Session::find_unquoted_comma(""), None);
    }

    #[test]
    fn test_parse_seconds() {
        assert_eq!(Session::parse_seconds(""), Some(30));
        assert_eq!(Session::parse_seconds("5"), Some(5));
        assert_eq!(Session::parse_seconds("00000050 "), Some(50));
        assert_eq!(Session::parse_seconds("99999999"), Some(99_999_999));
        assert_eq!(Session::parse_seconds("999999999"), None);
        assert_eq!(Session::parse_seconds("0"), None);
        assert_eq!(Session::parse_seconds("-5"), None);
        assert_eq!(Session::parse_seconds("+5"), None);
        assert_eq!(Session::parse_seconds("5x"), None);
        assert_eq!(Session::parse_seconds("5 5"), None);
        assert_eq!(Session::parse_seconds("cancle"), None);
    }

    #[test]
    fn test_message_start() {
        assert_eq!(start("hello there"), ("hello there".into(), "default".into(), "unchanged".into(), false));
        assert_eq!(start(" hello"), ("hello".into(), "default".into(), "unchanged".into(), false));
        assert_eq!(start("bob: hi"), ("hi".into(), "bob".into(), "bob".into(), true));
        assert_eq!(start("bob;hi"), ("hi".into(), "bob".into(), "bob".into(), true));
        assert_eq!(start("a,b_c:  x"), (" x".into(), "a\u{81}b\u{80}c".into(), "a,b_c".into(), true));
        assert_eq!(start("\"some one\":hi"), ("hi".into(), "some one".into(), "\"some one\"".into(), true));
        assert_eq!(start("a\\:b:c"), ("c".into(), "a:b".into(), "a\\:b".into(), true));
        assert_eq!(start(":msg"), ("msg".into(), "".into(), "".into(), true));
        assert_eq!(start(":-) hi"), (":-) hi".into(), "default".into(), "unchanged".into(), false));
        assert_eq!(start(":) hi"), (":) hi".into(), "default".into(), "unchanged".into(), false));
        assert_eq!(start(": hi"), ("hi".into(), "".into(), "".into(), true));
        assert_eq!(start(": -)"), ("-)".into(), "".into(), "".into(), true));
        assert_eq!(start(";-"), ("-".into(), "".into(), "".into(), true));
        assert_eq!(start(":-)x"), ("-)x".into(), "".into(), "".into(), true));
        assert_eq!(start("8-) hi"), ("8-) hi".into(), "default".into(), "unchanged".into(), false));
        assert_eq!(start("\"unterminated"), ("\"unterminated".into(), "default".into(), "unchanged".into(), false));
    }
}
