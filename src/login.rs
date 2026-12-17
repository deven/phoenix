// -*- Rust -*-
//
// Logins: the prompts which a new connection answers before it has a session.
//
// Copyright 1992-2026 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

use crate::atomic::AtomicVec;
use crate::constants::*;
use crate::editor::Editor;
use crate::phoenix::{match_, trim};
use crate::server::Server;
use crate::session::{Session, SessionMsg};
use crate::terminal::Terminal;
use crate::text::Text;
use crate::timestamp::Timestamp;
use crate::user::{USER_MANAGER, User};
use async_backtrace::framed;
use std::fmt;
use std::sync::{Arc, LazyLock};
use tokio::sync::mpsc::{self, error::SendError};
use tokio::time::{Instant, timeout_at};
use tracing::{Instrument, instrument};

// Login states, which select the function to process an input line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoginState {
    AwaitingLogin,
    AwaitingPassword,
    AwaitingName,
    AwaitingBlurb,
    AwaitingTransferConfirmation,
}

// Messages to a login.
#[derive(Debug)]
pub enum LoginMsg {
    InputLine(Terminal), // an input line, in the terminal it was typed on
    Announce(String),    // an announcement to display
    Detached,            // the connection has closed, or is closing
}

// How a login ends.
#[derive(Debug)]
pub enum LoginEnd {
    Closed,          // The connection has closed, or is to be closed.
    Attach(Session), // The connection goes to a session which is signed on already.
    SignOn(Session), // The connection goes to a new session, which is to sign on.
}

// Can a name be used to sign on?
#[derive(Debug)]
pub enum NameCheck {
    Available,
    Unavailable,     // No.  (The reason has been given, and the next prompt set.)
    Attach(Session), // It is the user's own session, which is to be attached to.
}

static LOGINS: LazyLock<AtomicVec<Login>> = LazyLock::new(AtomicVec::empty); // List of logins in progress.

// Login handle.  (This is cheap to clone; all clones refer to the same login.)
#[derive(Clone)]
pub struct Login(pub Arc<LoginInner>);

// A login handle is formatted for debugging as a one-line summary, like the session and editor handles.
impl fmt::Debug for Login {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let conn = self.0.conn;
        write!(f, "Login(conn {conn})")
    }
}

// Logins are compared by identity.
impl PartialEq for Login {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for Login {}

// What is known about a login outside its own task.
#[derive(Debug)]
pub struct LoginInner {
    pub conn: usize,                         // number of the connection
    pub tx: mpsc::UnboundedSender<LoginMsg>, // mailbox of this login
}

// Login actor: the conversation with a new connection before it has a session, with the login, password, name and blurb
// prompts.  It ends by handing the connection and its terminal over to a session, either a new one or one which is
// signed on already, or by closing the connection.  (This is not specific to the protocol of the connection.)
#[derive(Debug)]
pub struct LoginObj {
    login: Login,                          // handle of this login
    rx: mpsc::UnboundedReceiver<LoginMsg>, // mailbox of this login
    server: Server,                        // server this login belongs to
    editor: Editor,                        // editor of the connection for this login
    user: Option<User>,                    // user for the login entered, if any
    state: LoginState,                     // login state, for input processor
    created: Timestamp,                    // time connected
    timeout: Option<Instant>,              // when the login times out, unless it has
    attempts: u32,                         // login attempts
    name: Text,                            // name entered
}

impl Login {
    // Start the login of a connection, in a task of its own.
    pub fn spawn(server: &Server, editor: &Editor) -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        let login = Login(Arc::new(LoginInner { conn: editor.conn(), tx }));

        // Add login to list.
        LOGINS.push_back(login.clone());

        let obj = LoginObj {
            login: login.clone(),
            rx,
            server: server.clone(),
            editor: editor.clone(), // Save Editor handle.
            user: None,
            state: LoginState::AwaitingLogin,
            created: Timestamp::now(),
            timeout: None,
            attempts: 0, // No login attempts yet.
            name: Text::default(),
        };
        let span = editor.span();
        tokio::spawn(obj.run().instrument(span));

        login
    }

    // Remove a finished login from the list.  (The server's task does this.)
    pub fn remove(login: &Login) {
        LOGINS.remove(login);
    }

    // Get the list of logins in progress, as it is now.
    pub fn logins() -> Arc<Vec<Login>> {
        LOGINS.snapshot()
    }

    // Send a message to this login.  (If it is finished, the message means nothing.)
    pub fn send(&self, msg: LoginMsg) {
        let _ = self.0.tx.send(msg);
    }

    // Log in again, when a login has attached its connection to a session which was just closing.
    pub fn again(server: &Server, editor: &Editor, mut terminal: Terminal) {
        terminal.output("(That session is now gone.)\n");
        editor.link_login(Self::spawn(server, editor));
        Self::start(editor, terminal);
    }

    // Start the login sequence.  The connection holds its terminal until it is ready for a login, and then passes it on;
    // the terminal goes to the editor with the login prompt.
    pub fn start(editor: &Editor, mut terminal: Terminal) {
        terminal.set_prompt("login: ");
        editor.send_terminal(terminal);
    }
}

impl LoginObj {
    // Act on the messages sent to this login, until it is finished.
    #[framed]
    async fn run(mut self) {
        self.reset_timeout();
        loop {
            let msg = match self.timeout {
                Some(deadline) => match timeout_at(deadline, self.rx.recv()).await {
                    Ok(msg) => msg,
                    Err(_) => {
                        self.timeout = None;
                        self.editor.display("\nLogin timed out!\n");
                        self.editor.close(true); // (This login is detached when the connection closes.)
                        continue;
                    }
                },
                None => self.rx.recv().await,
            };
            match msg {
                Some(LoginMsg::InputLine(mut terminal)) => {
                    if self.timeout.is_some() {
                        self.reset_timeout();
                    }
                    let end = self.handle_input(&mut terminal).await;
                    let editor = self.editor.clone();
                    match end {
                        None => terminal.release(),
                        Some(LoginEnd::Closed) => {
                            terminal.release(); // (It tells the editor to close the connection.)
                            break;
                        }
                        Some(LoginEnd::Attach(session)) => match session.0.tx.send(SessionMsg::Attach(terminal, editor)) {
                            // The session has just closed, so there is nothing to attach to.
                            Err(SendError(SessionMsg::Attach(mut terminal, _))) => {
                                terminal.output("(That session is now gone.)\n");
                                self.switch_login_state(&mut terminal, LoginState::AwaitingBlurb, "Enter blurb: ");
                                terminal.release();
                            }
                            _ => break,
                        },
                        Some(LoginEnd::SignOn(session)) => {
                            session.send(SessionMsg::SignOn(terminal, editor));
                            break;
                        }
                    }
                    self.server.notify();
                }
                Some(LoginMsg::Announce(text)) => self.editor.display(&text),
                Some(LoginMsg::Detached) | None => break,
            }
        }
        self.server.login_closed(&self.login);
        self.server.notify();
    }

    // Start the login timeout again.
    fn reset_timeout(&mut self) {
        self.timeout = Some(Instant::now() + self.server.config().login_timeout);
    }

    // Set login state and prompt.
    fn switch_login_state(&mut self, terminal: &mut Terminal, state: LoginState, prompt: &str) {
        self.state = state;
        terminal.set_prompt(prompt);
    }

    // Call the input line processor for the current login state.  Returns how the login ends, if it does.
    #[framed]
    async fn handle_input(&mut self, terminal: &mut Terminal) -> Option<LoginEnd> {
        let line = terminal.take_line();
        match self.state {
            LoginState::AwaitingLogin => self.handle_login_input(terminal, &line).await,
            LoginState::AwaitingPassword => self.handle_password_input(terminal, &line).await,
            LoginState::AwaitingName => self.handle_name_input(terminal, &line).await,
            LoginState::AwaitingBlurb => self.handle_blurb_input(terminal, &line).await,
            LoginState::AwaitingTransferConfirmation => self.handle_transfer_input(terminal, &line).await,
        }
    }

    // Print user's reserved names.
    fn print_reserved_names(&self, terminal: &mut Terminal) {
        let Some(user) = &self.user else { return };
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
    #[instrument(level = "debug", skip_all)]
    #[framed]
    async fn handle_login_input(&mut self, terminal: &mut Terminal, input: &str) -> Option<LoginEnd> {
        let mut line = input;

        if match_(&mut line, "/bye", 4) {
            terminal.close(true); // Close connection.
            return Some(LoginEnd::Closed);
        }

        if !line.is_empty() {
            USER_MANAGER.update_all().await; // Update user accounts.
            self.user = USER_MANAGER.get_user(line);
        } else {
            terminal.set_prompt("login: ");
            return None;
        }

        if self.user.as_ref().is_none_or(|user| user.password().is_some_and(|password| !password.is_empty())) {
            self.editor.prompt_for_password(terminal, "Password: ");
            self.switch_login_state(terminal, LoginState::AwaitingPassword, "Password: "); // Password prompt.
        } else {
            // No password required. (guest account)
            self.print_reserved_names(terminal);
            self.switch_login_state(terminal, LoginState::AwaitingName, "Enter name: "); // Name prompt.
        }
        None
    }

    // Process password prompt response.
    #[instrument(level = "debug", skip_all)]
    #[framed]
    async fn handle_password_input(&mut self, terminal: &mut Terminal, line: &str) -> Option<LoginEnd> {
        terminal.output_char(NEWLINE); // Send newline.
        terminal.set_echo(true); // Enable echoing.

        // Start again if the password was aborted.  (That isn't an attempt to log in.)
        if terminal.line_aborted() {
            self.switch_login_state(terminal, LoginState::AwaitingLogin, "login: "); // Login prompt.
            self.user = None;
            return None;
        }

        USER_MANAGER.update_all().await; // Update user accounts.

        // Look up account again, in case it was changed or removed.
        if let Some(user) = &self.user {
            self.user = USER_MANAGER.get_user(&user.username());
        }

        // Check against encrypted password.
        let correct = match &self.user {
            Some(user) => USER_MANAGER.check_password(line, &user.password().unwrap_or_default()).await,
            None => false,
        };
        if !correct {
            terminal.output("Login incorrect.\n");
            self.attempts += 1;
            if self.attempts >= self.server.config().login_attempts {
                terminal.close(true); // Close connection.
                return Some(LoginEnd::Closed);
            }

            self.switch_login_state(terminal, LoginState::AwaitingLogin, "login: "); // Login prompt.
            self.user = None;
            return None;
        }

        self.print_reserved_names(terminal);
        self.switch_login_state(terminal, LoginState::AwaitingName, "Enter name: "); // Name prompt.
        None
    }

    // Check name availability.
    #[framed]
    async fn check_name_availability(&mut self, terminal: &mut Terminal, double_check: bool, transferring: bool) -> NameCheck {
        let Some(user) = self.user.clone() else { return NameCheck::Unavailable };
        let name = &*self.name.clone();

        if name.eq_ignore_ascii_case("me") {
            terminal.output("The keyword \"me\" is reserved.  Choose another name.\n");
            self.switch_login_state(terminal, LoginState::AwaitingName, "Enter name: "); // Name prompt.
            return NameCheck::Unavailable;
        }

        if name.eq_ignore_ascii_case("default") {
            terminal.output("The keyword \"default\" is reserved.  Choose another name.\n");
            self.switch_login_state(terminal, LoginState::AwaitingName, "Enter name: "); // Name prompt.
            return NameCheck::Unavailable;
        }

        if name.eq_ignore_ascii_case("A") {
            terminal.output("\"A\" is a reserved discussion name.  Choose another name.\n");
            self.switch_login_state(terminal, LoginState::AwaitingName, "Enter name: "); // Name prompt.
            return NameCheck::Unavailable;
        }

        USER_MANAGER.update_all().await; // Update user accounts.
        if let Some((reserved, u)) = USER_MANAGER.find_reserved(name)
            && user != u
        {
            let now = if double_check { " now" } else { "" };
            terminal.output(&format!("\"{reserved}\" is{now} a reserved name.  Choose another.\n"));
            self.switch_login_state(terminal, LoginState::AwaitingName, "Enter name: "); // Name prompt.
            return NameCheck::Unavailable;
        }

        match Session::find_sendable_for(None, name, false, true, true, true) {
            (Some(session), _, _, _) => {
                if session.user().is_some_and(|u| u == user) && user.priv_level() > 0 {
                    if session.editor().is_some() {
                        if transferring {
                            terminal.output("Transferring active session...\n");
                            return NameCheck::Attach(session);
                        } else {
                            let now = if double_check { " now" } else { "" };
                            terminal.output(&format!("You are{now} attached elsewhere under that name.\n"));
                            self.switch_login_state(terminal, LoginState::AwaitingTransferConfirmation, "Transfer active session? [no] ");
                        }
                    } else {
                        terminal.output("Attaching to detached session...\n");
                        return NameCheck::Attach(session);
                    }
                } else {
                    let found_name = session.name_only();
                    let already = if double_check { "now" } else { "already" };
                    terminal.output(&format!("The name \"{found_name}\" is {already} in use.  Choose another.\n"));
                    self.switch_login_state(terminal, LoginState::AwaitingName, "Enter name: ");
                }

                NameCheck::Unavailable
            }
            (_, _, Some(discussion), _) => {
                let already = if double_check { "now" } else { "already" };
                let found_name = &discussion.name();
                terminal.output(&format!("There is {already} a discussion named \"{found_name}\".  Choose another name.\n"));
                self.switch_login_state(terminal, LoginState::AwaitingName, "Enter name: ");

                NameCheck::Unavailable
            }
            _ => NameCheck::Available,
        }
    }

    // Process name prompt response.
    #[instrument(level = "debug", skip_all)]
    #[framed]
    async fn handle_name_input(&mut self, terminal: &mut Terminal, line: &str) -> Option<LoginEnd> {
        let user = self.user.clone()?;
        let mut line = line;

        trim(&mut line);
        if line.is_empty() {
            // blank line
            let reserved = user.reserved().first().cloned();
            if let Some(reserved) = reserved {
                self.name = reserved;
            } else {
                terminal.set_prompt("Enter name: ");
                return None;
            }
        } else {
            self.name = Text::new(line); // Save user's name.
        }

        match self.check_name_availability(terminal, false, false).await {
            NameCheck::Available => self.switch_login_state(terminal, LoginState::AwaitingBlurb, "Enter blurb: "),
            NameCheck::Unavailable => {}
            NameCheck::Attach(session) => return Some(LoginEnd::Attach(session)),
        }
        None
    }

    // Process transfer prompt response.
    #[instrument(level = "debug", skip_all)]
    #[framed]
    async fn handle_transfer_input(&mut self, terminal: &mut Terminal, input: &str) -> Option<LoginEnd> {
        let mut line = input;

        if !match_(&mut line, "yes", 1) {
            terminal.output("Session not transferred.\n");
            self.switch_login_state(terminal, LoginState::AwaitingName, "Enter name: ");
            return None;
        }

        match self.check_name_availability(terminal, true, true).await {
            NameCheck::Available => {
                terminal.output("(That session is now gone.)\n");
                self.switch_login_state(terminal, LoginState::AwaitingBlurb, "Enter blurb: ");
            }
            NameCheck::Unavailable => {}
            NameCheck::Attach(session) => return Some(LoginEnd::Attach(session)),
        }
        None
    }

    // Process blurb prompt response.
    #[instrument(level = "debug", skip_all)]
    #[framed]
    async fn handle_blurb_input(&mut self, terminal: &mut Terminal, input: &str) -> Option<LoginEnd> {
        let user = self.user.clone()?;
        let mut line = input.to_string();

        if line.is_empty()
            && let Some(blurb) = user.blurb()
            && !blurb.is_empty()
        {
            line = blurb.to_string();
        }

        // Create the session.  If someone else gets the name first, check it again, to say who has it.
        loop {
            match self.check_name_availability(terminal, true, false).await {
                NameCheck::Available => {}
                NameCheck::Unavailable => return None,
                NameCheck::Attach(session) => return Some(LoginEnd::Attach(session)),
            }
            let session = Session::new(&self.server, &user, &self.name, &self.editor, self.created);
            session.do_blurb(terminal, &line, true).await;
            if self.server.enter(&session, &self.login).await {
                // Announcements go to the session from now on.  Display those which have come here meanwhile.
                while let Ok(msg) = self.rx.try_recv() {
                    if let LoginMsg::Announce(text) = msg {
                        self.editor.display(&text);
                    }
                }
                return Some(LoginEnd::SignOn(session));
            }
            session.send(SessionMsg::Closed);
        }
    }
}

const fn assert_send_sync_static<T: Send + Sync + 'static>() {}
const _: () = {
    assert_send_sync_static::<LoginState>();
    assert_send_sync_static::<LoginMsg>();
    assert_send_sync_static::<LoginEnd>();
    assert_send_sync_static::<NameCheck>();
    assert_send_sync_static::<Login>();
    assert_send_sync_static::<LoginInner>();
    assert_send_sync_static::<LoginObj>();
};
