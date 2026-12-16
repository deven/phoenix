// -*- Rust -*-
//
// Login class interface and implementation.
//
// Copyright 1992-2026 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

use crate::atomic::{AtomicAbortHandleOption, AtomicEditorOption, AtomicLoginState, AtomicText, AtomicUserOption, AtomicVector};
use crate::constants::*;
use crate::editor::{EchoControl, Editor};
use crate::outbuf::OutputBuffer;
use crate::output::*;
use crate::outstr::OutputStream;
use crate::phoenix::{SERVER, match_, trim};
use crate::server::Server;
use crate::session::{Session, SessionMsg};
use crate::terminal::Terminal;
use crate::text::Text;
use crate::timestamp::Timestamp;
use crate::user::{USER_MANAGER, User};
use parking_lot::{Mutex, MutexGuard};
use std::fmt;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::Duration;
use tokio::time::sleep;

// Login states, which select the function to process an input line.
repr_u8_enum! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
    pub enum LoginState {
        AwaitingLogin = 0,
        AwaitingPassword = 1,
        AwaitingName = 2,
        AwaitingBlurb = 3,
        AwaitingTransferConfirmation = 4,
    }
    default = AwaitingLogin
}

static LOGINS: LazyLock<AtomicVector<Login>> = LazyLock::new(AtomicVector::empty); // List of logins in progress.

// Login handle.  (This is cheap to clone; all clones refer to the same login.)
//
// A login is the conversation with a new connection before it has a session: the login, password, name and blurb
// prompts.  It ends by creating a session, by attaching the connection to an existing session, or by closing the
// connection.  (This is not specific to the protocol of the connection.)
#[derive(Clone)]
pub struct Login(pub Arc<LoginInner>);

// A login handle is formatted for debugging as a one-line summary, like the session and editor handles.
impl fmt::Debug for Login {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let state = self.login_state();
        match self.editor() {
            Some(editor) => {
                let fd = editor.fd();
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
    pub editor: AtomicEditorOption,             // editor of the connection for this login
    pub login_state: AtomicLoginState,          // login state, for input processor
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
    pub fn new(server: &Server, t: &Editor) -> Self {
        let login = Login(Arc::new(LoginInner {
            server: server.clone(),
            user: AtomicUserOption::new(None),
            editor: AtomicEditorOption::new(Some(t.clone())), // Save Editor handle.
            login_state: AtomicLoginState::new(LoginState::AwaitingLogin),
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

    // Remove a finished login from the list.  (The server's task does this.  Logins are added by it too, when it accepts
    // a connection.)
    pub fn remove(login: &Login) {
        LOGINS.remove(login);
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

    // Get the editor of the connection for this login, if it still has one.
    pub fn editor(&self) -> Option<Editor> {
        self.0.editor.snapshot()
    }

    pub fn set_editor(&self, value: Option<Editor>) {
        self.0.editor.set(value);
    }

    pub fn login_state(&self) -> LoginState {
        self.0.login_state.get()
    }

    pub fn set_login_state(&self, value: LoginState) {
        self.0.login_state.set(value);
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
                && let Some(editor) = login.editor()
            {
                editor.display("\nLogin timed out!\n");
                editor.close(true);
            }
            server.notify();
        });

        self.0.login_timeout.set(Some(handle.abort_handle()));
    }

    // Login sequence is finished.
    pub fn login_sequence_finished(&self) {
        if let Some(editor) = self.editor() {
            editor.set_close_on_eof(false);
        }
        let login_timeout = self.0.login_timeout.swap(None);
        if let Some(login_timeout) = login_timeout {
            login_timeout.abort();
        }
    }

    // Close login.
    //
    // If this is done by an input line of the login itself, its terminal is given: the connection is then closed when
    // the response to that line has been displayed, not at once.
    pub fn close(&self, drain: bool, terminal: Option<&mut Terminal>) {
        self.server().login_closed(self);

        // Cancel login timeout, if any.
        let login_timeout = self.0.login_timeout.swap(None);
        if let Some(login_timeout) = login_timeout {
            login_timeout.abort();
        }

        // Close connection if attached.
        let editor = self.editor();
        self.set_editor(None);
        match (editor, terminal) {
            (Some(_), Some(terminal)) => terminal.close(drain),
            (Some(t), None) => t.close(drain),
            (None, _) => {}
        }

        // Disassociate from user.
        self.set_user(None);

        // Release pending output.
        self.0.pending.reset();
    }

    // Detach login from the editor of a connection.  (There is nothing to keep, so the login is closed.)
    pub fn detach(&self, _t: &Editor, _intentional: bool) {
        self.close(true, None);
    }

    // Start the login sequence.  The connection holds its terminal until it is ready for a login, and then passes it on;
    // the terminal goes to the editor with the login prompt.
    pub fn start(&self, mut terminal: Terminal) {
        self.switch_login_state(&mut terminal, LoginState::AwaitingLogin, "login: ");
        if let Some(editor) = self.editor() {
            editor.send_terminal(terminal);
        }
    }

    // Set login state and prompt.
    pub fn switch_login_state(&self, terminal: &mut Terminal, state: LoginState, prompt: &str) {
        self.set_login_state(state);
        terminal.set_prompt(prompt);
    }

    // Process an input line, as an event of its own.  The terminal then goes home with the response, unless the login
    // is finished: the session which it created or attached its connection to takes the terminal.
    pub fn input_line(&self, editor: &Editor, mut terminal: Terminal) {
        let login = self.clone();
        let editor = editor.clone();
        tokio::spawn(async move {
            let _server = SERVER.lock().await;
            login.handle_input(&mut terminal).await;
            match editor.session() {
                Some(session) => session.send(SessionMsg::Attach(terminal, editor)),
                None => terminal.release(),
            }
            login.server().notify();
        });
    }

    // Call the input line processor for the current login state.  (The response isn't recorded; a login has no
    // history.)
    pub async fn handle_input(&self, terminal: &mut Terminal) {
        self.0.pending.dequeue(); // Dequeue all acknowledged output.

        let line = terminal.take_line();
        match self.login_state() {
            LoginState::AwaitingLogin => self.handle_login_input(terminal, &line).await,
            LoginState::AwaitingPassword => self.handle_password_input(terminal, &line).await,
            LoginState::AwaitingName => self.handle_name_input(terminal, &line).await,
            LoginState::AwaitingBlurb => self.handle_blurb_input(terminal, &line).await,
            LoginState::AwaitingTransferConfirmation => self.handle_transfer_input(terminal, &line).await,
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

    // Enqueue output buffer.
    pub fn enqueue_output(&self) {
        let buf = self.output_buffer().get_data();
        if let Some(buf) = buf {
            self.0.pending.enqueue(self.editor().as_ref(), TextOutput::new(buf).into());
        }
    }

    // Output acknowledgement.
    pub fn acknowledge_output(&self, count: usize) {
        for _ in 0..count {
            self.0.pending.acknowledge();
        }
    }

    // Print user's reserved names.
    pub fn print_reserved_names(&self, terminal: &mut Terminal) {
        let (Some(user), Some(_editor)) = (self.user(), self.editor()) else { return };
        let reserved = user.reserved();

        let mut reserved = reserved.iter();
        if let Some(name) = reserved.next() {
            terminal.output(&format!("\nYour default (reserved) name is \"{name}\".\n"));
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
                terminal.output(&other);
            }
        }

        terminal.output_char(NEWLINE);
    }

    // Process login prompt response.
    pub async fn handle_login_input(&self, terminal: &mut Terminal, input: &str) {
        let Some(editor) = self.editor() else { return };
        let mut line = input;

        if match_(&mut line, "/bye", 4) {
            self.close(true, Some(terminal)); // Close login.
            return;
        }

        if !line.is_empty() {
            USER_MANAGER.update_all().await; // Update user accounts.
            self.set_user(USER_MANAGER.get_user(line));
        } else {
            terminal.set_prompt("login: ");
            return;
        }

        if self.user().is_none_or(|user| user.password().is_some_and(|password| !password.is_empty())) {
            // Warn if echo can't be turned off.
            if editor.echo_control() == EchoControl::None {
                terminal.output("\n\x07Sorry, password probably WILL echo.\n\n");
            } else if editor.echo_control() != EchoControl::Full {
                terminal.output("\nWarning: password may echo.\n\n");
            }

            terminal.set_echo(false); // Disable echoing.
            self.switch_login_state(terminal, LoginState::AwaitingPassword, "Password: "); // Password prompt.
        } else {
            // No password required. (guest account)
            self.print_reserved_names(terminal);
            self.switch_login_state(terminal, LoginState::AwaitingName, "Enter name: "); // Name prompt.
        }
    }

    // Process password prompt response.
    pub async fn handle_password_input(&self, terminal: &mut Terminal, line: &str) {
        let Some(_editor) = self.editor() else { return };

        terminal.output_char(NEWLINE); // Send newline.
        terminal.set_echo(true); // Enable echoing.

        USER_MANAGER.update_all().await; // Update user accounts.

        // Look up account again, in case it was changed or removed.
        if let Some(user) = self.user() {
            self.set_user(USER_MANAGER.get_user(&user.username()));
        }

        // Check against encrypted password.
        let correct = match self.user() {
            Some(user) => USER_MANAGER.check_password(line, &user.password().unwrap_or_default()).await,
            None => false,
        };
        if !correct {
            terminal.output("Login incorrect.\n");
            let attempts = self.increment_attempts();
            if attempts >= Self::MAX_LOGIN_ATTEMPTS {
                self.close(true, Some(terminal));
                return;
            }

            self.switch_login_state(terminal, LoginState::AwaitingLogin, "login: "); // Login prompt.
            self.set_user(None);
            return;
        }

        self.print_reserved_names(terminal);
        self.switch_login_state(terminal, LoginState::AwaitingName, "Enter name: "); // Name prompt.
    }

    // Check name availability.
    pub async fn check_name_availability(&self, terminal: &mut Terminal, name: &str, double_check: bool, transferring: bool) -> bool {
        let (Some(user), Some(editor)) = (self.user(), self.editor()) else { return false };

        if name.eq_ignore_ascii_case("me") {
            terminal.output("The keyword \"me\" is reserved.  Choose another name.\n");
            self.switch_login_state(terminal, LoginState::AwaitingName, "Enter name: "); // Name prompt.
            return false;
        }

        if name.eq_ignore_ascii_case("default") {
            terminal.output("The keyword \"default\" is reserved.  Choose another name.\n");
            self.switch_login_state(terminal, LoginState::AwaitingName, "Enter name: "); // Name prompt.
            return false;
        }

        if name.eq_ignore_ascii_case("A") {
            terminal.output("\"A\" is a reserved discussion name.  Choose another name.\n");
            self.switch_login_state(terminal, LoginState::AwaitingName, "Enter name: "); // Name prompt.
            return false;
        }

        USER_MANAGER.update_all().await; // Update user accounts.
        if let Some((reserved, u)) = USER_MANAGER.find_reserved(name)
            && user != u
        {
            let now = if double_check { " now" } else { "" };
            terminal.output(&format!("\"{reserved}\" is{now} a reserved name.  Choose another.\n"));
            self.switch_login_state(terminal, LoginState::AwaitingName, "Enter name: "); // Name prompt.
            return false;
        }

        match Session::find_sendable_for(None, name, false, true, true, true) {
            (Some(session), _, _, _) => {
                if session.user().is_some_and(|u| u == user) && user.priv_level() > 0 {
                    if session.editor().is_some() {
                        if transferring {
                            terminal.output("Transferring active session...\n");
                            self.login_sequence_finished();
                            editor.set_login(None);
                            session.transfer(&editor);
                            self.set_editor(None);
                            self.close(true, None);
                            terminal.set_prompt(""); // The terminal goes on with the session, which has no prompt.
                        } else {
                            let now = if double_check { " now" } else { "" };
                            terminal.output(&format!("You are{now} attached elsewhere under that name.\n"));
                            self.switch_login_state(terminal, LoginState::AwaitingTransferConfirmation, "Transfer active session? [no] ");
                        }
                    } else {
                        terminal.output("Attaching to detached session...\n");
                        self.login_sequence_finished();
                        editor.set_login(None);
                        session.attach(&editor);
                        self.set_editor(None);
                        self.close(true, None);
                        terminal.set_prompt(""); // The terminal goes on with the session, which has no prompt.
                    }
                } else {
                    let found_name = session.name_only();
                    let already = if double_check { "now" } else { "already" };
                    terminal.output(&format!("The name \"{found_name}\" is {already} in use.  Choose another.\n"));
                    self.switch_login_state(terminal, LoginState::AwaitingName, "Enter name: ");
                }

                false
            }
            (_, _, Some(discussion), _) => {
                let already = if double_check { "now" } else { "already" };
                let found_name = &discussion.name();
                terminal.output(&format!("There is {already} a discussion named \"{found_name}\".  Choose another name.\n"));
                self.switch_login_state(terminal, LoginState::AwaitingName, "Enter name: ");

                false
            }
            _ => true,
        }
    }

    // Process name prompt response.
    pub async fn handle_name_input(&self, terminal: &mut Terminal, line: &str) {
        let (Some(user), Some(_editor)) = (self.user(), self.editor()) else { return };
        let mut line = line;

        trim(&mut line);
        if line.is_empty() {
            // blank line
            let reserved = user.reserved().front().cloned();
            if let Some(reserved) = reserved {
                self.set_name(reserved);
            } else {
                terminal.set_prompt("Enter name: ");
                return;
            }
        } else {
            self.set_name(line); // Save user's name.
        }

        if self.check_name_availability(terminal, &self.name(), false, false).await {
            self.switch_login_state(terminal, LoginState::AwaitingBlurb, "Enter blurb: ");
        }
    }

    // Process transfer prompt response.
    pub async fn handle_transfer_input(&self, terminal: &mut Terminal, input: &str) {
        let Some(_editor) = self.editor() else { return };
        let mut line = input;

        if !match_(&mut line, "yes", 1) {
            terminal.output("Session not transferred.\n");
            self.switch_login_state(terminal, LoginState::AwaitingName, "Enter name: ");
            return;
        }

        if self.check_name_availability(terminal, &self.name(), true, true).await {
            terminal.output("(That session is now gone.)\n");
            self.switch_login_state(terminal, LoginState::AwaitingBlurb, "Enter blurb: ");
        }
    }

    // Process blurb prompt response.
    pub async fn handle_blurb_input(&self, terminal: &mut Terminal, input: &str) {
        let (Some(user), Some(editor)) = (self.user(), self.editor()) else { return };
        let mut line = input.to_string();

        if line.is_empty()
            && let Some(blurb) = user.blurb()
            && !blurb.is_empty()
        {
            line = blurb.to_string();
        }

        // Create the session, and sign it on.  If someone else gets the name first, check it again, to say who has it.
        let session = loop {
            if !self.check_name_availability(terminal, &self.name(), true, false).await {
                return;
            }
            let session = Session::new(self, &user, &editor);
            session.do_blurb(terminal, &line, true).await;
            if self.server().enter(&session).await {
                break session;
            }
            session.send(SessionMsg::Closed);
        };

        // The login sequence is finished: the session takes over the connection from this login.
        self.login_sequence_finished();
        editor.set_login(None);
        editor.set_session(Some(session.clone()));
        self.set_editor(None);
        self.close(true, None);

        terminal.set_prompt(""); // The terminal goes on with the session, which has no prompt.
        session.sign_on(terminal).await;
    }
}

const fn assert_send_sync_static<T: Send + Sync + 'static>() {}
const _: () = {
    assert_send_sync_static::<LoginState>();
    assert_send_sync_static::<Login>();
    assert_send_sync_static::<LoginInner>();
};
