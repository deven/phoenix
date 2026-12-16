// -*- Rust -*-
//
// Login class interface and implementation.
//
// Copyright 1992-2026 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

use crate::atomic::{AtomicAbortHandleOption, AtomicLoginState, AtomicTelnetOption, AtomicText, AtomicUserOption, AtomicVector};
use crate::constants::*;
use crate::outbuf::OutputBuffer;
use crate::output::*;
use crate::outstr::OutputStream;
use crate::phoenix::{SERVER, match_, trim};
use crate::server::Server;
use crate::session::Session;
use crate::telnet::{TELNET_ENABLED, Telnet};
use crate::text::Text;
use crate::timestamp::Timestamp;
use crate::user::{USER_MANAGER, User, verify_password};
use parking_lot::{Mutex, MutexGuard};
use std::collections::VecDeque;
use std::fmt;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::Duration;
use tokio::time::sleep;

// Login states, which select the function to process an input line.
repr_u8_enum! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
    pub enum LoginState {
        PreLogin = 0,
        AwaitingLogin = 1,
        AwaitingPassword = 2,
        AwaitingName = 3,
        AwaitingBlurb = 4,
        AwaitingTransferConfirmation = 5,
    }
    default = PreLogin
}

static LOGINS: LazyLock<AtomicVector<Login>> = LazyLock::new(AtomicVector::empty); // List of logins in progress.

// Login handle.  (This is cheap to clone; all clones refer to the same login.)
//
// A login is the conversation with a new connection before it has a session: the login, password, name and blurb
// prompts.  It ends by creating a session, by attaching the connection to an existing session, or by closing the
// connection.  (This is not specific to the protocol of the connection.)
#[derive(Clone)]
pub struct Login(pub Arc<LoginInner>);

// A login handle is formatted for debugging as a one-line summary, like the session and telnet handles.
impl fmt::Debug for Login {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let state = self.login_state();
        match self.telnet() {
            Some(telnet) => {
                let fd = telnet.fd();
                write!(f, "Login({state:?}, fd {fd})")
            }
            None => write!(f, "Login({state:?}, closed)"),
        }
    }
}

// Logins are compared by identity.
impl PartialEq for Login {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for Login {}

// Data about a particular login.
#[derive(Debug)]
pub struct LoginInner {
    pub server: Server,                         // server this login belongs to
    pub user: AtomicUserOption,                 // user for the login entered, if any
    pub telnet: AtomicTelnetOption,             // telnet connection for this login
    pub login_state: AtomicLoginState,          // login state, for input processor
    pub lines: Mutex<VecDeque<String>>,         // unprocessed input lines
    pub output_buffer: Mutex<OutputBuffer>,     // temporary output buffer
    pub pending: OutputStream,                  // pending output stream
    pub created: Timestamp,                     // time connected
    pub login_timeout: AtomicAbortHandleOption, // login timeout task
    pub attempts: AtomicI32,                    // login attempts
    pub name: AtomicText,                       // name entered
}

impl Login {
    pub const MAX_LOGIN_ATTEMPTS: i32 = 3; // maximum login attempts allowed
    pub const LOGIN_TIMEOUT_TIME: Duration = Duration::from_secs(60); // login timeout

    // constructor
    pub fn new(server: &Server, t: &Telnet) -> Self {
        let login = Login(Arc::new(LoginInner {
            server: server.clone(),
            user: AtomicUserOption::new(None),
            telnet: AtomicTelnetOption::new(Some(t.clone())),         // Save Telnet pointer.
            login_state: AtomicLoginState::new(LoginState::PreLogin), // No input function.
            lines: Mutex::new(VecDeque::new()),                       // No pending input lines.
            output_buffer: Mutex::new(OutputBuffer::new()),
            pending: OutputStream::new(),
            created: Timestamp::now(),
            login_timeout: AtomicAbortHandleOption::new(None),
            attempts: AtomicI32::new(0), // No login attempts yet.
            name: AtomicText::new(Text::default()),
        }));

        // Add login to list.
        LOGINS.push_back(login.clone());

        login
    }

    // Get a copy of the list of logins in progress.
    pub fn logins() -> Vec<Login> {
        LOGINS.snapshot().into_iter().collect()
    }

    // Get the server this login belongs to.
    pub fn server(&self) -> Server {
        self.0.server.clone()
    }

    // Get the user for the login entered, if any.
    pub fn user(&self) -> Option<User> {
        self.0.user.snapshot()
    }

    pub fn set_user(&self, value: Option<User>) {
        self.0.user.set(value);
    }

    // Get the telnet connection for this login, if it still has one.
    pub fn telnet(&self) -> Option<Telnet> {
        self.0.telnet.snapshot()
    }

    pub fn set_telnet(&self, value: Option<Telnet>) {
        self.0.telnet.set(value);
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

    // Get the time connected.
    pub fn created(&self) -> Timestamp {
        self.0.created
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

    // Get the name entered.
    pub fn name(&self) -> Text {
        self.0.name.snapshot()
    }

    // Save the name entered.
    pub fn set_name(&self, value: impl AsRef<str>) {
        self.0.name.set(Text::new(value.as_ref()));
    }

    // Is the login timeout running?
    pub fn has_login_timeout(&self) -> bool {
        self.0.login_timeout.is_some()
    }

    // Reset login timeout.
    pub fn reset_login_timeout(&self) {
        // Cancel the existing login timeout, if any.
        let login_timeout = self.0.login_timeout.swap(None);
        if let Some(login_timeout) = login_timeout {
            login_timeout.abort();
        }

        // The login reference is weak, since the login refers to its login timeout task; if the login is gone, there
        // is nothing to do.
        let login = Arc::downgrade(&self.0);
        let server = self.server();
        let handle = tokio::spawn(async move {
            sleep(Self::LOGIN_TIMEOUT_TIME).await;

            let _server = SERVER.lock().await;
            let id = tokio::task::id();
            if let Some(login) = login.upgrade().map(Login)
                && login.0.login_timeout.borrow().as_ref().is_some_and(|handle| handle.id() == id)
                && let Some(telnet) = login.telnet()
            {
                telnet.output("\nLogin timed out!\n");
                telnet.close(true);
            }
            server.notify();
        });

        self.0.login_timeout.set(Some(handle.abort_handle()));
    }

    // Login sequence is finished.
    pub fn login_sequence_finished(&self) {
        if let Some(telnet) = self.telnet() {
            telnet.set_close_on_eof(false);
        }
        let login_timeout = self.0.login_timeout.swap(None);
        if let Some(login_timeout) = login_timeout {
            login_timeout.abort();
        }
    }

    // Close login.
    pub fn close(&self, drain: bool) {
        LOGINS.remove(self);

        // Cancel login timeout, if any.
        let login_timeout = self.0.login_timeout.swap(None);
        if let Some(login_timeout) = login_timeout {
            login_timeout.abort();
        }

        // Close connection if attached.
        let telnet = self.telnet();
        self.set_telnet(None);
        if let Some(t) = telnet {
            t.close(drain);
        }

        // Disassociate from user.
        self.set_user(None);

        // Release pending output.
        self.0.pending.reset();
    }

    // Detach login from specified telnet connection.  (There is nothing to keep, so the login is closed.)
    pub fn detach(&self, _t: &Telnet, _intentional: bool) {
        self.close(true);
    }

    // Initialize input function to Login.
    pub async fn init_input_function(&self) {
        self.switch_login_state(LoginState::AwaitingLogin, Some("login: ")).await;
    }

    // Set login state and prompt.
    pub async fn switch_login_state(&self, state: LoginState, prompt: Option<&str>) {
        self.set_login_state(state);

        if let Some(prompt) = prompt
            && let Some(telnet) = self.telnet()
        {
            telnet.editor().show_prompt(prompt);
        }

        // Process any pending lines.
        self.process_pending_lines().await;
    }

    // Process lines as long as we still have a state which takes input and the login is still connected.
    pub async fn process_pending_lines(&self) {
        while self.login_state() != LoginState::PreLogin && self.telnet().is_some() {
            let Some(line) = self.lines().pop_front() else { break };
            // (The input line processors call this function in turn, so the future is boxed.)
            Box::pin(self.dispatch_input(&line)).await;
        }
    }

    // Process an input line.
    pub async fn handle_input(&self, line: &str) {
        self.0.pending.dequeue(); // Dequeue all acknowledged output.
        self.dispatch_input(line).await;
    }

    // Call the input line processor for the current login state.
    pub async fn dispatch_input(&self, line: &str) {
        match self.login_state() {
            LoginState::PreLogin => {
                // Not ready for input yet, save input line for later.
                self.save_input_line(line);
                return;
            }
            LoginState::AwaitingLogin => self.handle_login_input(line).await,
            LoginState::AwaitingPassword => self.handle_password_input(line).await,
            LoginState::AwaitingName => self.handle_name_input(line).await,
            LoginState::AwaitingBlurb => self.handle_blurb_input(line).await,
            LoginState::AwaitingTransferConfirmation => self.handle_transfer_input(line).await,
        }
        self.enqueue_output(); // Enqueue output buffer (if any).
    }

    // Save input line.
    pub fn save_input_line(&self, line: &str) {
        self.lines().push_back(line.to_string());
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

    // Enqueue output buffer.
    pub fn enqueue_output(&self) {
        let buf = self.output_buffer().get_data();
        if let Some(buf) = buf {
            self.0.pending.enqueue(self.telnet().as_ref(), TextOutput::new(buf).into());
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
    pub async fn handle_login_input(&self, input: &str) {
        let Some(telnet) = self.telnet() else { return };
        let mut line = input;

        if match_(&mut line, "/bye", 4) {
            self.close(true); // Close login.
            return;
        }

        if !line.is_empty() {
            USER_MANAGER.update_all(); // Update user accounts.
            self.set_user(USER_MANAGER.get_user(line));
        } else {
            telnet.editor().show_prompt("login: ");
            return;
        }

        if self.user().is_none_or(|user| user.password().is_some_and(|password| !password.is_empty())) {
            // Warn if echo can't be turned off.
            if telnet.echo_option() == 0 {
                telnet.output("\n\x07Sorry, password probably WILL echo.\n\n");
            } else if telnet.echo_option() != TELNET_ENABLED {
                telnet.output("\nWarning: password may echo.\n\n");
            }

            telnet.editor().set_do_echo(false); // Disable echoing.
            self.switch_login_state(LoginState::AwaitingPassword, Some("Password: ")).await; // Password prompt.
        } else {
            // No password required. (guest account)
            self.print_reserved_names();
            self.switch_login_state(LoginState::AwaitingName, Some("Enter name: ")).await; // Name prompt.
        }
    }

    // Process password prompt response.
    pub async fn handle_password_input(&self, line: &str) {
        let Some(telnet) = self.telnet() else { return };

        telnet.output_char(NEWLINE); // Send newline.
        telnet.editor().set_do_echo(true); // Enable echoing.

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

            self.switch_login_state(LoginState::AwaitingLogin, Some("login: ")).await; // Login prompt.
            self.set_user(None);
            return;
        }

        self.print_reserved_names();
        self.switch_login_state(LoginState::AwaitingName, Some("Enter name: ")).await; // Name prompt.
    }

    // Check name availability.
    pub async fn check_name_availability(&self, name: &str, double_check: bool, transferring: bool) -> bool {
        let (Some(user), Some(telnet)) = (self.user(), self.telnet()) else { return false };

        if name.eq_ignore_ascii_case("me") {
            self.output("The keyword \"me\" is reserved.  Choose another name.\n");
            self.switch_login_state(LoginState::AwaitingName, Some("Enter name: ")).await; // Name prompt.
            return false;
        }

        if name.eq_ignore_ascii_case("default") {
            self.output("The keyword \"default\" is reserved.  Choose another name.\n");
            self.switch_login_state(LoginState::AwaitingName, Some("Enter name: ")).await; // Name prompt.
            return false;
        }

        if name.eq_ignore_ascii_case("A") {
            self.output("\"A\" is a reserved discussion name.  Choose another name.\n");
            self.switch_login_state(LoginState::AwaitingName, Some("Enter name: ")).await; // Name prompt.
            return false;
        }

        if let Some((reserved, u)) = USER_MANAGER.find_reserved(name)
            && user != u
        {
            let now = if double_check { " now" } else { "" };
            telnet.output(&format!("\"{reserved}\" is{now} a reserved name.  Choose another.\n"));
            self.switch_login_state(LoginState::AwaitingName, Some("Enter name: ")).await; // Name prompt.
            return false;
        }

        match Session::find_sendable_for(None, name, false, true, true, true) {
            (Some(session), _, _, _) => {
                if session.user().is_some_and(|u| u == user) && user.priv_level() > 0 {
                    if session.telnet().is_some() {
                        if transferring {
                            telnet.output("Transferring active session...\n");
                            self.login_sequence_finished();
                            telnet.set_login(None);
                            session.transfer(&telnet);
                            self.set_telnet(None);
                            self.close(true);
                        } else {
                            let now = if double_check { " now" } else { "" };
                            telnet.output(&format!("You are{now} attached elsewhere under that name.\n"));
                            self.switch_login_state(LoginState::AwaitingTransferConfirmation, Some("Transfer active session? [no] ")).await;
                        }
                    } else {
                        telnet.output("Attaching to detached session...\n");
                        self.login_sequence_finished();
                        telnet.set_login(None);
                        session.attach(&telnet);
                        self.set_telnet(None);
                        self.close(true);
                    }
                } else {
                    let found_name = session.name_only();
                    let already = if double_check { "now" } else { "already" };
                    telnet.output(&format!("The name \"{found_name}\" is {already} in use.  Choose another.\n"));
                    self.switch_login_state(LoginState::AwaitingName, Some("Enter name: ")).await;
                }

                false
            }
            (_, _, Some(discussion), _) => {
                let already = if double_check { "now" } else { "already" };
                let found_name = &discussion.name();
                self.output(&format!("There is {already} a discussion named \"{found_name}\".  Choose another name.\n"));
                self.switch_login_state(LoginState::AwaitingName, Some("Enter name: ")).await;

                false
            }
            _ => true,
        }
    }

    // Process name prompt response.
    pub async fn handle_name_input(&self, line: &str) {
        let (Some(user), Some(telnet)) = (self.user(), self.telnet()) else { return };
        let mut line = line;

        trim(&mut line);
        if line.is_empty() {
            // blank line
            let reserved = user.reserved().front().cloned();
            if let Some(reserved) = reserved {
                self.set_name(reserved);
            } else {
                telnet.editor().show_prompt("Enter name: ");
                return;
            }
        } else {
            self.set_name(line); // Save user's name.
        }

        if self.check_name_availability(&self.name(), false, false).await {
            self.switch_login_state(LoginState::AwaitingBlurb, Some("Enter blurb: ")).await;
        }
    }

    // Process transfer prompt response.
    pub async fn handle_transfer_input(&self, input: &str) {
        let Some(telnet) = self.telnet() else { return };
        let mut line = input;

        if !match_(&mut line, "yes", 1) {
            telnet.output("Session not transferred.\n");
            self.switch_login_state(LoginState::AwaitingName, Some("Enter name: ")).await;
            return;
        }

        if self.check_name_availability(&self.name(), true, true).await {
            telnet.output("(That session is now gone.)\n");
            self.switch_login_state(LoginState::AwaitingBlurb, Some("Enter blurb: ")).await;
        }
    }

    // Process blurb prompt response.
    pub async fn handle_blurb_input(&self, input: &str) {
        let (Some(user), Some(telnet)) = (self.user(), self.telnet()) else { return };
        let mut line = input.to_string();

        if !self.check_name_availability(&self.name(), true, false).await {
            return;
        }
        if line.is_empty()
            && let Some(blurb) = user.blurb()
            && !blurb.is_empty()
        {
            line = blurb.to_string();
        }

        // The login sequence is finished: create the session, which takes over the connection from this login.
        self.login_sequence_finished();
        let session = Session::new(self, &user, &telnet);
        let lines = std::mem::take(&mut *self.lines());
        telnet.set_login(None);
        telnet.set_session(Some(session.clone()));
        self.set_telnet(None);
        self.close(true);

        session.sign_on(&line, lines).await;
    }
}

const fn assert_send_sync_static<T: Send + Sync + 'static>() {}
const _: () = {
    assert_send_sync_static::<LoginState>();
    assert_send_sync_static::<Login>();
    assert_send_sync_static::<LoginInner>();
};
