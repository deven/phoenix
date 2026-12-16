// -*- Rust -*-
//
// Session class interface and implementation.
//
// Copyright 1992-2021 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

use crate::VERSION;
use crate::atomic::{
    AtomicAwayState, AtomicHashMap, AtomicLoginState, AtomicMessageOption, AtomicName, AtomicSendlistOption, AtomicTelnetOption, AtomicText, AtomicTimestamp,
    AtomicUserOption, AtomicVector,
};
use crate::constants::*;
use crate::discussion::Discussion;
use crate::format_text;
use crate::name::Name;
use crate::outbuf::OutputBuffer;
use crate::output::*;
use crate::outstr::OutputStream;
use crate::phoenix::{SERVER, getword, log, match_, system_uptime, trim};
use crate::sendlist::{Sendlist, parse_sendlist};
use crate::server::Server;
use crate::set::Set;
use crate::string::{atoi, isalpha, isdigit, isspace, length};
use crate::telnet::{TELNET_ENABLED, Telnet};
use crate::text::Text;
use crate::timestamp::Timestamp;
use crate::user::{USER_MANAGER, User, verify_password};
use arc_swap::ArcSwap;
use parking_lot::{Mutex, MutexGuard};
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock};
use unicase::UniCase;

// Degrees of "away" status.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum AwayState {
    Here = 0,
    Away = 1,
    Busy = 2,
    Gone = 3,
}

impl Default for AwayState {
    #[inline]
    fn default() -> Self {
        AwayState::Here
    }
}

impl From<AwayState> for u8 {
    #[inline]
    fn from(state: AwayState) -> u8 {
        state as u8
    }
}

impl From<u8> for AwayState {
    #[inline]
    fn from(value: u8) -> Self {
        match value {
            0 => AwayState::Here,
            1 => AwayState::Away,
            2 => AwayState::Busy,
            3 => AwayState::Gone,
            _ => AwayState::default(),
        }
    }
}

// Login states, which select the function to process an input line.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum LoginState {
    PreLogin = 0,
    AwaitingLogin = 1,
    AwaitingPassword = 2,
    AwaitingName = 3,
    AwaitingBlurb = 4,
    AwaitingTransferConfirmation = 5,
    LoggedIn = 6,
}

impl Default for LoginState {
    #[inline]
    fn default() -> Self {
        LoginState::PreLogin
    }
}

impl From<LoginState> for u8 {
    #[inline]
    fn from(state: LoginState) -> u8 {
        state as u8
    }
}

impl From<u8> for LoginState {
    #[inline]
    fn from(value: u8) -> Self {
        match value {
            0 => LoginState::PreLogin,
            1 => LoginState::AwaitingLogin,
            2 => LoginState::AwaitingPassword,
            3 => LoginState::AwaitingName,
            4 => LoginState::AwaitingBlurb,
            5 => LoginState::AwaitingTransferConfirmation,
            6 => LoginState::LoggedIn,
            _ => LoginState::default(),
        }
    }
}

// Session and/or discussion found to match a sendlist string, each with the
// set of sessions or discussions which matched it.
pub type Sendable = (Option<Session>, Vec<Session>, Option<Discussion>, Vec<Discussion>);

pub const REPORT_IDLE_DEFAULT: i32 = 10; // Report idle time of this many minutes or more.

pub static SESSION_COUNTER: AtomicUsize = AtomicUsize::new(1); // Next session ID.
static INITS: LazyLock<AtomicVector<Session>> = LazyLock::new(AtomicVector::empty); // List of sessions initializing.
static SESSIONS: LazyLock<AtomicVector<Session>> = LazyLock::new(AtomicVector::empty); // List of signed-on sessions.
static DISCUSSIONS: LazyLock<AtomicVector<Discussion>> = LazyLock::new(AtomicVector::empty); // List of active discussions.

// default session-level system variables
pub static DEFAULTS: LazyLock<AtomicHashMap<String, String>> = LazyLock::new(|| {
    // Default session-level system variables for all users.
    let mut map = im::HashMap::new();
    map.insert(String::from("time_format"), String::from("verbose"));
    AtomicHashMap::new(map)
});

// Session handle.  (This is cheap to clone; all clones refer to the same session.)
#[derive(Clone, Debug)]
pub struct Session(pub Arc<SessionInner>);

// Data about a particular session.
#[derive(Debug)]
pub struct SessionInner {
    pub id: usize,                                   // session ID, unique while the server runs
    pub server: Server,                              // server this session belongs to
    pub user: AtomicUserOption,                      // user this session belongs to
    pub telnet: AtomicTelnetOption,                  // telnet connection for this session
    pub login_state: AtomicLoginState,               // login state, for input processor
    pub lines: Mutex<VecDeque<String>>,              // unprocessed input lines
    pub output_buffer: Mutex<OutputBuffer>,          // temporary output buffer
    pub pending: OutputStream,                       // pending output stream
    pub user_vars: ArcSwap<HashMap<String, String>>, // session-level user variables
    pub sys_vars: ArcSwap<HashMap<String, String>>,  // session-level system variables
    pub login_time: AtomicTimestamp,                 // time logged in
    pub idle_since: AtomicTimestamp,                 // time session has been idle since
    pub away: AtomicAwayState,                       // here/away/busy/gone state
    pub signal_public: AtomicBool,                   // Signal for public messages?
    pub signal_private: AtomicBool,                  // Signal for private messages?
    pub signed_on: AtomicBool,                       // Session signed on?
    pub closing: AtomicBool,                         // Session closing?
    pub attempts: AtomicI32,                         // login attempts
    pub priv_level: AtomicI32,                       // current privilege level
    pub name: AtomicName,                            // current user name (pseudo) and blurb
    pub last_message: AtomicMessageOption,           // last message sent
    pub default_sendlist: AtomicSendlistOption,      // current default sendlist
    pub last_sendlist: AtomicSendlistOption,         // last explicit sendlist
    pub last_explicit: AtomicText,                   // last explicit sendlist typed
    pub reply_sendlist: AtomicText,                  // last explicit sendlist typed
    pub oops_text: AtomicText,                       // /oops message text
}

// Sessions are compared by identity.
// Sessions are compared, ordered and hashed by ID.
impl PartialEq for Session {
    fn eq(&self, other: &Self) -> bool {
        self.id() == other.id()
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
    pub const MAX_LOGIN_ATTEMPTS: i32 = 3; // maximum login attempts allowed

    // constructor
    pub fn new(server: &Server, t: &Telnet) -> Self {
        let id = SESSION_COUNTER.fetch_add(1, Ordering::Relaxed);
        let session = Session(Arc::new(SessionInner {
            id,
            server: server.clone(),
            user: AtomicUserOption::new(None),
            telnet: AtomicTelnetOption::new(Some(t.clone())),         // Save Telnet pointer.
            login_state: AtomicLoginState::new(LoginState::PreLogin), // No input function.
            lines: Mutex::new(VecDeque::new()),                       // No pending input lines.
            output_buffer: Mutex::new(OutputBuffer::new()),
            pending: OutputStream::new(),
            user_vars: ArcSwap::new(Arc::new(HashMap::new())),
            sys_vars: ArcSwap::new(Arc::new(HashMap::new())),
            login_time: AtomicTimestamp::new(Timestamp::now()),
            idle_since: AtomicTimestamp::new(Timestamp::now()),
            away: AtomicAwayState::new(AwayState::Here), // Default to "here".
            signal_public: AtomicBool::new(true),        // Default public signal on. (for now)
            signal_private: AtomicBool::new(true),       // Default private signal on.
            signed_on: AtomicBool::new(false),           // Not signed on yet.
            closing: AtomicBool::new(false),
            attempts: AtomicI32::new(0),   // No login attempts yet.
            priv_level: AtomicI32::new(0), // No privileges yet.
            name: AtomicName::new(Name::new("", None)),
            last_message: AtomicMessageOption::new(None),
            default_sendlist: AtomicSendlistOption::new(None),
            last_sendlist: AtomicSendlistOption::new(None),
            last_explicit: AtomicText::new(Text::default()),
            reply_sendlist: AtomicText::new(Text::default()),
            // Set default /oops text.
            oops_text: AtomicText::new(Text::from("Oops!  Sorry, that last message was intended for someone else...")),
        }));

        // Add session to initializing list.
        let mut inits = INITS.snapshot();
        inits.push_back(session.clone());
        INITS.set(inits);

        session
    }

    // Get a copy of the list of sessions initializing.
    pub fn inits() -> Vec<Session> {
        INITS.snapshot().into_iter().collect()
    }

    // Get a copy of the list of signed-on sessions.
    pub fn sessions() -> Vec<Session> {
        SESSIONS.snapshot().into_iter().collect()
    }

    // Get a copy of the list of active discussions.
    pub fn discussions() -> Vec<Discussion> {
        DISCUSSIONS.snapshot().into_iter().collect()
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

    // Get the telnet connection for this session, if attached.
    pub fn telnet(&self) -> Option<Telnet> {
        self.0.telnet.snapshot()
    }

    pub fn set_telnet(&self, value: Option<Telnet>) {
        self.0.telnet.set(value);
    }

    // Return a single-character detached indicator.
    pub fn detached_indicator(&self) -> &str {
        if self.telnet().is_some() { " " } else { "~" }
    }

    pub fn login_state(&self) -> LoginState {
        self.0.login_state.get()
    }

    pub fn set_login_state(&self, value: LoginState) {
        self.0.login_state.set(value);
    }

    // Get the unprocessed input lines.
    pub fn lines(&self) -> MutexGuard<'_, VecDeque<String>> {
        self.0.lines.lock()
    }

    // Get the temporary output buffer.
    pub fn output_buffer(&self) -> MutexGuard<'_, OutputBuffer> {
        self.0.output_buffer.lock()
    }

    pub fn get_user_var(&self, key: impl AsRef<str>) -> Option<String> {
        self.0.user_vars.load().get(key.as_ref()).cloned()
    }

    pub fn set_user_var(&self, key: impl Into<String>, value: impl Into<String>) {
        let mut vars = (**self.0.user_vars.load()).clone();
        vars.insert(key.into(), value.into());
        self.0.user_vars.store(Arc::new(vars));
    }

    pub fn remove_user_var(&self, key: impl AsRef<str>) -> Option<String> {
        let mut vars = (**self.0.user_vars.load()).clone();
        let old = vars.remove(key.as_ref());
        self.0.user_vars.store(Arc::new(vars));
        old
    }

    pub fn clear_user_vars(&self) {
        self.0.user_vars.store(Arc::new(HashMap::new()));
    }

    pub fn get_sys_var(&self, key: impl AsRef<str>) -> Option<String> {
        self.0.sys_vars.load().get(key.as_ref()).cloned()
    }

    pub fn set_sys_var(&self, key: impl Into<String>, value: impl Into<String>) {
        let mut vars = (**self.0.sys_vars.load()).clone();
        vars.insert(key.into(), value.into());
        self.0.sys_vars.store(Arc::new(vars));
    }

    pub fn remove_sys_var(&self, key: impl AsRef<str>) -> Option<String> {
        let mut vars = (**self.0.sys_vars.load()).clone();
        let old = vars.remove(key.as_ref());
        self.0.sys_vars.store(Arc::new(vars));
        old
    }

    pub fn clear_sys_vars(&self) {
        self.0.sys_vars.store(Arc::new(HashMap::new()));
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

    pub fn attempts(&self) -> i32 {
        self.0.attempts.load(Ordering::Relaxed)
    }

    pub fn set_attempts(&self, value: i32) {
        self.0.attempts.store(value, Ordering::Relaxed);
    }

    pub fn increment_attempts(&self) -> i32 {
        self.0.attempts.fetch_add(1, Ordering::Relaxed) + 1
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

    // Close a detached session if its user has been removed from the password
    // file, since it could never be reattached.  (This is done after the current
    // event has been handled.  Check again, in case the user was restored in the
    // meantime.)
    pub fn removed_user_event(&self) {
        let Ok(runtime) = tokio::runtime::Handle::try_current() else { return };
        let session = self.clone();
        runtime.spawn(async move {
            let _server = SERVER.lock();
            if session.signed_on() && session.telnet().is_none() && session.user().is_some_and(|user| user.removed()) {
                let who = session.name_user();
                log!("Closing detached session {who}; account removed.");
                session.close(true);
            }
            session.server().notify();
        });
    }

    // Close session.
    pub fn close(&self, drain: bool) {
        let mut inits = INITS.snapshot();
        inits.retain(|session| session != self);
        INITS.set(inits);
        let mut sessions = SESSIONS.snapshot();
        sessions.retain(|session| session != self);
        SESSIONS.set(sessions);

        if self.signed_on() {
            self.notify_exit(); // Notify and log exit if signed on.
        }
        self.set_signed_on(false);

        // Quit all discussions. (silently)
        for d in Self::discussions() {
            if d.is_member(self) {
                d.quit(self);
            }
        }

        // Close connection if attached.
        let telnet = self.telnet();
        self.set_telnet(None);
        if let Some(t) = telnet {
            t.close(drain);
        }

        // Disassociate from user.
        let user = self.user();
        self.set_user(None);
        if let Some(user) = user {
            user.remove_session(self);
        }

        // Release saved messages, sendlists and pending output, which could
        // refer to other sessions (and to this one), forming reference cycles.
        self.set_last_message(None);
        self.set_default_sendlist(None);
        self.set_last_sendlist(None);
        self.0.pending.reset();
    }

    // Transfer session to telnet connection.
    pub fn transfer(&self, t: &Telnet) {
        let old = self.telnet();
        self.set_telnet(Some(t.clone()));
        let Some(old) = old else { return };
        t.set_session(Some(self.clone()));
        old.set_session(None);
        t.login_sequence_finished();
        let who = self.name_user();
        let old_fd = old.fd();
        let new_fd = t.fd();
        log!("Transfer: {who} from fd {old_fd} to fd {new_fd}.");
        old.output("*** This session has been transferred to a new connection. ***\n");
        old.close(true);
        self.enqueue_others(TransferNotify::new(self.name(), 0));
        self.0.pending.attach(Some(t));
        self.output("*** End of reviewed output. ***\n");
        self.enqueue_output();
    }

    // Attach session to telnet connection.
    pub fn attach(&self, t: &Telnet) {
        self.set_telnet(Some(t.clone()));
        t.set_session(Some(self.clone()));
        t.login_sequence_finished();
        let who = self.name_user();
        let fd = t.fd();
        log!("Attach: {who} on fd {fd}.");
        self.enqueue_others(AttachNotify::new(self.name(), 0));
        self.0.pending.attach(Some(t));
        self.output("*** End of reviewed output. ***\n");
        self.enqueue_output();
    }

    // Detach session from specified telnet connection.
    pub fn detach(&self, t: &Telnet, intentional: bool) {
        if self.signed_on() && self.priv_level() > 0 {
            if self.telnet().is_some_and(|telnet| telnet == *t) && self.user().is_some_and(|user| user.removed()) {
                // The session could never be reattached, so close it instead.
                self.close(true);
            } else if self.telnet().is_some_and(|telnet| telnet == *t) {
                let who = self.name_user();
                let fd = t.fd();
                if intentional {
                    log!("Detach: {who} on fd {fd}. (intentional)");
                } else {
                    log!("Detach: {who} on fd {fd}. (accidental)");
                }
                self.enqueue_others(DetachNotify::new(self.name(), intentional, 0));
                self.set_telnet(None);
            }
        } else {
            self.close(true);
        }
    }

    // Initialize login sequence, starting with the login prompt.
    pub fn init_login_sequence(&self) {
        self.switch_login_state(LoginState::AwaitingLogin, Some("login: "));
    }

    // Set login state and prompt.
    pub fn switch_login_state(&self, state: LoginState, prompt: Option<&str>) {
        self.set_login_state(state);

        if let Some(prompt) = prompt
            && let Some(telnet) = self.telnet()
        {
            telnet.show_prompt(prompt);
        }

        // Process any pending lines.
        self.process_pending_lines();
    }

    // Process lines as long as we still have a state which takes input and
    // the session is still connected.
    pub fn process_pending_lines(&self) {
        while self.login_state() != LoginState::PreLogin && self.telnet().is_some() {
            let Some(line) = self.lines().pop_front() else { break };
            self.dispatch_input(&line);
        }
    }

    // Process an input line.
    pub fn handle_input(&self, line: &str) {
        self.0.pending.dequeue(); // Dequeue all acknowledged output.
        self.dispatch_input(line);
    }

    // Call the input line processor for the current login state.
    pub fn dispatch_input(&self, line: &str) {
        match self.login_state() {
            LoginState::PreLogin => {
                // Not ready for input yet, save input line for later.
                self.save_input_line(line);
                return;
            }
            LoginState::AwaitingLogin => self.handle_login_input(line),
            LoginState::AwaitingPassword => self.handle_password_input(line),
            LoginState::AwaitingName => self.handle_name_input(line),
            LoginState::AwaitingBlurb => self.handle_blurb_input(line),
            LoginState::AwaitingTransferConfirmation => self.handle_transfer_input(line),
            LoginState::LoggedIn => self.process_input(line),
        }
        self.enqueue_output(); // Enqueue output buffer (if any).
    }

    // Save input line.
    pub fn save_input_line(&self, line: &str) {
        self.lines().push_back(line.to_string());
    }

    // Remove a discussion from the user's list of discussions.
    pub fn remove_discussion(discussion: &Discussion) {
        let mut discussions = DISCUSSIONS.snapshot();
        discussions.retain(|d| d != discussion);
        DISCUSSIONS.set(discussions);
    }

    // Make sure discussion A exists.
    pub fn ensure_discussion_a() {
        let mut discussions = DISCUSSIONS.snapshot();
        if !discussions.iter().any(|discussion| discussion.name() == "A") {
            // Silently create the discussion. (no creator)
            let discussion = Discussion::new(None, "A", "General Discussion", true);
            discussions.push_front(discussion);
            DISCUSSIONS.set(discussions);
        }
    }

    // queue output byte
    pub fn output_char(&self, byte: char) {
        self.output_buffer().out(&[byte as u8]);
    }

    // queue output data
    pub fn output(&self, buf: &str) {
        let mut output = self.output_buffer();
        for byte in buf.chars() {
            output.out(&[byte as u8]);
        }
    }

    // Print to all sessions.
    pub fn announce(msg: &str) {
        for session in Self::sessions() {
            session.output(msg);
            session.enqueue_output();
        }

        for session in Self::inits() {
            session.output(msg);
            session.enqueue_output();
        }
    }

    // Enqueue output buffer.
    pub fn enqueue_output(&self) {
        let buf = self.output_buffer().get_data();
        if let Some(buf) = buf {
            self.0.pending.enqueue(self.telnet().as_ref(), TextOutput::new(buf).into());
        }
    }

    // Enqueue output buffer and object.
    pub fn enqueue(&self, out: impl Into<Output>) {
        self.enqueue_output();
        self.0.pending.enqueue(self.telnet().as_ref(), out.into());
    }

    // Enqueue output to others.
    pub fn enqueue_others(&self, out: impl Into<Output>) {
        let out: Output = out.into();
        for session in Self::sessions() {
            if session != *self {
                session.enqueue(out.clone());
            }
        }
    }

    // Output acknowledgement.
    pub fn acknowledge_output(&self) {
        self.0.pending.acknowledge();
    }

    // Output next output block.
    pub fn output_next(&self, telnet: &Telnet) -> bool {
        self.0.pending.send_next(Some(telnet))
    }

    // Find sessions/discussions matching sendlist string.
    pub fn find_sendable(&self, sendlist: &str, member: bool, exact: bool, do_sessions: bool, do_discussions: bool) -> Sendable {
        let mut sessionmatches = Vec::new();
        let mut discussionmatches = Vec::new();
        let mut count = 0;
        let mut sessionlead = None;
        let mut discussionlead = None;
        let mut session = None;
        let mut discussion = None;

        if do_sessions {
            if sendlist.eq_ignore_ascii_case("me") {
                sessionmatches.add(self.clone());
                return (Some(self.clone()), sessionmatches, None, discussionmatches);
            }

            for s in Self::sessions() {
                let name = s.name_only();
                if name == sendlist {
                    session = Some(s.clone());
                    sessionmatches.add(s);
                } else if !exact {
                    let pos = match_name(&name, sendlist);
                    if pos != 0 {
                        if pos == 1 {
                            count += 1;
                            sessionlead = Some(s.clone());
                        }
                        sessionmatches.add(s);
                    }
                }
            }
        }

        if do_discussions {
            for d in Self::discussions() {
                if member && !d.is_member(self) {
                    continue;
                }
                if d.name() == sendlist {
                    discussion = Some(d.clone());
                    discussionmatches.add(d);
                } else if !exact {
                    let pos = match_name(&d.name(), sendlist);
                    if pos != 0 {
                        if pos == 1 {
                            count += 1;
                            discussionlead = Some(d.clone());
                        }
                        discussionmatches.add(d);
                    }
                }
            }
        }

        if session.is_some() || discussion.is_some() {
            return (session, sessionmatches, discussion, discussionmatches);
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
    pub fn print_sessions<'a>(&self, sessions: impl IntoIterator<Item = &'a Session>) {
        for (i, session) in sessions.into_iter().enumerate() {
            if i > 0 {
                self.output(", ");
            }
            self.output(&session.name_only());
        }
    }

    // Print a set of discussions.
    pub fn print_discussions<'a>(&self, discussions: impl IntoIterator<Item = &'a Discussion>) {
        for (i, discussion) in discussions.into_iter().enumerate() {
            if i > 0 {
                self.output(", ");
            }
            self.output(&discussion.name());
        }
    }

    // Print sessions matching sendlist string.
    pub fn session_matches(&self, name: &str, matches: &[Session]) {
        let tmp = name.replace(UNQUOTED_UNDERSCORE, "_");

        if !matches.is_empty() {
            let count = matches.len();

            for (i, session) in matches.iter().enumerate() {
                match i {
                    0 if count == 1 => self.output(&format!("\"{tmp}\" matches one name: ")),
                    0 => self.output(&format!("\"{tmp}\" matches {count} names: ")),
                    _ if i == count - 1 => self.output(" and "),
                    _ => self.output(", "),
                }

                self.output(&session.name_only());
            }

            self.output(".\n");
        } else {
            self.output(&format!("No names matched \"{tmp}\".\n"));
        }
    }

    // Print discussions matching sendlist string.
    pub fn discussion_matches(&self, name: &str, matches: &[Discussion]) {
        let tmp = name.replace(UNQUOTED_UNDERSCORE, "_");

        if !matches.is_empty() {
            let count = matches.len();

            for (i, discussion) in matches.iter().enumerate() {
                match i {
                    0 if count == 1 => self.output(&format!("\"{tmp}\" matches one discussion: ")),
                    0 => self.output(&format!("\"{tmp}\" matches {count} discussions: ")),
                    _ if i == count - 1 => self.output(" and "),
                    _ => self.output(", "),
                }

                self.output(&discussion.name());
            }

            self.output(".\n");
        } else {
            self.output(&format!("No discussions matched \"{tmp}\".\n"));
        }
    }

    // Print user's reserved names.
    pub fn print_reserved_names(&self) {
        let (Some(user), Some(telnet)) = (self.user(), self.telnet()) else { return };
        let reserved = user.reserved();

        let mut reserved = reserved.iter();
        if let Some(name) = reserved.next() {
            telnet.output(&format!("\nYour default (reserved) name is \"{name}\".\n"));
            if let Some(name) = reserved.next() {
                let last = reserved.next_back();
                let mut other = String::new();
                other.push_str("\nYou also have \"");
                other.push_str(name);
                for name in reserved {
                    other.push_str("\", \"");
                    other.push_str(name);
                }
                if let Some(name) = last {
                    other.push_str("\" and \"");
                    other.push_str(name);
                }
                other.push_str("\" reserved.\n");
                telnet.output(&other);
            }
        }

        telnet.output_char(NEWLINE);
    }

    // Process login prompt response.
    pub fn handle_login_input(&self, input: &str) {
        let Some(telnet) = self.telnet() else { return };
        let mut line = input;

        if match_(&mut line, "/bye", 4) {
            self.do_bye(line);
            return;
        }

        if !line.is_empty() {
            USER_MANAGER.update_all(); // Update user accounts.
            self.set_user(USER_MANAGER.get_user(line));
        } else {
            telnet.show_prompt("login: ");
            return;
        }

        if self.user().is_none_or(|user| user.password().is_some_and(|password| !password.is_empty())) {
            // Warn if echo can't be turned off.
            if telnet.echo_option() == 0 {
                telnet.output("\n\x07Sorry, password probably WILL echo.\n\n");
            } else if telnet.echo_option() != TELNET_ENABLED {
                telnet.output("\nWarning: password may echo.\n\n");
            }

            telnet.set_do_echo(false); // Disable echoing.
            self.switch_login_state(LoginState::AwaitingPassword, Some("Password: ")); // Password prompt.
        } else {
            // No password required. (guest account)
            self.print_reserved_names();
            self.switch_login_state(LoginState::AwaitingName, Some("Enter name: ")); // Name prompt.
        }
    }

    // Process password prompt response.
    pub fn handle_password_input(&self, line: &str) {
        let Some(telnet) = self.telnet() else { return };

        telnet.output_char(NEWLINE); // Send newline.
        telnet.set_do_echo(true); // Enable echoing.

        USER_MANAGER.update_all(); // Update user accounts.

        // Look up account again, in case it was changed or removed.
        if let Some(user) = self.user() {
            self.set_user(USER_MANAGER.get_user(&user.username()));
        }

        // Check against encrypted password.
        if !self.user().is_some_and(|user| verify_password(line, &user.password().unwrap_or_default())) {
            telnet.output("Login incorrect.\n");
            let attempts = self.increment_attempts();
            if attempts >= Self::MAX_LOGIN_ATTEMPTS {
                self.close(true);
                return;
            }

            self.switch_login_state(LoginState::AwaitingLogin, Some("login: ")); // Login prompt.
            self.set_user(None);
            return;
        }

        self.print_reserved_names();
        self.switch_login_state(LoginState::AwaitingName, Some("Enter name: ")); // Name prompt.
    }

    // Check name availability.
    pub fn check_name_availability(&self, name: &str, double_check: bool, transferring: bool) -> bool {
        let (Some(user), Some(telnet)) = (self.user(), self.telnet()) else { return false };

        if name.eq_ignore_ascii_case("me") {
            self.output("The keyword \"me\" is reserved.  Choose another name.\n");
            self.switch_login_state(LoginState::AwaitingName, Some("Enter name: ")); // Name prompt.
            return false;
        }

        if name.eq_ignore_ascii_case("default") {
            self.output("The keyword \"default\" is reserved.  Choose another name.\n");
            self.switch_login_state(LoginState::AwaitingName, Some("Enter name: ")); // Name prompt.
            return false;
        }

        if name.eq_ignore_ascii_case("A") {
            self.output("\"A\" is a reserved discussion name.  Choose another name.\n");
            self.switch_login_state(LoginState::AwaitingName, Some("Enter name: ")); // Name prompt.
            return false;
        }

        if let Some((reserved, u)) = USER_MANAGER.find_reserved(name)
            && user != u
        {
            let now = if double_check { " now" } else { "" };
            telnet.output(&format!("\"{reserved}\" is{now} a reserved name.  Choose another.\n"));
            self.switch_login_state(LoginState::AwaitingName, Some("Enter name: ")); // Name prompt.
            return false;
        }

        match self.find_sendable(name, false, true, true, true) {
            (Some(session), _, _, _) => {
                if session.user().is_some_and(|u| u == user) && user.priv_level() > 0 {
                    if session.telnet().is_some() {
                        if transferring {
                            telnet.output("Transferring active session...\n");
                            session.transfer(&telnet);
                            self.set_telnet(None);
                            self.close(true);
                        } else {
                            let now = if double_check { " now" } else { "" };
                            telnet.output(&format!("You are{now} attached elsewhere under that name.\n"));
                            self.switch_login_state(LoginState::AwaitingTransferConfirmation, Some("Transfer active session? [no] "));
                        }
                    } else {
                        telnet.output("Attaching to detached session...\n");
                        session.attach(&telnet);
                        self.set_telnet(None);
                        self.close(true);
                    }
                } else {
                    let found_name = session.name_only();
                    let already = if double_check { "now" } else { "already" };
                    telnet.output(&format!("The name \"{found_name}\" is {already} in use.  Choose another.\n"));
                    self.switch_login_state(LoginState::AwaitingName, Some("Enter name: "));
                }

                false
            }
            (_, _, Some(discussion), _) => {
                let already = if double_check { "now" } else { "already" };
                let found_name = &discussion.name();
                self.output(&format!("There is {already} a discussion named \"{found_name}\".  Choose another name.\n"));
                self.switch_login_state(LoginState::AwaitingName, Some("Enter name: "));

                false
            }
            _ => true,
        }
    }

    // Process name prompt response.
    pub fn handle_name_input(&self, line: &str) {
        let (Some(user), Some(telnet)) = (self.user(), self.telnet()) else { return };
        let mut line = line;

        trim(&mut line);
        if line.is_empty() {
            // blank line
            let reserved = user.reserved().front().cloned();
            if let Some(reserved) = reserved {
                self.set_name(reserved);
            } else {
                telnet.show_prompt("Enter name: ");
                return;
            }
        } else {
            self.set_name(line); // Save user's name.
        }

        if self.check_name_availability(&self.name_only(), false, false) {
            self.switch_login_state(LoginState::AwaitingBlurb, Some("Enter blurb: "));
        }
    }

    // Process transfer prompt response.
    pub fn handle_transfer_input(&self, input: &str) {
        let Some(telnet) = self.telnet() else { return };
        let mut line = input;

        if !match_(&mut line, "yes", 1) {
            telnet.output("Session not transferred.\n");
            self.switch_login_state(LoginState::AwaitingName, Some("Enter name: "));
            return;
        }

        if self.check_name_availability(&self.name_only(), true, true) {
            telnet.output("(That session is now gone.)\n");
            self.switch_login_state(LoginState::AwaitingBlurb, Some("Enter blurb: "));
        }
    }

    // Process blurb prompt response.
    pub fn handle_blurb_input(&self, input: &str) {
        let (Some(user), Some(telnet)) = (self.user(), self.telnet()) else { return };
        let mut line = input.to_string();

        if !self.check_name_availability(&self.name_only(), true, false) {
            return;
        }
        if line.is_empty()
            && let Some(blurb) = user.blurb()
            && !blurb.is_empty()
        {
            line = blurb.to_string();
        }
        self.do_blurb(&line, true);

        telnet.login_sequence_finished();

        self.set_signed_on(true); // Session is signed on.
        self.set_priv_level(user.priv_level()); // Initialize privilege level from User.
        // Add session to signed-on list.
        let mut sessions = SESSIONS.snapshot();
        sessions.push_front(self.clone());
        SESSIONS.set(sessions);

        user.add_session(self.clone()); // Add session to user list.

        // Remove session from initializing list.
        let mut inits = INITS.snapshot();
        inits.retain(|session| session != self);
        INITS.set(inits);

        self.notify_entry(); // Notify other users of entry.

        // Print welcome banner and do a /who list and a /howmany.
        self.output("\n\nWelcome to Phoenix.  Type \"/help\" for a list of commands.\n\n");

        // Make sure discussion A exists, in case it was destroyed.
        Self::ensure_discussion_a();

        // Automatic commands: (all enqueue output)
        self.do_join("A");
        self.do_send("A");
        self.do_who("");
        self.do_howmany("");

        telnet.reset_history(); // Reset input history.

        self.switch_login_state(LoginState::LoggedIn, None); // Set normal input routine.
    }

    // Process normal input.
    pub fn process_input(&self, input: &str) {
        let mut line = input;

        // XXX Make ! normal for average users?  normal if not a valid command?
        if line.starts_with('!') {
            trim(&mut line);
            // XXX add !priv command?
            // XXX do individual privilege levels for each !command?
            if self.priv_level() < 50 {
                self.output("Sorry, all !commands are privileged.\n");
                return;
            }

            if match_(&mut line, "!restart", 8) {
                self.do_restart(line);
            } else if match_(&mut line, "!down", 5) {
                self.do_down(line);
            } else if match_(&mut line, "!nuke", 5) {
                self.do_nuke(line);
            } else {
                self.output("Unknown !command.\n");
            }
        } else if line.starts_with('/') {
            trim(&mut line);
            if match_(&mut line, "/who", 2) {
                self.do_who(line);
            } else if match_(&mut line, "/idle", 2) {
                self.do_idle(line);
            } else if match_(&mut line, "/blurb", 3) {
                self.do_blurb(line, false);
            } else if match_(&mut line, "/here", 2) {
                self.do_here(line);
            } else if match_(&mut line, "/away", 2) {
                self.do_away(line);
            } else if match_(&mut line, "/busy", 2) {
                self.do_busy(line);
            } else if match_(&mut line, "/gone", 2) {
                self.do_gone(line);
            } else if match_(&mut line, "/help", 2) {
                self.do_help(line);
            } else if match_(&mut line, "/send", 2) {
                self.do_send(line);
            } else if match_(&mut line, "/bye", 4) {
                self.do_bye(line);
            } else if match_(&mut line, "/what", 3) {
                self.do_what(line);
            } else if match_(&mut line, "/join", 2) {
                self.do_join(line);
            } else if match_(&mut line, "/quit", 2) {
                self.do_quit(line);
            } else if match_(&mut line, "/create", 3) {
                self.do_create(line);
            } else if match_(&mut line, "/destroy", 4) {
                self.do_destroy(line);
            } else if match_(&mut line, "/permit", 4) {
                self.do_permit(line);
            } else if match_(&mut line, "/depermit", 4) {
                self.do_depermit(line);
            } else if match_(&mut line, "/appoint", 4) {
                self.do_appoint(line);
            } else if match_(&mut line, "/unappoint", 10) {
                self.do_unappoint(line);
            } else if match_(&mut line, "/rename", 7) {
                self.do_rename(line);
            } else if match_(&mut line, "/clear", 3) {
                self.do_clear(line);
            } else if match_(&mut line, "/unidle", 7) {
                self.do_unidle(line);
            } else if match_(&mut line, "/detach", 4) {
                self.do_detach(line);
            } else if match_(&mut line, "/howmany", 3) {
                self.do_howmany(line);
            } else if match_(&mut line, "/why", 4) {
                self.do_why(line);
            } else if match_(&mut line, "/date", 3) {
                self.do_date(line);
            } else if match_(&mut line, "/signal", 3) {
                self.do_signal(line);
            } else if match_(&mut line, "/set", 4) {
                self.do_set(line);
            } else if match_(&mut line, "/display", 2) {
                self.do_display(line);
            } else if match_(&mut line, "/also", 3) {
                self.do_also(line);
            } else if match_(&mut line, "/oops", 3) {
                self.do_oops(line);
            } else {
                self.output("Unknown /command.  Type /help for help.\n");
            }
        } else if line == " " {
            self.do_reset();
        } else if !line.is_empty() {
            self.do_message(line);
        }
    }

    // Notify other users of entry and log.
    pub fn notify_entry(&self) {
        let who = self.name_user();
        if let Some(telnet) = self.telnet() {
            let fd = telnet.fd();
            log!("Enter: {who} on fd {fd}.");
        } else {
            log!("Enter: {who}, detached.");
        }
        let now = Timestamp::now();
        self.set_login_time(now);
        self.set_idle_since(now);
        self.enqueue_others(EntryNotify::new(self.name(), now.time()));
    }

    // Notify other users of exit and log.
    pub fn notify_exit(&self) {
        let who = self.name_user();
        if let Some(telnet) = self.telnet() {
            let fd = telnet.fd();
            log!("Exit: {who} on fd {fd}.");
        } else {
            log!("Exit: {who}, detached.");
        }
        self.enqueue_others(ExitNotify::new(self.name(), 0));
    }

    // Print time value, long format.
    pub fn print_time_long(&self, minutes: i32) {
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
                    self.output(" exactly");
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
                    self.output(&format!(" {days} day{s}{and}"));
                }
                if hours != 0 {
                    let s = if hours == 1 { "" } else { "s" };
                    let and = if minutes != 0 { " and" } else { "" };
                    self.output(&format!(" {hours} hour{s}{and}"));
                }
                if minutes != 0 {
                    let s = if minutes == 1 { "" } else { "s" };
                    self.output(&format!(" {minutes} minute{s}"));
                }
            } else {
                self.output(" under a minute");
            }
        }
        if format >= 1 {
            self.output(" ");
        }
        if format == 1 {
            self.output("(");
        }
        if format >= 1 {
            if days != 0 {
                self.output(&format!("{days}d{hours:02}:{minutes:02}"));
            } else {
                self.output(&format!("{hours}:{minutes:02}"));
            }
        }
        if format == 1 {
            self.output(")");
        }
    }

    // Reset/return idle time, maybe report.
    pub fn reset_idle(&self, min: i32) -> i32 {
        let now = Timestamp::now();
        let idle = ((now - self.idle_since()) / 60) as i32;

        if min != 0 && idle >= min {
            self.output("[You were idle for");
            self.print_time_long(idle);
            self.output(".]\n");
        }

        self.set_idle_since(now);
        idle
    }

    // Set idle time.
    pub fn set_idle(&self, args: &str) {
        let now = Timestamp::now();
        let args = args.as_bytes();
        let mut pos = 0;
        let (mut days, mut hours) = (Some(0), Some(0));
        let mut idle = ((now - self.idle_since()) / 60) as i32;

        let skip_space = |pos: &mut usize| {
            while *pos < args.len() && isspace(args[*pos] as char) {
                *pos += 1;
            }
        };
        // Parse a number.  Returns None if the number is too large.
        let get_number = |pos: &mut usize| {
            let mut num = 0i64;
            while *pos < args.len() && isdigit(args[*pos] as char) {
                if num > 9999999 {
                    return None; // Limit numbers to 8 digits.
                }
                num = num * 10 + i64::from(args[*pos] - b'0');
                *pos += 1;
            }
            Some(num)
        };

        skip_space(&mut pos);
        if pos >= args.len() || !isdigit(args[pos] as char) {
            self.output("Syntax error in time specification.  Format: <d>d<hh>:<mm>\n");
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
        let minutes = num;

        // (If a number is too large, the rest isn't looked at.)
        let when = match (days, hours, minutes) {
            (Some(days), Some(hours), Some(minutes)) => {
                if pos < args.len() {
                    // Anything else is an error.
                    self.output("Syntax error in time specification.  Format: <d>d<hh>:<mm>\n");
                    return;
                }
                now.time() - ((days * 24 + hours) * 60 + minutes) * 60
            }
            _ => -1,
        };
        if when < 0 {
            self.output("Time specification too large.\n");
            return;
        }

        if when < self.login_time().time() && self.priv_level() < 50 {
            self.output("Sorry, you can't be idle longer than you've been signed on.\n");
            return;
        } else {
            self.set_idle_since(Timestamp::new(when));
            if self.idle_since() < self.login_time() {
                self.set_login_time(self.idle_since());
            }
        }

        if idle != 0 && i64::from(idle) != (now - self.idle_since()) / 60 {
            self.output("[You were idle for");
            self.print_time_long(idle);
            self.output(".]\n");
        }

        if i64::from(idle) == (now - self.idle_since()) / 60 {
            self.output("Your idle time is still");
            self.print_time_long(idle);
            self.output(".\n");
        } else {
            idle = ((now - self.idle_since()) / 60) as i32;
            if idle != 0 {
                self.output("Your idle time has been set to");
                self.print_time_long(idle);
                self.output(".\n");
            } else {
                self.output("Your idle time has been reset.\n");
                self.set_idle_since(now);
            }
        }
    }

    // Parse a number of seconds for !restart or !down, defaulting to 30 seconds.
    // Returns None if the argument isn't a positive number.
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
    pub fn do_restart(&self, args: &str) {
        let mut args = args;
        let who = self.name_user();
        let name = self.name();

        if args == "!" {
            Self::announce(&format!("*** {name} has restarted Phoenix! ***\n"));
            self.server().schedule_restart(who, None);
        } else if match_(&mut args, "cancel", 0) {
            match self.server().cancel_shutdown() {
                Some(false) => {
                    log!("Shutdown cancelled by {who}.");
                    Self::announce(&format!("*** {name} has cancelled the server shutdown. ***\n"));
                }
                Some(true) => {
                    log!("Restart cancelled by {who}.");
                    Self::announce(&format!("*** {name} has cancelled the server restart. ***\n"));
                }
                None => self.output("The server was not about to shut down.\n"),
            }
        } else {
            let Some(seconds) = Self::parse_seconds(args) else {
                self.output("Usage: !restart [<seconds>|!|cancel]\n");
                return;
            };
            Self::announce(&format!("*** {name} has restarted Phoenix! ***\n"));
            self.server().schedule_restart(who, Some(seconds));
        }
    }

    // Do !down command.
    pub fn do_down(&self, args: &str) {
        let mut args = args;
        let who = self.name_user();
        let name = self.name();

        if args == "!" {
            Self::announce(&format!("*** {name} has shut down Phoenix! ***\n"));
            self.server().schedule_shutdown(who, None);
        } else if match_(&mut args, "cancel", 0) {
            match self.server().cancel_shutdown() {
                Some(false) => {
                    log!("Shutdown cancelled by {who}.");
                    Self::announce(&format!("*** {name} has cancelled the server shutdown. ***\n"));
                }
                Some(true) => {
                    log!("Restart cancelled by {who}.");
                    Self::announce(&format!("*** {name} has cancelled the server restart. ***\n"));
                }
                None => self.output("The server was not about to shut down.\n"),
            }
        } else {
            let Some(seconds) = Self::parse_seconds(args) else {
                self.output("Usage: !down [<seconds>|!|cancel]\n");
                return;
            };
            Self::announce(&format!("*** {name} has shut down Phoenix! ***\n"));
            self.server().schedule_shutdown(who, Some(seconds));
        }
    }

    // Do !nuke command.
    pub fn do_nuke(&self, args: &str) {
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
                let who = session.name_user();
                let name = session.name_only();
                let by_who = self.name_user();
                let by_name = self.name();

                // Nuke target session.  // XXX Should require confirmation!
                if drain {
                    self.output(&format!("\"{name}\" has been nuked.\n"));
                } else {
                    self.output(&format!("\"{name}\" has been nuked immediately.\n"));
                }

                if let Some(telnet) = session.telnet() {
                    let fd = telnet.fd();
                    log!("{who} on fd {fd} has been nuked by {by_who}.");
                    telnet.undraw_input();
                    telnet.output(&format!("\x07\x07\x07*** You have been nuked by {by_name}. ***\n"));
                    telnet.redraw_input();
                    // Detach the session (unintentionally), notifying others,
                    // or close the session if it can't be detached, then close
                    // the connection.
                    session.detach(&telnet, false);
                    telnet.close(drain);
                } else {
                    log!("{who}, detached, has been nuked by {by_who}.");
                    session.close(true);
                }
            }
            (_, matches) => {
                self.output("\x07\x07");
                self.session_matches(target, &matches);
            }
        }
    }

    // Do /bye command.
    pub fn do_bye(&self, _args: &str) {
        self.close(true); // Close session.
    }

    // Do /set command.
    pub fn do_set(&self, args: &str) {
        let Some(telnet) = self.telnet() else { return };
        let mut args = args;

        let var = getword(&mut args, EQUALS);
        let Some(mut var) = var.filter(|_| !args.is_empty()) else {
            self.output("Usage: /set <variable>=<value>\n");
            return;
        };

        if var.starts_with(DOLLAR_SIGN) {
            self.set_user_var(var.to_string(), args.to_string());
        } else if match_(&mut var, "echo", 0) {
            // Check for "on" or "off" value for echo.
            let value = getword(&mut args, NULL);
            if value.is_some_and(|mut value| match_(&mut value, "on", 0)) {
                telnet.set_echo(true);
                self.output("Remote echoing is now enabled.\n");
            } else if value.is_some_and(|mut value| match_(&mut value, "off", 0)) {
                telnet.set_echo(false);
                self.output("Remote echoing is now disabled.\n");
            } else {
                self.output("Usage: /set echo=[on|off]\n");
            }
        } else if match_(&mut var, "height", 0) {
            if atoi(args) <= 0 {
                self.output("Usage: /set height=<number of rows>\n");
                return;
            }
            let height = telnet.set_new_height(atoi(args));
            self.output(&format!("Terminal height is now set to {height}.\n"));
        } else if match_(&mut var, "idle", 0) {
            self.set_idle(args);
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
                self.output("Usage: /set time_format [terse|verbose|both|default]\n");
            }
        } else if match_(&mut var, "uptime", 0) {
            self.output("Server uptime is a readonly variable.\n");
        } else if match_(&mut var, "width", 0) {
            if atoi(args) <= 0 {
                self.output("Usage: /set width=<number of columns>\n");
                return;
            }
            let width = telnet.set_new_width(atoi(args));
            self.output(&format!("Terminal width is now set to {width}.\n"));
        } else {
            self.output(&format!("Unknown system variable: \"{var}\"\n"));
        }
    }

    // Do /display command.
    pub fn do_display(&self, args: &str) {
        let Some(telnet) = self.telnet() else { return };
        let mut args = args;

        if args.is_empty() {
            self.output("Usage: /display <variable>[,<variable>...]\n");
            return;
        }

        while let Some(mut var) = getword(&mut args, COMMA) {
            if var.starts_with(DOLLAR_SIGN) {
                let value = self.get_user_var(var);
                if let Some(value) = value {
                    self.output(&format!("{var} = \"{value}\"\n"));
                } else {
                    self.output(&format!("Unknown user variable: \"{var}\"\n"));
                }
            } else if match_(&mut var, "echo", 0) {
                if telnet.get_echo() {
                    self.output("Remote echoing is currently enabled.\n");
                } else {
                    self.output("Remote echoing is currently disabled.\n");
                }
            } else if match_(&mut var, "height", 0) {
                let height = telnet.set_new_height(-1);
                self.output(&format!("Terminal height is currently set to {height}.\n"));
            } else if match_(&mut var, "idle", 0) {
                let now = Timestamp::now();

                self.output("Your idle time is");
                self.print_time_long(((now - self.idle_since()) / 60) as i32);
                self.output(".\n");
            } else if match_(&mut var, "time_format", 0) {
                self.output("Your time format is ");
                let mut time_format = self.get_sys_var("time_format");
                if time_format.is_none() {
                    time_format = DEFAULTS.get("time_format");
                    self.output("the default: ");
                }
                match time_format.as_deref() {
                    Some("verbose") => self.output("verbose.\n"),
                    Some("both") => self.output("both verbose and terse.\n"),
                    Some("terse") => self.output("terse.\n"),
                    _ => {}
                }
            } else if match_(&mut var, "uptime", 0) {
                let mut system = system_uptime();
                let server = self.server();
                let uptime = if system != 0 && server.server_start_uptime() != 0 {
                    (system - server.server_start_uptime()) / 60
                } else {
                    let now = Timestamp::now();

                    ((now.time() - server.server_start_time()) / 60) as i32
                };

                self.output("This server has been running for");
                self.print_time_long(uptime);
                self.output(".\n");

                if system != 0 {
                    system /= 60;
                    self.output("(This machine has been running for");
                    self.print_time_long(system);
                    self.output(".)\n");
                }
            } else if match_(&mut var, "version", 0) {
                self.output(&format!("Phoenix server version: {VERSION}\n"));
            } else if match_(&mut var, "width", 0) {
                let width = telnet.set_new_width(-1);
                self.output(&format!("Terminal width is currently set to {width}.\n"));
            } else {
                self.output(&format!("Unknown system variable: \"{var}\"\n"));
            }
        }
    }

    // Do /clear command.
    pub fn do_clear(&self, _args: &str) {
        self.output("\x1b[H\x1b[J"); // XXX ANSI!
    }

    // Do /detach command.
    pub fn do_detach(&self, _args: &str) {
        if self.priv_level() > 0 && self.user().is_some_and(|user| user.removed()) {
            self.output("Your account has been removed, so you cannot detach.  Use /bye to sign off.\n");
        } else if self.priv_level() > 0 {
            self.reset_idle(REPORT_IDLE_DEFAULT);
            self.output("You have been detached.\n");
            self.enqueue_output();
            if let Some(telnet) = self.telnet() {
                telnet.close(true); // Drain connection, then close.
            }
        } else {
            self.output("Guest users are not allowed to detach from the system.  Use /bye to sign off.\n");
        }
    }

    // Do /howmany command.
    pub fn do_howmany(&self, _args: &str) {
        let (mut here, mut away, mut busy, mut gone, mut attached, mut detached, mut total) = (0, 0, 0, 0, 0, 0, 0);

        for s in Self::sessions() {
            match s.away() {
                AwayState::Here => here += 1,
                AwayState::Away => away += 1,
                AwayState::Busy => busy += 1,
                AwayState::Gone => gone += 1,
            }
            if s.telnet().is_some() {
                attached += 1;
            } else {
                detached += 1;
            }
            total += 1;
        }

        // Return a count as a percentage of the total, rounded to the nearest
        // integer.  (The C++ code would divide by zero if nobody was signed on.)
        let percent = |count: i32| if total != 0 { (count * 200 + total) / (total * 2) } else { 0 };

        self.output("\nActive Users:\n\n  \"Here\"     \"Away\"     \"Busy\"     \"Gone\"    Attached   Detached    Total\n");
        let here_pct = percent(here);
        let away_pct = percent(away);
        let busy_pct = percent(busy);
        let gone_pct = percent(gone);
        let attached_pct = percent(attached);
        let detached_pct = percent(detached);
        self.output(&format!(" {here:3} {here_pct:3}%   {away:3} {away_pct:3}%   {busy:3} {busy_pct:3}%   {gone:3} {gone_pct:3}%   {attached:3} {attached_pct:3}%   {detached:3} {detached_pct:3}%   {total:3} 100%\n"));
        let disc_count = DISCUSSIONS.len();
        self.output(&format!("\nDiscussions in use: {disc_count}\n\n"));
    }

    // Output an item from a list.
    pub fn list_item(&self, flag: &mut bool, last: &mut String, str: &str) {
        if *flag {
            if !last.is_empty() {
                self.output(", ");
                self.output(last);
            }
            *last = str.to_string();
        } else {
            self.output(str);
            *flag = true;
        }
    }

    // Find the next comma which isn't quoted or escaped with a backslash, the
    // same way as parse_sendlist().  Returns None if there isn't one.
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
    pub fn get_who_set(&self, args: &str, who: &mut Vec<Session>, errors: &mut String, msg: &mut String) -> bool {
        let mut args = args;
        let mut send = String::new();
        let now = Timestamp::now();

        who.clear();
        errors.clear();
        msg.clear();

        // Check if anyone is signed on at all.
        if SESSIONS.is_empty() {
            self.output("Nobody is signed on.\n");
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

            // Check for categorical keywords (which may be separated by spaces);
            // anything else is treated as a name, up to the next comma.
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

        for s in Self::sessions() {
            let idle = ((now - s.idle_since()) / 60) as i32;
            let telnet = s.telnet().is_some();
            let away_state = s.away();
            let is_active =
                (away_state == AwayState::Here && (idle < if telnet { 60 } else { 10 })) || (away_state == AwayState::Away && telnet && (idle < 10));
            if (here && away_state == AwayState::Here)
                || (away && away_state == AwayState::Away)
                || (busy && away_state == AwayState::Busy)
                || (gone && away_state == AwayState::Gone)
                || (attached && telnet)
                || (detached && !telnet)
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

                self.output("Nobody is ");
                if here {
                    self.list_item(&mut flag, &mut last, "\"here\"");
                }
                if away {
                    self.list_item(&mut flag, &mut last, "\"away\"");
                }
                if busy {
                    self.list_item(&mut flag, &mut last, "\"busy\"");
                }
                if gone {
                    self.list_item(&mut flag, &mut last, "\"gone\"");
                }
                if attached {
                    self.list_item(&mut flag, &mut last, "attached");
                }
                if detached {
                    self.list_item(&mut flag, &mut last, "detached");
                }
                if active {
                    self.list_item(&mut flag, &mut last, "active");
                }
                if inactive {
                    self.list_item(&mut flag, &mut last, "inactive");
                }
                if doidle {
                    self.list_item(&mut flag, &mut last, "idle");
                }
                if unidle {
                    self.list_item(&mut flag, &mut last, "unidle");
                }
                if privileged {
                    self.list_item(&mut flag, &mut last, "privileged");
                }
                if guests {
                    self.list_item(&mut flag, &mut last, "a guest");
                }
                if !last.is_empty() {
                    self.output(" or ");
                    self.output(&last);
                }
                self.output(".\n");
            }
            if !sendlist.errors().is_empty() {
                self.output("\x07\x07");
                self.output(&sendlist.errors());
            }
            return true;
        }

        *errors = sendlist.errors().to_string();

        if count != 0 {
            let sessions = SESSIONS.len();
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
    pub fn do_who(&self, args: &str) {
        let mut who = Vec::new();
        let (mut errors, mut msg) = (String::new(), String::new());
        let now = Timestamp::now();
        let mut extend = 0;

        // Handle arguments.
        if self.get_who_set(args, &mut who, &mut errors, &mut msg) {
            return;
        }

        // Scan users for long idle times.
        for session in &who {
            let days = ((now - session.idle_since()) / 86400) as i32;
            if days == 0 {
                continue;
            }
            let mut i = days.to_string().len();
            if session.telnet().is_none() || (now - session.login_time()) >= 31536000 {
                i += 1;
            }
            if i > extend {
                extend = i;
            }
        }

        // Output /who header.
        let pad = "";
        self.output(&format!(
            "\n Name                              On Since{pad:extend$}  Idle  Away\n ----                              --------{pad:extend$}  ----  ----\n"
        ));

        for session in &who {
            let telnet = session.telnet().is_some();

            // Detached indicator.
            let detached = session.detached_indicator();
            self.output(detached);

            let tmp = session.name();
            self.output(tmp.column_display());
            if telnet {
                let login_time = session.login_time();
                if (now - login_time) < 86400 {
                    self.output(&login_time.date(11, 8));
                } else if (now - login_time) < 31536000 {
                    self.output_char(SPACE);
                    self.output(&login_time.date(4, 6));
                    self.output_char(SPACE);
                } else {
                    self.output(&login_time.date(4, 4));
                    self.output(&login_time.date(20, 4));
                }
            } else {
                self.output("detached");
            }
            let idle = ((now - session.idle_since()) / 60) as i32;
            if idle != 0 {
                let mut hours = idle / 60;
                let minutes = idle - hours * 60;
                let days = hours / 24;
                hours -= days * 24;
                if days != 0 {
                    self.output(&format!("{days:extend$}d{hours:02}:{minutes:02}  "));
                } else if hours != 0 {
                    let width = extend + 3;
                    self.output(&format!("{hours:width$}:{minutes:02}  "));
                } else {
                    let width = extend + 6;
                    self.output(&format!("{minutes:width$}  "));
                }
            } else {
                let width = extend + 8;
                self.output(&format!("{pad:width$}"));
            }
            match session.away() {
                AwayState::Here => self.output("Here\n"),
                AwayState::Away => self.output("Away\n"),
                AwayState::Busy => self.output("Busy\n"),
                AwayState::Gone => self.output("Gone\n"),
            }
            if length(&tmp) > 33 && who.len() == 1 {
                let rest = tmp.chars().skip(32).collect::<String>();
                self.output(&format!(">{rest}\n"));
            }
        }
        self.output(&msg);
        if !errors.is_empty() {
            self.output("\x07\x07");
            self.output(&errors);
        }
    }

    // Do /why command.
    pub fn do_why(&self, args: &str) {
        let mut who = Vec::new();
        let (mut errors, mut msg) = (String::new(), String::new());
        let now = Timestamp::now();
        let mut extend = 0;

        if self.priv_level() < 50 {
            self.output("Why not?\n");
            return;
        }

        // Handle arguments.
        if self.get_who_set(args, &mut who, &mut errors, &mut msg) {
            return;
        }

        // Scan users for long idle times.
        for session in &who {
            let days = ((now - session.idle_since()) / 86400) as i32;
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
        self.output(&format!(
            concat!(
                "\n Name                              On Since{pad:extend$}  Idle  Away  User      FD  Priv\n",
                " ----                              --------{pad:extend$}  ----  ----  ----      --  ----\n"
            ),
            pad = pad,
            extend = extend
        ));

        for session in &who {
            let telnet = session.telnet();

            // Detached indicator.
            let detached = session.detached_indicator();
            self.output(detached);

            let tmp = session.name();
            self.output(tmp.column_display());
            let login_time = session.login_time();
            if (now - login_time) < 86400 {
                self.output(&login_time.date(11, 8));
            } else if (now - login_time) < 31536000 {
                self.output_char(SPACE);
                self.output(&login_time.date(4, 6));
                self.output_char(SPACE);
            } else {
                self.output(&login_time.date(4, 4));
                self.output(&login_time.date(20, 4));
            }
            let idle = ((now - session.idle_since()) / 60) as i32;
            if idle != 0 {
                let mut hours = idle / 60;
                let minutes = idle - hours * 60;
                let days = hours / 24;
                hours -= days * 24;
                if days != 0 {
                    self.output(&format!("{days:extend$}d{hours:02}:{minutes:02}  "));
                } else if hours != 0 {
                    let width = extend + 3;
                    self.output(&format!("{hours:width$}:{minutes:02}  "));
                } else {
                    let width = extend + 6;
                    self.output(&format!("{minutes:width$}  "));
                }
            } else {
                let width = extend + 8;
                self.output(&format!("{pad:width$}"));
            }
            match session.away() {
                AwayState::Here => self.output("Here  "),
                AwayState::Away => self.output("Away  "),
                AwayState::Busy => self.output("Busy  "),
                AwayState::Gone => self.output("Gone  "),
            }
            let user_name = session.user_name();
            self.output(&format!("{user_name:<8}  "));
            if let Some(telnet) = telnet {
                let fd = telnet.fd();
                self.output(&format!("{fd:2} "));
            } else {
                self.output("-- ");
            }
            let user_privilege = session.user().map(|user| user.priv_level());
            self.output(if Some(session.priv_level()) == user_privilege { " " } else { "*" });
            let privilege = session.priv_level();
            self.output(&format!("{privilege:4}\n"));
        }
        self.output(&msg);
        if !errors.is_empty() {
            self.output("\x07\x07");
            self.output(&errors);
        }
    }

    // Do /idle command.
    pub fn do_idle(&self, args: &str) {
        let mut who = Vec::new();
        let (mut errors, mut msg) = (String::new(), String::new());
        let now = Timestamp::now();
        let mut col = false;

        // Handle arguments.
        if self.get_who_set(args, &mut who, &mut errors, &mut msg) {
            return;
        }

        // Output /idle header.
        if who.len() == 1 {
            self.output(concat!("\n", " Name                              Idle\n", " ----                              ----\n"));
        } else {
            self.output(concat!(
                "\n",
                " Name                              Idle ",
                " Name                              Idle\n",
                " ----                              ---- ",
                " ----                              ----\n"
            ));
        }

        // Output data about each user.
        for session in &who {
            // Detached indicator.
            let detached = session.detached_indicator();
            self.output(detached);

            // The idle time follows the name without a space between.
            let tmp = session.name();
            self.output(tmp.column_display().as_str().trim_suffix(' '));
            let idle = ((now - session.idle_since()) / 60) as i32;
            if idle != 0 {
                let mut hours = idle / 60;
                let minutes = idle - hours * 60;
                let days = hours / 24;
                hours -= days * 24;
                if days > 9 {
                    self.output(&format!("{days:2}d{hours:02}"));
                } else if days != 0 {
                    self.output(&format!("{days}d{hours:02}h"));
                } else if hours != 0 {
                    self.output(&format!("{hours:2}:{minutes:02}"));
                } else {
                    self.output(&format!("   {minutes:2}"));
                }
            } else {
                self.output("     ");
            }
            self.output_char(if col { NEWLINE } else { SPACE });
            col = !col;
        }
        if col {
            self.output_char(NEWLINE);
        }
        self.output(&msg);
        if !errors.is_empty() {
            self.output("\x07\x07");
            self.output(&errors);
        }
    }

    // Do /what command.
    pub fn do_what(&self, args: &str) {
        let mut slist = String::new();
        parse_sendlist(args, &mut slist); // Parse names the same way as /send.

        let sendlist = Sendlist::new(self, &slist, true, false, true);
        let now = Timestamp::now();
        let mut extend = 0;

        // Check if any discussions exist.
        if DISCUSSIONS.is_empty() {
            self.output("No discussions currently exist.\n");
            return;
        }

        if !args.is_empty() && sendlist.discussions().is_empty() {
            self.output(&sendlist.errors());
            return;
        }

        // Handle arguments.
        if args.is_empty() {
            for disc in Self::discussions() {
                sendlist.add_discussion(disc);
            }
        }

        // Scan users for long idle times.
        for discussion in &sendlist.discussions() {
            let days = ((now - discussion.idle_since()) / 86400) as i32;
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
        self.output(&format!("\n Name            Users{pad:extend$}  Idle  Title\n ----            -----{pad:extend$}  ----  -----\n"));

        for discussion in &sendlist.discussions() {
            self.output_char(SPACE);
            let (members, member) = {
                let members = discussion.members();
                (members.len(), members.contains(self))
            };
            let disc = &discussion.name();
            let plus = if length(disc) > 15 { '+' } else { ' ' };
            let star = if member { '*' } else { SPACE };
            self.output(&format!("{disc:<15.15}{plus}{members:3}{star} "));
            let idle = ((now - discussion.idle_since()) / 60) as i32;
            if idle != 0 {
                let mut hours = idle / 60;
                let minutes = idle - hours * 60;
                let days = hours / 24;
                hours -= days * 24;
                if days != 0 {
                    self.output(&format!("{days:extend$}d{hours:02}:{minutes:02}  "));
                } else if hours != 0 {
                    let width = extend + 3;
                    self.output(&format!("{hours:width$}:{minutes:02}  "));
                } else {
                    let width = extend + 6;
                    self.output(&format!("{minutes:width$}  "));
                }
            } else {
                let width = extend + 8;
                self.output(&format!("{pad:width$}"));
            }
            if discussion.is_permitted(self) {
                let title = &discussion.title();
                if length(title) > 49 {
                    self.output(&format!("{title:<48.48}+\n"));
                } else {
                    self.output(&format!("{title}\n"));
                }
            } else {
                self.output("<Private>\n");
            }
        }
        if !sendlist.errors().is_empty() {
            self.output("\x07\x07");
            self.output(&sendlist.errors());
        }
    }

    // Do /date command.
    pub fn do_date(&self, _args: &str) {
        let t = Timestamp::now();

        let date = t.date(0, 0);
        self.output(&format!("{date}\n")); // Print current date and time.
    }

    // Do /signal command.
    pub fn do_signal(&self, args: &str) {
        let mut args = args;

        if match_(&mut args, "on", 2) {
            self.set_signal_public(true);
            self.set_signal_private(true);
            self.output("All signals are now on.\n");
        } else if match_(&mut args, "off", 2) {
            self.set_signal_public(false);
            self.set_signal_private(false);
            self.output("All signals are now off.\n");
        } else if match_(&mut args, "public", 2) {
            if match_(&mut args, "on", 2) {
                self.set_signal_public(true);
                self.output("Signals for public messages are now on.\n");
            } else if match_(&mut args, "off", 2) {
                self.set_signal_public(false);
                self.output("Signals for public messages are now off.\n");
            } else if !args.is_empty() {
                self.output("Usage: /signal public [on|off]\n");
            } else {
                let on = if self.signal_public() { "on" } else { "off" };
                self.output(&format!("Signals are {on} for public messages.\n"));
            }
        } else if match_(&mut args, "private", 2) {
            if match_(&mut args, "on", 2) {
                self.set_signal_private(true);
                self.output("Signals for private messages are now on.\n");
            } else if match_(&mut args, "off", 2) {
                self.set_signal_private(false);
                self.output("Signals for private messages are now off.\n");
            } else if !args.is_empty() {
                self.output("Usage: /signal private [on|off]\n");
            } else {
                let on = if self.signal_private() { "on" } else { "off" };
                self.output(&format!("Signals are {on} for private messages.\n"));
            }
        } else if !args.is_empty() {
            self.output("Usage: /signal [public|private] [on|off]\n");
        } else if self.signal_public() == self.signal_private() {
            let on = if self.signal_public() { "on" } else { "off" };
            self.output(&format!("Signals are {on} for both public and private messages.\n"));
        } else {
            let pub_on = if self.signal_public() { "on" } else { "off" };
            let priv_on = if self.signal_private() { "on" } else { "off" };
            self.output(&format!("Signals are {pub_on} for public messages and {priv_on} for private messages.\n"));
        }
    }

    // Do /send command.
    pub fn do_send(&self, args: &str) {
        let mut slist = String::new();

        if args.is_empty() {
            // Display current sendlist.
            if self.default_sendlist().is_some() {
                self.output("You are sending to ");
            } else {
                self.output("You have no default sendlist.\n");
                return;
            }
        } else if args.eq_ignore_ascii_case("off") {
            // Turn sendlist off.
            self.set_default_sendlist(None);
            self.output("Your default sendlist has been turned off.\n");
            return;
        } else {
            // Set new sendlist.
            parse_sendlist(args, &mut slist);
            let sendlist = Sendlist::new(self, &slist, false, true, true);
            if !sendlist.errors().is_empty() {
                self.output("\x07\x07");
                self.output(&sendlist.errors());
            }
            if (sendlist.sessions().is_empty() && sendlist.discussions().is_empty()) || !sendlist.errors().is_empty() {
                self.output("Your default sendlist is unchanged.\n");
                return;
            }
            self.set_default_sendlist(Some(sendlist));
            self.output("You are now sending to ");
        }
        let default_sendlist = self.default_sendlist();
        if let Some(default_sendlist) = default_sendlist {
            self.print_sendlist(&default_sendlist);
        }
        self.output(".\n");
    }

    // Print the sessions and discussions of a sendlist.
    pub fn print_sendlist(&self, sendlist: &Sendlist) {
        if !sendlist.sessions().is_empty() {
            self.print_sessions(&sendlist.sessions());
            if !sendlist.discussions().is_empty() {
                let s = if sendlist.discussions().len() == 1 { "" } else { "s" };
                self.output(&format!(" and discussion{s} "));
                self.print_discussions(&sendlist.discussions());
            }
        } else {
            self.print_discussions(&sendlist.discussions());
        }
    }

    // Do /blurb command (or blurb set on entry).
    pub fn do_blurb(&self, start: &str, entry: bool) {
        let start = start.trim_start_matches(isspace);
        if !start.is_empty() {
            let blurb = start.trim_end_matches(isspace);
            if blurb.eq_ignore_ascii_case("off") {
                if entry || self.has_blurb() {
                    self.reset_idle(REPORT_IDLE_DEFAULT);
                    self.remove_blurb();
                    if !entry {
                        self.output("Your blurb has been turned off.\n");
                    }
                } else if !entry {
                    self.output("Your blurb was already turned off.\n");
                }
            } else {
                let quoted = blurb.len() > 1 && blurb.starts_with('"') && blurb.ends_with('"');
                let bracketed = blurb.starts_with('[') && blurb.ends_with(']');
                self.reset_idle(REPORT_IDLE_DEFAULT);
                self.set_blurb(Some(Text::new(if quoted || bracketed { &blurb[1..blurb.len() - 1] } else { blurb })));
                if !entry && let Some(blurb) = self.blurb() {
                    self.output(&format!("Your blurb has been set to [{blurb}].\n"));
                }
            }
        } else if entry {
            self.reset_idle(REPORT_IDLE_DEFAULT);
            self.remove_blurb();
        } else if let Some(blurb) = self.blurb() {
            self.output(&format!("Your blurb is currently set to [{blurb}].\n"));
        } else {
            self.output("You do not currently have a blurb set.\n");
        }
    }

    // Do /here command.
    pub fn do_here(&self, args: &str) {
        self.reset_idle(REPORT_IDLE_DEFAULT);
        let args = args.trim_start_matches(SPACE);
        if !args.is_empty() {
            self.do_blurb(args, false);
        }
        self.output("You are now \"here\".\n");
        self.set_away(AwayState::Here);
        self.enqueue_others(HereNotify::new(self.name(), 0));
    }

    // Do /away command.
    pub fn do_away(&self, args: &str) {
        self.reset_idle(REPORT_IDLE_DEFAULT);
        let args = args.trim_start_matches(SPACE);
        if !args.is_empty() {
            self.do_blurb(args, false);
        }
        self.output("You are now \"away\".\n");
        self.set_away(AwayState::Away);
        self.enqueue_others(AwayNotify::new(self.name(), 0));
    }

    // Do /busy command.
    pub fn do_busy(&self, args: &str) {
        self.reset_idle(REPORT_IDLE_DEFAULT);
        let args = args.trim_start_matches(SPACE);
        if !args.is_empty() {
            self.do_blurb(args, false);
        }
        self.output("You are now \"busy\".\n");
        self.set_away(AwayState::Busy);
        self.enqueue_others(BusyNotify::new(self.name(), 0));
    }

    // Do /gone command.
    pub fn do_gone(&self, args: &str) {
        self.reset_idle(REPORT_IDLE_DEFAULT);
        let args = args.trim_start_matches(SPACE);
        if !args.is_empty() {
            self.do_blurb(args, false);
        }
        self.output("You are now \"gone\".\n");
        self.set_away(AwayState::Gone);
        self.enqueue_others(GoneNotify::new(self.name(), 0));
    }

    // Do /unidle idle time reset.
    pub fn do_unidle(&self, _args: &str) {
        if self.reset_idle(1) == 0 {
            self.output("Your idle time has been reset.\n");
        }
    }

    // Do /create command.
    pub fn do_create(&self, args: &str) {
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
            self.output("Usage: /create [public|private] <name> <title>\n");
            return;
        };
        if name.eq_ignore_ascii_case("me") {
            self.output("The keyword \"me\" is reserved.  (not created)\n");
            return;
        }
        if name.eq_ignore_ascii_case("default") {
            self.output("The keyword \"default\" is reserved.  (not created)\n");
            return;
        }
        if let Some((reserved, u)) = USER_MANAGER.find_reserved(name) {
            let a = if user == u { "your" } else { "a" };
            self.output(&format!("\"{reserved}\" is {a} reserved name. (not created)\n"));
            return;
        }
        match self.find_sendable(name, false, true, true, true) {
            (Some(session), _, _, _) => {
                let found_name = session.name_only();
                self.output(&format!("There is already someone named \"{found_name}\". (not created)\n"));
                return;
            }
            (_, _, Some(discussion), _) => {
                let found_name = &discussion.name();
                self.output(&format!("There is already a discussion named \"{found_name}\". (not created)\n"));
                return;
            }
            _ => {}
        }
        let discussion = Discussion::new(Some(self), name, args, public);
        let mut discussions = DISCUSSIONS.snapshot();
        discussions.push_back(discussion.clone());
        DISCUSSIONS.set(discussions);
        self.enqueue_others(CreateNotify::new(discussion.clone(), 0));
        let disc = &discussion.name();
        let title = &discussion.title();
        self.output(&format!("You have created discussion {disc}, \"{title}\".\n"));
    }

    // Do /destroy command.
    pub fn do_destroy(&self, args: &str) {
        let mut args = args;

        if args.is_empty() {
            self.output("Usage: /destroy <disc>[,<disc>...]\n");
            return;
        }

        // Process each discussion name, skipping empty names.
        let mut count = 0;
        while !args.is_empty() {
            let Some(name) = getword(&mut args, COMMA) else { continue };
            count += 1;

            match self.find_discussion(name, false) {
                (Some(discussion), _) => discussion.destroy(self),
                (_, matches) => match self.find_discussion(name, true) {
                    (Some(discussion), _) => discussion.destroy(self),
                    _ => self.discussion_matches(name, &matches),
                },
            }
        }

        if count == 0 {
            self.output("Usage: /destroy <disc>[,<disc>...]\n");
        }
    }

    // Do /join command.
    pub fn do_join(&self, args: &str) {
        let mut args = args;

        if args.is_empty() {
            self.output("Usage: /join <disc>[,<disc>...]\n");
            return;
        }

        // Process each discussion name, skipping empty names.
        let mut count = 0;
        while !args.is_empty() {
            let Some(name) = getword(&mut args, COMMA) else { continue };
            count += 1;

            match self.find_discussion(name, false) {
                (Some(discussion), _) => discussion.join(self),
                (_, matches) => self.discussion_matches(name, &matches),
            }
        }

        if count == 0 {
            self.output("Usage: /join <disc>[,<disc>...]\n");
        }
    }

    // Do /quit command.
    pub fn do_quit(&self, args: &str) {
        let mut args = args;

        if args.is_empty() {
            self.output("Usage: /quit <disc>[,<disc>...]\n");
            return;
        }

        // Process each discussion name, skipping empty names.
        let mut count = 0;
        while !args.is_empty() {
            let Some(name) = getword(&mut args, COMMA) else { continue };
            count += 1;

            match self.find_discussion(name, false) {
                (Some(discussion), _) => discussion.quit(self),
                (_, matches) => match self.find_discussion(name, true) {
                    (Some(discussion), _) => discussion.quit(self),
                    _ => self.discussion_matches(name, &matches),
                },
            }
        }

        if count == 0 {
            self.output("Usage: /quit <disc>[,<disc>...]\n");
        }
    }

    // Do /permit command.
    pub fn do_permit(&self, args: &str) {
        let mut args = args;

        let name = getword(&mut args, NULL).unwrap_or_default();
        if args.is_empty() {
            self.output("Usage: /permit <disc> <person>[,<person>...]\n");
            return;
        }

        match self.find_discussion(name, false) {
            (Some(discussion), _) => discussion.permit(self, args),
            (_, matches) => match self.find_discussion(name, true) {
                (Some(discussion), _) => discussion.permit(self, args),
                _ => self.discussion_matches(name, &matches),
            },
        }
    }

    // Do /depermit command.
    pub fn do_depermit(&self, args: &str) {
        let mut args = args;

        let name = getword(&mut args, NULL).unwrap_or_default();
        if args.is_empty() {
            self.output("Usage: /depermit <disc> <person>[,<person>...]\n");
            return;
        }

        match self.find_discussion(name, false) {
            (Some(discussion), _) => discussion.depermit(self, args),
            (_, matches) => match self.find_discussion(name, true) {
                (Some(discussion), _) => discussion.depermit(self, args),
                _ => self.discussion_matches(name, &matches),
            },
        }
    }

    // Do /appoint command.
    pub fn do_appoint(&self, args: &str) {
        let mut args = args;

        let name = getword(&mut args, NULL).unwrap_or_default();
        if args.is_empty() {
            self.output("Usage: /appoint <disc> <person>[,<person>...]\n");
            return;
        }

        match self.find_discussion(name, false) {
            (Some(discussion), _) => discussion.appoint(self, args),
            (_, matches) => match self.find_discussion(name, true) {
                (Some(discussion), _) => discussion.appoint(self, args),
                _ => self.discussion_matches(name, &matches),
            },
        }
    }

    // Do /unappoint command.
    pub fn do_unappoint(&self, args: &str) {
        let mut args = args;

        let name = getword(&mut args, NULL).unwrap_or_default();
        if args.is_empty() {
            self.output("Usage: /unappoint <disc> <person>[,<person>...]\n");
            return;
        }

        match self.find_discussion(name, false) {
            (Some(discussion), _) => discussion.unappoint(self, args),
            (_, matches) => match self.find_discussion(name, true) {
                (Some(discussion), _) => discussion.unappoint(self, args),
                _ => self.discussion_matches(name, &matches),
            },
        }
    }

    // Do /rename command.
    pub fn do_rename(&self, args: &str) {
        let Some(user) = self.user() else { return };
        let args = args.trim_matches(isspace);

        if args.is_empty() {
            self.output("Usage: /rename <name>\n");
            return;
        }
        if args.eq_ignore_ascii_case("me") {
            self.output("The keyword \"me\" is reserved.  (name unchanged)\n");
            return;
        }
        if args.eq_ignore_ascii_case("default") {
            self.output("The keyword \"default\" is reserved.  (name unchanged)\n");
            return;
        }
        if args.eq_ignore_ascii_case("A") {
            self.output("\"A\" is a reserved discussion name.  (name unchanged)\n");
            return;
        }
        if let Some((reserved, u)) = USER_MANAGER.find_reserved(args)
            && user != u
        {
            self.output(&format!("\"{reserved}\" is a reserved name.  (name unchanged)\n"));
            return;
        }
        match self.find_sendable(args, false, true, true, true) {
            (Some(session), _, _, _) => {
                if session != *self {
                    let found_name = session.name_only();
                    self.output(&format!("The name \"{found_name}\" is already in use.  (name unchanged)\n"));
                    return;
                }
            }
            (_, _, Some(discussion), _) => {
                let found_name = &discussion.name();
                self.output(&format!("There is already a discussion named \"{found_name}\". (name unchanged)\n"));
                return;
            }
            _ => {}
        }
        self.enqueue_others(RenameNotify::new(&self.name_only(), args, 0));
        self.output(&format!("You have changed your name to \"{args}\".\n"));
        self.set_name_and_blurb(args, self.blurb());
    }

    // Do /also command.
    pub fn do_also(&self, args: &str) {
        if args.is_empty() {
            self.output("Usage: /also <sendlist>\n");
            return;
        }

        let last_message = self.last_message();
        let Some(last_message) = last_message else {
            self.output("You have no previous message to resend.\n");
            return;
        };

        let mut slist = String::new();
        parse_sendlist(args, &mut slist);
        let sendlist = Sendlist::new(self, &slist, false, true, true);

        self.send_message(&sendlist, last_message.text());
    }

    // Do /oops command.
    pub fn do_oops(&self, args: &str) {
        let mut args = args;

        if args.is_empty() {
            self.output("Usage: /oops <sendlist> OR /oops text [<message>]\n");
        } else if match_(&mut args, "text", 0) {
            trim(&mut args);
            if !args.is_empty() {
                self.set_oops_text(args);
                self.output(&format!("Your /oops text is now \"{args}\".\n"));
            } else {
                let oops_text = self.oops_text();
                self.output(&format!("Your /oops text is currently \"{oops_text}\".\n"));
            }
        } else {
            let last_message = self.last_message();
            let Some(last_message) = last_message else {
                self.output("You have no previous message to resend.\n");
                return;
            };

            let mut slist = String::new();
            parse_sendlist(args, &mut slist);

            let sendlist = Sendlist::new(self, &slist, false, true, true);
            let oops_text = self.oops_text();
            let mut recipients = Vec::new();

            // Don't send the /oops text unless the message can be resent.
            if sendlist.expand(&mut recipients, Some(self)) == 0 {
                if !sendlist.errors().is_empty() {
                    self.output("\x07\x07");
                    self.output(&sendlist.errors());
                }
                self.output("(message not sent)\n");
                return;
            }

            self.send_message(last_message.to(), &oops_text);
            self.send_message(&sendlist, last_message.text());
            self.set_last_sendlist(Some(sendlist));
        }
    }

    // Do /help command.
    pub fn do_help(&self, args: &str) {
        let mut args = args;

        if match_(&mut args, "/who", 2) || match_(&mut args, "who", 3) || match_(&mut args, "/idle", 2) || match_(&mut args, "idle", 4) {
            self.output(concat!(
                "The /who and /idle commands are used to list users on Phoenix.  Both /who\n",
                "and /idle take identical arguments, but the output differs.  /who will give\n",
                "more information, while /idle will give a more compact presentation.\n",
                "\n",
                "Both /who and /idle will accept either categorical keywords or strings to\n",
                "match against names and discussions; all matches found are listed.  If any\n",
                "discussions are matched, all users in the discussions are listed.  The known\n",
                "categorical keywords for /who and /idle are:\n",
                "\n",
                "   here   away   attached   active     idle     privileged   all\n",
                "   busy   gone   detached   inactive   unidle   guests       everyone\n",
                "\n",
                "The categorical keywords match users in the given state.  The \"active\"\n",
                "state is special, and defined as follows:\n",
                "   \"here\", attached, idle < 1 hour; or\n",
                "   \"here\", detached, idle < 10 minutes; or\n",
                "   \"away\", attached, idle < 10 minutes.\n",
                "The keyword \"all\" is treated as \"active,attached\", while \"everyone\"\n",
                "matches all users.  \"unidle\" matches users with idle < 10 minutes.  The\n",
                "default if no arguments are given is to match \"everyone\" for now.  (When\n",
                "more people are using the system, the default will change back to \"active\".)\n",
                "Match strings and multiple categorical keywords can be piled together as\n",
                "desired.  When only a single person is printed by /who, long blurbs are\n",
                "printed in full.\n",
            ));
        } else if match_(&mut args, "/blurb", 3) || match_(&mut args, "blurb", 5) {
            self.output(concat!(
                "The /blurb command allows you to set a descriptive \"blurb\".  It is usually\n",
                "printed along with your name in most messages and notifications.  There is\n",
                "no set limit to blurb length, but out of courtesy, try to keep it short.\n",
                "Under 30 characters is a good size.  Long blurbs are normally truncated in\n",
                "/who and /idle listings, so your entire blurb may not be seen at all times.\n",
                "When only one person is printed by /who, long blurbs are printed in full.\n",
                "\n",
                "Syntax: /blurb [blurb]\n",
                "        /blurb \"blurb\"\n",
                "        /blurb blurb\n",
                "\n",
                "\"/blurb off\" turns off your blurb.  \"/blurb\" alone reports your blurb.\n",
                "\n",
                "In many cases, it is preferable to use one of the away-state commands (/here,\n",
                "/away, /busy, /gone) instead of /blurb.  All of the away-state commands will\n",
                "take blurb arguments exactly like /blurb, but will set a meaningful status\n",
                "at the same time, so their use is encouraged.  Also, every away-state command\n",
                "may be abbreviated to a single letter, while /bl is the minimum abbreviation\n",
                "for the /blurb command, since /busy abbreviates to /b.\n",
                "\n",
                "See also: /here, /away, /busy, /gone.\n",
            ));
        } else if match_(&mut args, "/here", 2) || match_(&mut args, "here", 4) {
            self.output(concat!(
                "The /here command accepts /blurb arguments to set the blurb, and then sets\n",
                "your away status to \"here\".  Even if you are already \"here\", others will\n",
                "still be notified that you are now \"here\".\n",
                "\n",
                "Being \"here\" implies that you are willing to engage in new conversations,\n",
                "and that you are reasonably likely to respond to messages quickly.\n",
                "\n",
                "If you wish to actively talk to certain people but not anyone else in general,\n",
                "then you should use /busy instead.\n",
                "\n",
                "Since people sometimes forget to set a new away status when they leave, the\n",
                "default /who target of \"active\" will only list \"here\" people if they are\n",
                "under one hour idle if attached, or if they are under ten minutes idle if\n",
                "detached.  (On the assumption they intend to return almost immediately.)\n",
                "Overly-idle \"here\" people aren't normally listed, so their away state is\n",
                "not changed due to idle time.\n",
                "\n",
                "The /here command may be abbreviated to /h.\n",
                "\n",
                "See also: /blurb, /away, /busy, /gone.\n",
            ));
        } else if match_(&mut args, "/away", 2) || match_(&mut args, "away", 4) {
            self.output(concat!(
                "The /away command accepts /blurb arguments to set the blurb, and then sets\n",
                "your away status to \"away\".  Even if you are already \"away\", others will\n",
                "still be notified you are now \"away\".\n",
                "\n",
                "Being \"away\" implies you are either gone for a brief period (maybe around\n",
                "5-10 minutes), or you are around but likely to be inattentive.  It implies\n",
                "you are not unwilling to engage in new conversations, but may well be slow\n",
                "to respond.  \"away\" is a good state to use if you're reading Usenet news\n",
                "in another window, watching TV across the room from the keyboard, or taking\n",
                "a shower.  Your blurb should reflect your present activity, ideally.\n",
                "\n",
                "If you wish to actively talk to certain people but not anyone else in general,\n",
                "then you should use /busy instead.\n",
                "\n",
                "Since people sometimes forget to set a new away status when they leave, the\n",
                "default /who target of \"active\" will only list \"away\" people if they are\n",
                "attached and under ten minutes idle.  Overly-idle \"away\" people aren't\n",
                "normally listed, so their away state is not changed due to idle time.\n",
                "\n",
                "The /away command may be abbreviated to /a.\n",
                "\n",
                "See also: /blurb, /here, /busy, /gone.\n",
            ));
        } else if match_(&mut args, "/busy", 2) || match_(&mut args, "busy", 4) {
            self.output(concat!(
                "The /busy command accepts /blurb arguments to set the blurb, and then sets\n",
                "your away status to \"busy\".  Even if you are already \"busy\", others will\n",
                "still be notified you are now \"busy\".\n",
                "\n",
                "Being \"busy\" implies you are either engaged in conversation with others\n",
                "on the system, or around but busy doing something else.  In either case,\n",
                "\"busy\" implies you would not appreciate interruptions that aren't very\n",
                "inportant, especially if they would require a reply.  Those whose messages\n",
                "are welcome would already know so.  Don't bother a person who is \"busy\"\n",
                "without having a reason to do so.  \"busy\" is a good state if you're in a\n",
                "deep conversation with someone, or if you're washing dishes, for example.\n",
                "Your blurb should reflect what you're busy with, ideally.\n",
                "\n",
                "The default /who target of \"active\" will never list \"busy\" people on the\n",
                "assumption that they do not wish to be unduly disturbed.  Idle time will not\n",
                "cause the away state to change, but if you become unidle while \"busy\" and\n",
                "at least ten minutes idle, you will get a warning message that you are still\n",
                "listed as \"busy\", in case it no longer applies and you forgot about it.\n",
                "\n",
                "The /busy command may be abbreviated to /b.\n",
                "\n",
                "See also: /blurb, /here, /away, /gone.\n",
            ));
        } else if match_(&mut args, "/gone", 2) || match_(&mut args, "gone", 4) {
            self.output(concat!(
                "The /gone command accepts /blurb arguments to set the blurb, and then sets\n",
                "your away status to \"gone\".  Even if you are already \"gone\", others will\n",
                "still be notified you are now \"gone\".\n",
                "\n",
                "Being \"gone\" implies you are gone and should not be expected to respond to\n",
                "messages at all until you return, regardless of whether you are attached or\n",
                "detached.  \"gone\" implies you are not having any conversations at all, and\n",
                "all messages received will be seen later, much like an answering machine.\n",
                "\"gone\" is a good state to use if you're asleep, off to work or class, etc.\n",
                "Your blurb should reflect where you went, ideally.  (e.g. \"/gone [-> work]\")\n",
                "\n",
                "If you wish to actively talk to certain people but not anyone else in general,\n",
                "then you should use /busy instead.\n",
                "\n",
                "The default /who target of \"active\" will never list \"gone\" people on the\n",
                "assumption that they are truly gone.  Idle time will not cause the away state\n",
                "to change, but if you send a message while \"gone\", you will be warned,\n",
                "for every message you send while \"gone\".\n",
                "\n",
                "The /gone command may be abbreviated to /g.\n",
                "\n",
                "See also: /blurb, /here, /away, /busy.\n",
            ));
        } else if match_(&mut args, "/help", 2) || match_(&mut args, "help", 4) {
            self.output(concat!(
                "The /help command is used to request helpful information about commands or\n",
                "concepts.  For example, for help on the /gone command, you can type either\n",
                "\"/help gone\" or \"/help /gone\".  If the slash form for command help is\n",
                "used, the command name may be abbreviated in the same way as the actual\n",
                "command.  Since the minimum abbreviation for /gone is /g, \"/help /g\" is\n",
                "sufficient, although \"/help g\" is not.\n",
            ));
        } else if match_(&mut args, "/send", 2) || match_(&mut args, "send", 4) {
            self.output(concat!(
                "The /send command is used to redirect your \"default sendlist\".  Simply type\n",
                "\"/send <sendlist>\" and <sendlist> becomes the new destination for any\n",
                "message which does not contain an explicit sendlist, including recognized\n",
                "smileys.  (See \"/help smileys\".)  \"/send off\" will turn off your default\n",
                "sendlist completely.  \"/send\" alone will display your current default\n",
                "sendlist without changing it.  /send may be abbreviated to /s.\n",
            ));
        } else if match_(&mut args, "/bye", 4) || match_(&mut args, "bye", 3) {
            self.output(concat!(
                "The /bye command is used to leave Phoenix completely.  If you sign off, you\n",
                "will be disconnected from the system and unable to receive messages at all.\n",
                "You may wish to consider using the /detach command instead.\n",
            ));
        } else if match_(&mut args, "/what", 3) || match_(&mut args, "what", 4) {
            self.output("The /what command is used to list currently existing discussions.\n");
        } else if match_(&mut args, "/join", 2) || match_(&mut args, "join", 4) {
            self.output("The /join command is used to join one or more discussions.\n");
        } else if match_(&mut args, "/quit", 2) || match_(&mut args, "quit", 4) {
            self.output("The /quit command is used to quit one or more discussions.\n");
        } else if match_(&mut args, "/create", 3) || match_(&mut args, "create", 6) {
            self.output("The /create command is used to create a new discussion.\n");
        } else if match_(&mut args, "/destroy", 4) || match_(&mut args, "destroy", 7) {
            self.output("The /destroy command is used to destroy one or more discussions.\n");
        } else if match_(&mut args, "/permit", 4) || match_(&mut args, "permit", 6) {
            self.output("The /permit command is used to permit one or more members to a discussion.\n");
        } else if match_(&mut args, "/depermit", 4) || match_(&mut args, "depermit", 8) {
            self.output(concat!("The /depermit command is used to depermit one or more members from a\n", "discussion.\n",));
        } else if match_(&mut args, "/appoint", 4) || match_(&mut args, "appoint", 7) {
            self.output(concat!("The /appoint command is used to appoint one or more moderators to a\n", "discussion.\n",));
        } else if match_(&mut args, "/unappoint", 10) || match_(&mut args, "unappoint", 9) {
            self.output(concat!("The /unappoint command is used to unappoint one or more moderators from a\n", "discussion.\n",));
        } else if match_(&mut args, "/rename", 7) || match_(&mut args, "rename", 6) {
            self.output(concat!(
                "The /rename command is used to change your name in the system.  There are\n",
                "currently some bugs with this, so use of /rename is presently discouraged\n",
                "until those bugs are fixed.\n",
            ));
        } else if match_(&mut args, "/clear", 3) || match_(&mut args, "clear", 5) {
            self.output(concat!(
                "The /clear command simply clears the terminal screen.\n",
                "\n",
                "Alternatively, type Escape then Control-L to clear the screen.\n",
            ));
        } else if match_(&mut args, "/unidle", 7) || match_(&mut args, "unidle", 6) {
            self.output(concat!(
                "The /unidle command simply resets your idle time as if you sent a message.\n",
                "\n",
                "Alternatively, send a line consisting of a single space only.  There is a\n",
                "slight difference in that <space><return> is silent if idle under one minute,\n",
                "while /unidle will report that the idle time was reset.  For both, if the\n",
                "idle time was at least one minute, it is reported before being reset.\n",
                "\n",
                "In general, when you become unidle, you will receive a report of the previous\n",
                "idle time if it exceeded the normal threshold of ten minutes.\n",
            ));
        } else if match_(&mut args, "/detach", 4) || match_(&mut args, "detach", 6) {
            self.output(concat!(
                "The /detach command is used to disconnect from Phoenix without signing off.\n",
                "You can still receive messages while detached, to be reviewed later.  When\n",
                "the /detach command is used, others are notified that you intentionally\n",
                "detached.  If any other event causes you to become detached (e.g. network\n",
                "failure), then others are notified that you accidentally detached.\n",
                "\n",
                "To reattach to a detached session, simply sign back on with the same account\n",
                "and name, and you will be automatically attached.  Currently, all pending\n",
                "output will be output very quickly; local scrollback is highly recommended.\n",
                "If you miss some of the detached output, do NOT press return, but disconnect\n",
                "instead locally.  When you reattach, the same output will be reviewed again.\n",
                "Output is only discarded when it has crossed the network (acknowledgements\n",
                "are used) and the user has entered an input line.\n",
            ));
        } else if match_(&mut args, "/howmany", 3) || match_(&mut args, "howmany", 7) || match_(&mut args, "how", 3) {
            self.output(concat!(
                "The /howmany command shows how many users are \"here\", \"away\", \"busy\"\n",
                "and \"gone\", how many users are attached and detached, total number of\n",
                "users signed on, and how many discussions are active.\n",
            ));
        } else if match_(&mut args, "/why", 4) || match_(&mut args, "why", 3) {
            self.output("The /why command is pretty self-explanatory. (try it!)\n");
        } else if match_(&mut args, "/date", 3) || match_(&mut args, "date", 4) {
            self.output("The /date command prints the current date and time like the date(1) command.\n");
        } else if match_(&mut args, "/signal", 3) || match_(&mut args, "signal", 6) {
            self.output(concat!(
                "The /signal command is used to control whether or not to ring the terminal\n",
                "bell when incoming messages arrive.  There are separate controls for public\n",
                "and private messages.  The default is on for both.\n",
                "\n",
                "Syntax: /signal [public|private] [on|off]\n",
            ));
        } else if match_(&mut args, "smileys", 6) {
            self.output(concat!(
                "The following are recognized smileys:\n",
                "\n",
                "   :-)   :-(   :-P   ;-)   :_)   :_(   :)   :(   :P   ;)\n",
                "\n",
                "When a message begins with one of these recognized smileys, either alone or\n",
                "followed immediately by whitespace, the smiley as assumed to be part of the\n",
                "message and sent to the default sendlist, instead of attempting to interpret\n",
                "the smiley as an explicit sendlist.  This does not attempt to special-case\n",
                "every type of smiley, but it does attempt to catch the common ones likely\n",
                "to be typed reflexively.  Only smileys containing a semicolon or colon are\n",
                "an issue here, since a smiley like \"8-)\" will already go to the default.\n",
                "\n",
                "In general, any message can be forced to be interpreted as either explicit\n",
                "or default sendlist sending by proper use of a space.  If a space leads the\n",
                "input line, it guarantees sending to the default sendlist.  If a space is\n",
                "immediately following a semicolon or colon in what would otherwise be one\n",
                "of the recognized smileys, it guarantees the explicit sendlist interpretation.\n",
                "In all cases, a single leading space in the message text will be removed\n",
                "if it is present, to allow such control over sending without changing the\n",
                "body of the message.\n",
                "\n",
                "Since this technique makes a single space alone on a line effectively the\n",
                "same as a blank line, this special case was used instead to reset idle time\n",
                "without actually sending any message.  (See \"/help unidle\".)\n",
            ));
        } else if match_(&mut args, "/set", 0) || match_(&mut args, "set", 0) {
            if match_(&mut args, "uptime", 0) {
                self.output("Server uptime is a readonly system variable and cannot be set.\n");
            } else if match_(&mut args, "idle", 0) {
                self.output(concat!(
                    "The \"/set idle\" command is used to set an arbitrary idle time.  Arguments\n",
                    "are a time specification in the format used by /who. (<d>d<hh>:<mm>)  You\n",
                    "may not make yourself idle longer than you've been signed on.  Use of this\n",
                    "command is actually discouraged.  In fact, it exists solely to discourage\n",
                    "people from using idle time as a reason not to be active on the system.\n",
                    "Idle time has no inherent value, and to hoard it is silly.  Yet this has\n",
                    "been done, if only because of the time needed to build up a high idle time.\n",
                    "This command is intended to take all the fun out of this game by eliminating\n",
                    "the challenge of accumulating a high idle time, to discourage such misuse.\n",
                ));
            } else if match_(&mut args, "time_format", 0) {
                self.output(concat!(
                    "The \"/set time_format\" command will set the current format used to display\n",
                    "times in a verbose context.\n",
                    "\n",
                    "Valid options are: terse, verbose, both, default.\n",
                ));
            } else if !args.is_empty() {
                self.output(&format!("No help available for \"/set {args}\".\n"));
            } else {
                self.output(concat!(
                    "The /set command is used to set both system variables and user variables.\n",
                    "System variables are specified with predefined keywords, and user variables\n",
                    "must be prefixed with a dollar sign.  (e.g. \"idle\" is a system variable\n",
                    "with a predefined purpose, and \"$idle\" is a user variable with no such\n",
                    "predefined purpose.)\n",
                    "\n",
                    "Known system variables:\n",
                    "\n",
                    "   uptime   idle     time_format\n",
                    "   width    height   echo\n",
                ));
            }
        } else if match_(&mut args, "/display", 2) || match_(&mut args, "display", 0) {
            if match_(&mut args, "uptime", 0) {
                self.output(concat!(
                    "The \"/display uptime\" command will display how long the server has been\n",
                    "running, and may also display how long the machine has been running.\n",
                ));
            } else if match_(&mut args, "idle", 0) {
                self.output("The \"/display idle\" command will display your idle time.\n");
            } else if match_(&mut args, "time_format", 0) {
                self.output(concat!(
                    "The \"/display time_format\" command will display the current format used to\n",
                    "display times in a verbose context.\n",
                    "\n",
                    "Valid options are: terse, verbose, both, default.\n",
                ));
            } else if !args.is_empty() {
                self.output(&format!("No help available for \"/display {args}\".\n"));
            } else {
                self.output(concat!(
                    "The /display command is used to display both system variables and user\n",
                    "variables.  System variables are specified with predefined keywords, and\n",
                    "user variables must be prefixed with a dollar sign.  (e.g. \"idle\" is a\n",
                    "system variable with a predefined purpose, and \"$idle\" is a user variable\n",
                    "with no such predefined purpose.)\n",
                    "\n",
                    "Known system variables:\n",
                    "\n",
                    "   uptime   idle     time_format\n",
                    "   width    height   echo     version\n",
                ));
            }
        } else if match_(&mut args, "/also", 3) || match_(&mut args, "also", 0) {
            self.output(concat!("The /also command is used to send a copy of the last message to another\n", "sendlist.\n",));
        } else if match_(&mut args, "/oops", 3) || match_(&mut args, "oops", 0) {
            self.output(concat!(
                "The /oops command is used to send an \"oops\" message to the (unintended)\n",
                "recipient of the last message, and to resend the last message to another\n",
                "sendlist.  The \"/oops text <message>\" form can be used to change the\n",
                "text of the \"oops\" message.\n",
            ));
        } else if !args.is_empty() {
            self.output(&format!("No help available for \"{args}\".\n"));
        } else {
            self.output(concat!(
                "Known commands:\n",
                "\n",
                "   /who     /blurb    /create    /permit     /clear     /howmany\n",
                "   /what    /here     /destroy   /depermit   /unidle    /detach\n",
                "   /why     /away     /join      /appoint    /date      /bye\n",
                "   /idle    /busy     /quit      /unappoint  /set\n",
                "   /help    /gone     /send      /rename     /signal\n",
                "\n",
                "Type \"/help <command>\" for more information about a particular command.\n",
            ));
        }
    }

    // Do <space><return> idle reset.
    pub fn do_reset(&self) {
        self.reset_idle(1);
    }

    // Do message send.
    pub fn do_message(&self, line: &str) {
        let mut sendlist = None;
        let mut send = String::new();
        let mut is_explicit = false; // Assume implicit sendlist.

        let mut last_explicit = self.last_explicit();
        let line = message_start(line, &mut send, &mut last_explicit, &mut is_explicit);
        self.set_last_explicit(last_explicit);

        // Remove trailing whitespace.  (Only a single leading space is removed,
        // by message_start().)
        let line = line.trim_end_matches(isspace);

        // Use last sendlist if none specified.
        if send.is_empty() {
            sendlist = self.last_sendlist();
            if sendlist.is_none() {
                self.output("\x07\x07You have no previous sendlist. (message not sent)\n");
                return;
            }
        }

        // Use default sendlist if indicated.
        if send.eq_ignore_ascii_case("default") {
            sendlist = self.default_sendlist();
            if sendlist.is_none() {
                self.output("\x07\x07You have no default sendlist. (message not sent)\n");
                return;
            }
        }

        let sendlist = sendlist.unwrap_or_else(|| Sendlist::new(self, &send, false, true, true));

        // Save last sendlist if explicit.
        if is_explicit {
            self.set_last_sendlist(Some(sendlist.clone()));
        }

        self.send_message(&sendlist, line);
    }

    // Send message to sendlist.
    pub fn send_message(&self, sendlist: &Sendlist, msg: &str) {
        let mut recipients = Vec::new();
        let now = Timestamp::now();
        let mut departed = String::new();

        // Remove users who have signed off, and discussions that have been
        // destroyed or that you are no longer a member of, since the sendlist
        // was created, also updating the default and last sendlists, so the
        // same departures aren't reported again.  (If no recipients remain, turn
        // off the default or last sendlist instead.)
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
                self.output("\x07\x07");
                self.output(&sendlist.errors());
                self.output(&departed);
            }
            self.output("(message not sent)\n");
            return;
        }

        if self.away() == AwayState::Gone {
            self.output("[Warning: you are listed as \"gone\".]\n");
        } else if self.away() == AwayState::Busy && (now - self.idle_since()) >= 600 {
            self.output_char(BELL);
            self.output("[Warning: you are still listed as \"busy\".]\n");
        }

        self.reset_idle(REPORT_IDLE_DEFAULT);

        self.output("(message sent to ");
        let mut first = true;
        for session in &sendlist.sessions() {
            if first {
                first = false;
            } else {
                self.output(", ");
            }
            let mut flag = false;
            self.output(&session.name());
            if session.telnet().is_none() {
                self.output(if flag { ", " } else { " (" });
                flag = true;
                self.output("detached");
            }
            if session.away() != AwayState::Here {
                self.output(if flag { ", " } else { " (" });
                flag = true;
                match session.away() {
                    AwayState::Here => {}
                    AwayState::Away => self.output("\"away\""),
                    AwayState::Busy => self.output("\"busy\""),
                    AwayState::Gone => self.output("\"gone\""),
                }
            }
            let idle = ((now - session.idle_since()) / 60) as i32;
            if idle != 0 {
                self.output(if flag { ", " } else { " (" });
                flag = true;
                self.output("idle: ");
                let mut hours = idle / 60;
                let minutes = idle - hours * 60;
                let days = hours / 24;
                hours -= days * 24;
                if days != 0 {
                    self.output(&format!("{days}d{hours:02}:{minutes:02}"));
                } else if hours != 0 {
                    self.output(&format!("{hours}:{minutes:02}"));
                } else {
                    let s = if minutes == 1 { "" } else { "s" };
                    self.output(&format!("{minutes} minute{s}"));
                }
            }
            if flag {
                self.output(")");
            }
        }

        if !sendlist.discussions().is_empty() {
            if !first {
                self.output("; ");
            }
            let s = if sendlist.discussions().len() == 1 { "" } else { "s" };
            self.output(&format!("discussion{s} "));
            self.print_discussions(&sendlist.discussions());

            for discussion in &sendlist.discussions() {
                discussion.set_idle_since(now);
            }
        }

        if count > 1 {
            self.output(&format!(".) [{count} people]\n"));
        } else if count == 1 && !sendlist.discussions().is_empty() {
            self.output(".) [1 person]\n");
        } else {
            self.output(".)\n");
        }

        if !sendlist.errors().is_empty() || !departed.is_empty() {
            self.output("\x07\x07");
            self.output(&sendlist.errors());
            self.output(&departed);
        }

        let last_message = Message::new(OutputType::PrivateMessage, self.name(), Arc::new(sendlist.clone()), msg);
        self.set_last_message(Some(last_message.clone()));
        for session in recipients {
            session.enqueue(last_message.clone());
        }
    }
}

// Fold case by the Unicode rules, as Text does when it compares.
fn fold_case(s: &str) -> Vec<char> {
    UniCase::new(s).to_folded_case().chars().collect()
}

// Returns position of a match within a name or 0 if not found.  (Case is
// folded first, so the position is in the folded name; only the first
// position and "not found" mean anything to the caller.)
pub fn match_name(name: &str, sendlist: &str) -> usize {
    let name = fold_case(name);
    let sendlist = fold_case(sendlist);

    if name.is_empty() || sendlist.is_empty() {
        return 0;
    }
    for start in 0..name.len() {
        let (mut p, mut q) = (start, 0);
        while p < name.len() && q < sendlist.len() {
            // Let an unquoted underscore match a space or an underscore.
            if !(sendlist[q] == UNQUOTED_UNDERSCORE && (name[p] == SPACE || name[p] == UNDERSCORE)) && name[p] != sendlist[q] {
                break;
            }
            p += 1;
            q += 1;
        }
        if q == sendlist.len() {
            return start + 1;
        }
    }
    0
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
    assert_send_sync_static::<LoginState>();
    assert_send_sync_static::<Session>();
    assert_send_sync_static::<SessionInner>();
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_match_name() {
        assert_eq!(match_name("Alice", "alice"), 1);
        assert_eq!(match_name("Alice", "LIC"), 2);
        assert_eq!(match_name("Alice", "bob"), 0);
        assert_eq!(match_name("Alice", ""), 0);
        assert_eq!(match_name("Some One", "some\u{80}one"), 1);
        assert_eq!(match_name("Some_One", "e\u{80}o"), 4);
        assert_eq!(match_name("SomeOne", "some\u{80}one"), 0);

        // Case is folded by the Unicode rules.
        assert_eq!(match_name("\u{c9}cole", "\u{e9}co"), 1);
        assert_eq!(match_name("\u{e9}cole", "\u{c9}COLE"), 1);
        assert_eq!(match_name("\u{c9}cole", "COLE"), 2);
        assert_eq!(match_name("Stra\u{df}e", "strass"), 1);
        assert_eq!(match_name("STRASSE", "stra\u{df}"), 1);
        assert_eq!(match_name("\u{c9}cole", "ecole"), 0);
    }

    fn start(line: &str) -> (String, String, String, bool) {
        let (mut sendlist, mut last_explicit, mut is_explicit) = (String::new(), Text::from("unchanged"), false);
        let text = message_start(line, &mut sendlist, &mut last_explicit, &mut is_explicit);
        (text.to_string(), sendlist, last_explicit.to_string(), is_explicit)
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
