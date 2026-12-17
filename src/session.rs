// -*- Rust -*-
//
// Sessions: users who are signed on, whether attached to a connection or detached.
//
// Copyright 1992-2026 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

use crate::atomic::{
    AtomicAwayState, AtomicEditorOption, AtomicHashMap, AtomicMessageOption, AtomicName, AtomicSendlistOption, AtomicText, AtomicTimestamp, AtomicUserOption,
};
use crate::constants::*;
use crate::directory::{Directory, Named};
use crate::discussion::Discussion;
use crate::editor::{Editor, EditorMsg};
use crate::format_text;
use crate::login::{Login, LoginMsg};
use crate::name::Name;
use crate::output::*;
use crate::sendlist::{OrderedSet, Sendlist};
use crate::server::Server;
use crate::terminal::Terminal;
use crate::text::{Text, fold_case};
use crate::timestamp::Timestamp;
use crate::user::{USER_MANAGER, User};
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
    Enqueue(Arc<Output>),       // output for the session history
    InputLine(Terminal, usize), // an input line, in its terminal (and how many more entries of the history are finished with)
    SignOn(Terminal, Editor),   // a login has created this session for its connection, and is finished with it
    Attach(Terminal, Editor),   // a login attaches its connection to this session, and is finished with it
    HandedOver(Editor),         // the editor has sent the last input line before the session is transferred
    Detached(Editor, bool),     // the editor's connection has closed, or is closing (and whether that was intended)
    Nuke(Nuke),                 // !nuke command
    UserRemoved,                // the session's user has been removed from the password file
    Closed,                     // the session has closed
}

// Request to nuke a session.
#[derive(Debug)]
pub struct Nuke {
    pub by: Name,      // who is doing this
    pub by_user: Text, // and their user name, for the log
    pub drain: bool,   // drain the connection first?
}

// Session actor: the state of a session which only its own task uses.  The task lasts for as long as the session is
// signed on, attached to a connection or not.
//
// The session history is the output to review when the session is attached to another connection: all of it since the last
// input line, and what the client hadn't acknowledged before that.
#[derive(Debug)]
pub struct SessionObj {
    session: Session,                        // handle of this session
    rx: mpsc::UnboundedReceiver<SessionMsg>, // mailbox of this session
    history: VecDeque<Arc<Output>>,          // session history
    to: Option<Editor>,                      // editor which the history is sent to, while attached
    recent: VecDeque<Arc<Output>>,           // recent messages which could arrive again
    attaching: VecDeque<(Terminal, Editor)>, // connections to be attached to this session, when the one it has is finished with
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
                    let start = self.history.len();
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
                    if let Some(editor) = &self.to {
                        editor.deliver(self.history.range(start..).cloned().collect());
                    }
                }
                SessionMsg::InputLine(mut terminal, finished) => {
                    self.history.drain(..finished.min(self.history.len()));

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
                SessionMsg::Attach(terminal, editor) => {
                    self.attaching.push_back((terminal, editor));
                    if self.attaching.len() == 1 {
                        self.attach_next();
                    }
                }
                SessionMsg::HandedOver(editor) => {
                    if self.session.editor().as_ref() == Some(&editor)
                        && let Some((terminal, editor)) = self.attaching.pop_front()
                    {
                        self.attach(terminal, editor);
                        self.attach_next();
                    }
                }
                SessionMsg::Detached(editor, intentional) => {
                    self.detach(&editor, intentional).await;
                    self.attach_detached();
                    self.session.server().notify();
                }
                SessionMsg::Nuke(nuke) => {
                    self.nuke(nuke).await;
                    self.attach_detached();
                    self.session.server().notify();
                }
                SessionMsg::UserRemoved => {
                    USER_MANAGER.update_all().await; // Update user accounts.  (The user may be back.)
                    self.user_removed().await;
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
                            self.attaching.push_back((terminal, editor));
                        }
                    }
                    for (terminal, editor) in self.attaching {
                        Login::again(&self.session.server(), &editor, terminal);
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
        self.history.push_back(out);
    }

    // Attach the next connection which is waiting for that, if any.
    //
    // If the session is attached to another one, everything which has been typed there is processed first.  (It could be meant for a
    // prompt, such as the passwords for /passwd, so it can't be processed on the new connection.)
    fn attach_next(&mut self) {
        if self.attaching.is_empty() || !self.session.signed_on() {
            return; // (If the session has closed, they have to log in again.)
        }
        if let Some(editor) = self.session.editor() {
            editor.send(EditorMsg::HandOver); // (It answers, or its connection closes, which detaches the session.)
        } else if let Some((terminal, editor)) = self.attaching.pop_front() {
            self.attach(terminal, editor);
            self.attach_next();
        }
    }

    // If the session has left its connection, attach the next one which is waiting for that.
    fn attach_detached(&mut self) {
        if self.session.editor().is_none() {
            self.attach_next();
        }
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
        self.history.push_back(TextOutput::new("*** End of reviewed output. ***\n").into());
        editor.deliver(self.history.iter().cloned().collect());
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
        if self.session.priv_level() > 0 {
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

    // The session's user has been removed from the password file.  If the session is attached, it goes on as that of a guest, who
    // can't detach.  Otherwise, nobody could ever attach to it again, so it is closed.
    #[instrument(level = "debug", skip_all)]
    #[framed]
    async fn user_removed(&mut self) {
        let Some(user) = self.session.user() else { return };
        if !user.removed() {
            self.session.set_priv_level(user.priv_level()); // (The user is back already.)
            return;
        }
        let who = self.session.name_user();
        if self.session.editor().is_none() {
            info!("Closing detached session {who}; account removed.");
            self.session.close(true, None).await;
        } else {
            info!("Account of {who} removed; now a guest.");
            self.session.enqueue(TextOutput::new("\x07>>> Your account has been removed; you are now connected as a guest. <<<\n\x07"));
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
    fn respond(&mut self, mut terminal: Terminal, line: Option<String>) {
        if terminal.recorded() && self.session.signed_on() && self.session.editor().is_some() {
            let response = terminal.take_response();
            if line.as_ref().is_some_and(|line| !line.is_empty()) || !response.is_empty() {
                let entry: Arc<Output> = Interaction::new(terminal.id(), line.map(Text::from), response).into();
                self.history.push_back(entry.clone());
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
            away: AtomicAwayState::new(AwayState::Here),                                         // Default to "here".
            signal_public: AtomicBool::new(true),                                                // Default public signal on. (for now)
            signal_private: AtomicBool::new(true),                                               // Default private signal on.
            signed_on: AtomicBool::new(true),                                                    // Session is signed on.
            priv_level: AtomicI32::new(user.priv_level()),                                       // Initialize privilege level from User.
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
        let obj =
            SessionObj { session: session.clone(), rx, history: VecDeque::new(), to: Some(t.clone()), recent: VecDeque::new(), attaching: VecDeque::new() };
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
        if user.removed() {
            self.remove_user(); // (The account was removed while signing on.)
        }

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

    // The session's user has been removed from the password file, and with it any privileges.  (Its own task does the rest.)
    pub fn remove_user(&self) {
        self.set_priv_level(self.priv_level().min(0));
        self.send(SessionMsg::UserRemoved);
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

    // Send message to sendlist.
    #[framed]
    pub async fn send_message(&self, terminal: &mut Terminal, sendlist: &Sendlist, msg: &str) {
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
        // message once, however many ways it arrives.)  It has arrived everywhere when this is done.
        for session in sendlist.sessions().iter() {
            session.enqueue(out.clone());
        }
        for discussion in sendlist.discussions().iter() {
            discussion.deliver(out.clone(), self).await;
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
}
