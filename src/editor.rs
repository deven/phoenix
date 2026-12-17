// -*- Rust -*-
//
// Line editor of a connection: the input line being typed, and the output displayed above it.
//
// Copyright 1992-2026 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

use crate::atomic::{AtomicLoginOption, AtomicNameOption, AtomicSessionOption, AtomicText, AtomicUsizeOption};
use crate::config::TerminalConfig;
use crate::connection::{Connection, ConnectionInner, ConnectionMsg};
use crate::constants::*;
use crate::login::{Login, LoginMsg};
use crate::name::Name;
use crate::output::{MessageType, Output, TextOutput};
use crate::sendlist::Sendlist;
use crate::session::{Session, SessionMsg};
use crate::terminal::{Terminal, TerminalType};
use crate::text::Text;
use crate::timestamp::Timestamp;
use async_backtrace::framed;
use parking_lot::{Mutex, MutexGuard};
use std::collections::VecDeque;
use std::fmt;
use std::os::fd::RawFd;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Weak};
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::time::{Instant, timeout, timeout_at};
use tracing::{Instrument, Span, info_span};

// Time to wait for more output before the input line is redrawn.
const REDRAW_DELAY: Duration = Duration::from_millis(2);

// How long to wait after an Escape for the rest of a sequence, to tell it from the Escape key.  (Only where this key aborts the input.)
const ESCAPE_DELAY: Duration = Duration::from_millis(100);

// Editor input states: plain data, or part of the way through a sequence of characters.
repr_u8_enum! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum EditorState {
        Data = 0,
        Return = 1,
        Escape = 2,
        CSI = 3,
        // Compose states
        ControlC = 4,
        ControlX = 5,
        ControlI = 6,
        ControlL = 7,
        ControlO = 8,
        Umlaut = 9,
        Backquote = 10,
        AcuteAccent = 11,
        Carat = 12,
        Tilde = 13,
        Slash = 14,
        Cedilla = 15,
        DegreeSign = 16,
    }
    default = Data
}

// How far the server controls echoing of the user's input, which decides whether a password can be hidden.
repr_u8_enum! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum EchoControl {
        None = 0,    // The client echoes input itself.
        Partial = 1, // The server may not be the only one echoing input.
        Full = 2,    // The server echoes input, and can stop.
    }
    default = None
}

// Messages to an editor.  Everything outside the editor's own task tells it what to do with one of these; the editor
// acts on them in the order they arrive.
#[derive(Debug)]
pub enum EditorMsg {
    Input(Vec<u8>),           // from the connection: input which isn't part of the connection's protocol
    EraseChar,                // from the connection: its protocol's command to erase the last character
    EraseLine,                // from the connection: its protocol's command to erase the input line
    Interrupt,                // from the connection: its protocol's command to interrupt what is being done
    AbortOutput,              // from the connection: the client has aborted all output up to now
    Echo(EchoControl),        // from the connection: who echoes input has been agreed with the client
    SetEcho(bool),            // from the session: should the server echo input?
    Resized(i32, i32),        // from the connection: the width and height of the client's window
    Delivered(usize),         // from the connection: the client has acknowledged this many more entries of the session history
    EndOfInput,               // from the connection: the client has hung up, so there won't be any more input
    Closed,                   // from the connection: it has closed
    Output(Vec<Arc<Output>>), // entries of the session history to display, and to have acknowledged
    Text(String),             // text to display which isn't in a session history
    Terminal(Terminal),       // the terminal coming home, with the response to an input line or with the first prompt
    ResetHistory,             // forget the input history
    HandOver,                 // from the session: take no more input, and say when the input so far has been processed
    Close(bool),              // close the connection (draining it first, or not)
}

// Input kept while the terminal is away.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Typed {
    Char(char),        // a character of input
    EraseChar,         // the connection's command to erase the last character
    EraseLine,         // the connection's command to erase the input line
    Interrupt,         // the connection's command to interrupt what is being done
    AbortOutput,       // the client's request to abort all output up to here
    Echo(EchoControl), // who echoes what comes after this
    End,               // the end of the input
    HandOver,          // the end of the input for the session, which is being transferred
}

// What the editor of a connection is attached to: a login in progress, or a session.  (Input lines go to it.)
#[derive(Debug, Clone)]
pub enum Attached {
    Login(Login),
    Session(Session),
}

impl Attached {
    // Process an input line, which is in the terminal.  The terminal goes home with the response.  A session is told how many more
    // entries of its history it is finished with.  (A login has no history.)
    pub fn input_line(&self, terminal: Terminal, acknowledged: usize) {
        match self {
            Attached::Login(login) => login.send(LoginMsg::InputLine(terminal)),
            Attached::Session(session) => session.send(SessionMsg::InputLine(terminal, acknowledged)),
        }
    }

    // Detach from the editor of a connection, which has closed or is closing.
    pub fn detach(&self, editor: &Editor, intentional: bool) {
        match self {
            Attached::Login(login) => login.send(LoginMsg::Detached),
            Attached::Session(session) => session.send(SessionMsg::Detached(editor.clone(), intentional)),
        }
    }
}

// Editor handle.  (This is cheap to clone; all clones refer to the same editor.)
//
// The editor of a connection holds the input line being typed, with its prompt, history and kill ring, and the
// terminal it is displayed on.  The connection gives it each character of input which isn't part of the connection's
// own protocol, and it sends the connection what to display.  (This is not specific to the protocol of the connection.)
#[derive(Clone)]
pub struct Editor(pub Arc<EditorInner>);

// An editor handle is formatted for debugging as a one-line summary, like the session and telnet handles.
impl fmt::Debug for Editor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let fd = self.fd();
        write!(f, "Editor(fd {fd})")
    }
}

// Editors are compared by identity.
impl PartialEq for Editor {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for Editor {}

// Data about a particular editor.
#[derive(Debug)]
pub struct EditorInner {
    pub conn: usize,                                           // number of the connection
    pub connection: Weak<ConnectionInner>,                     // connection for this editor
    pub config: TerminalConfig,                                // sizes of terminals
    pub tx: mpsc::UnboundedSender<EditorMsg>,                  // mailbox of this editor
    pub rx: Mutex<Option<mpsc::UnboundedReceiver<EditorMsg>>>, // receiver for the mailbox, until the editor's task starts
    pub login: AtomicLoginOption,                              // link to login object, until logged in
    pub session: AtomicSessionOption,                          // link to session object
    pub reply_to: AtomicNameOption,                            // sender of last private message
    pub terminal: Mutex<Option<Terminal>>,                     // terminal, while it is home (not with an input line being processed)
    pub typeahead: Mutex<VecDeque<Typed>>,                     // input received while the terminal is away
    pub acknowledged: AtomicUsize,                             // entries of the session history acknowledged since the last input line
    pub queued: Mutex<Vec<(Arc<Output>, bool)>>,               // output received while the terminal is away (and whether to acknowledge it)
    pub new_size: Mutex<Option<(i32, i32)>>,                   // window size received while the terminal is away
    pub out: Mutex<String>,                                    // output for the connection which hasn't been sent to it yet
    pub closing: AtomicBool,                                   // connection being closed?
    pub handed_over: AtomicBool,                               // session being transferred, so that it gets no more input?
    pub gone: AtomicBool,                                      // connection closed, or closing, and no longer to be attached to anything?
    pub aborting: AtomicUsize,                                 // how many times output has been aborted, and is still to be dropped
    pub submitted: AtomicBool,                                 // input line submitted, and still displayed?
    pub submitted_echo: AtomicBool,                            // was input being echoed when the line was submitted?
    pub data: Mutex<Vec<char>>,                                // input data (allocated block)
    pub free: AtomicUsize,                                     // start of free area of allocated block
    pub point: AtomicUsize,                                    // current point location
    pub mark: AtomicUsizeOption,                               // current mark location
    pub prompt: AtomicText,                                    // current prompt
    pub history: Mutex<VecDeque<String>>,                      // history lines
    pub history_position: AtomicUsizeOption,                   // history position
    pub kill_ring: Mutex<VecDeque<String>>,                    // kill-ring
    pub state: AtomicU8,                                       // input state (data, or which sequence)
    pub undrawn: AtomicBool,                                   // input line undrawn for output?
    pub echo: AtomicU8,                                        // does the server echo input? (EchoControl)
    pub do_echo: AtomicBool,                                   // should server be echoing?
}

impl Editor {
    pub const INPUT_SIZE: usize = 1024; // default size of input line buffer
    pub const HISTORY_MAX: usize = 200; // XXX Save last 200 input lines.
    pub const KILL_RING_MAX: usize = 1; // XXX Save last kill.

    // constructor
    pub fn new(connection: Weak<ConnectionInner>, conn: usize, config: TerminalConfig) -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        Editor(Arc::new(EditorInner {
            conn,
            connection,
            config,
            tx,
            rx: Mutex::new(Some(rx)),
            login: AtomicLoginOption::new(None),
            session: AtomicSessionOption::new(None),
            reply_to: AtomicNameOption::new(None), // No last sender.
            terminal: Mutex::new(None),            // The connection holds the terminal until it is ready for a login.
            typeahead: Mutex::new(VecDeque::new()),
            acknowledged: AtomicUsize::new(0),
            queued: Mutex::new(Vec::new()),
            new_size: Mutex::new(None),
            out: Mutex::new(String::new()),
            closing: AtomicBool::new(false),
            handed_over: AtomicBool::new(false),
            gone: AtomicBool::new(false),
            aborting: AtomicUsize::new(0),
            submitted: AtomicBool::new(false),
            submitted_echo: AtomicBool::new(false),
            data: Mutex::new(vec![NULL; Self::INPUT_SIZE]), // Allocate input line buffer.
            free: AtomicUsize::new(0),                      // Mark input line as empty.
            point: AtomicUsize::new(0),
            mark: AtomicUsizeOption::new(None), // No mark set initially.
            prompt: AtomicText::new(Text::default()),
            history: Mutex::new(VecDeque::new()),
            history_position: AtomicUsizeOption::new(None), // Initialize history iterator.
            kill_ring: Mutex::new(VecDeque::new()),
            state: AtomicU8::new(EditorState::Data as u8), // input state = 0 (data)
            undrawn: AtomicBool::new(false),               // Input line not undrawn.
            echo: AtomicU8::new(EchoControl::None as u8),
            do_echo: AtomicBool::new(true), // Do echoing, if ECHO option enabled.
        }))
    }

    // Get the connection for this editor, if it still exists.
    pub fn connection(&self) -> Option<Connection> {
        self.0.connection.upgrade().map(Connection)
    }

    // Get the number of the connection, for the log.  (Unlike the file descriptor, it is never used again.)
    pub fn conn(&self) -> usize {
        self.0.conn
    }

    // Make a span for a task which belongs to this connection, so that everything it logs has the number of the connection.
    pub fn span(&self) -> Span {
        info_span!(parent: None, "connection", conn = self.conn())
    }

    // file descriptor of the connection (-1 if there is no connection)
    pub fn fd(&self) -> RawFd {
        self.connection().map_or(-1, |connection| connection.fd())
    }

    // Send a message to this editor.  (If the editor has gone, so has its connection, and the message means nothing.)
    pub fn send(&self, msg: EditorMsg) {
        let _ = self.0.tx.send(msg);
    }

    // The connection has input.
    pub fn input(&self, input: Vec<u8>) {
        if !input.is_empty() {
            self.send(EditorMsg::Input(input));
        }
    }

    // The client's window has a new size.
    pub fn resize(&self, width: i32, height: i32) {
        self.send(EditorMsg::Resized(width, height));
    }

    // The connection has closed.
    pub fn closed(&self) {
        self.send(EditorMsg::Closed);
    }

    // Display entries of the session history, and have them acknowledged.
    pub fn deliver(&self, output: Vec<Arc<Output>>) {
        if !output.is_empty() {
            self.send(EditorMsg::Output(output));
        }
    }

    // Display text which isn't in a session history.
    pub fn display(&self, text: &str) {
        self.send(EditorMsg::Text(text.to_string()));
    }

    // Send the terminal home.
    pub fn send_terminal(&self, terminal: Terminal) {
        self.send(EditorMsg::Terminal(terminal));
    }

    // Forget the input history.
    pub fn clear_history(&self) {
        self.send(EditorMsg::ResetHistory);
    }

    // Close the connection, after what has been sent to this editor so far.
    pub fn close(&self, drain: bool) {
        self.send(EditorMsg::Close(drain));
    }

    // Start the task of this editor, which acts on the messages sent to it.
    pub fn spawn(&self) {
        let rx = self.0.rx.lock().take();
        if let Some(rx) = rx {
            tokio::spawn(self.clone().run(rx).instrument(self.span()));
        }
    }

    // Act on the messages sent to this editor, until its connection has closed.
    //
    // All of the messages which are waiting are taken together.  Output among them is displayed as a batch: the input
    // line is undrawn once before it, and redrawn once after it.
    #[framed]
    pub async fn run(self, mut rx: mpsc::UnboundedReceiver<EditorMsg>) {
        let mut batch = VecDeque::new();
        loop {
            if batch.is_empty() {
                let mut received = Vec::new();
                if self.can_abort() && self.state() == EditorState::Escape {
                    // This is either the Escape key or the start of a sequence, such as from an arrow key.
                    if timeout(ESCAPE_DELAY, rx.recv_many(&mut received, usize::MAX)).await.is_err() {
                        self.abort_input();
                        self.flush_output(false);
                        continue;
                    }
                } else {
                    rx.recv_many(&mut received, usize::MAX).await;
                }
                if received.is_empty() {
                    return;
                }
                batch.extend(received);
            }

            // Display the output at the front of the batch.
            let mut displaying = false; // input line undrawn for output?
            let mut redraw_at = Instant::now(); // when to redraw it, unless there is more output first
            loop {
                match batch.pop_front() {
                    Some(EditorMsg::Output(entries)) => {
                        for output in entries {
                            self.display_output(output, true, &mut displaying);
                        }
                        redraw_at = Instant::now() + REDRAW_DELAY;
                    }
                    Some(EditorMsg::Text(text)) => {
                        self.display_output(TextOutput::new(text).into(), false, &mut displaying);
                        redraw_at = Instant::now() + REDRAW_DELAY;
                    }
                    Some(EditorMsg::Delivered(count)) => self.delivered(count), // (This doesn't interrupt the output.)
                    Some(msg) => {
                        batch.push_front(msg);
                        break;
                    }
                    None if displaying => {
                        // There may be more on its way: one event can send several things, and not all of it comes
                        // from the same task.  Wait a moment for it, so that the input line is redrawn once for all of
                        // it.  (What has come so far is sent now; only the input line waits.)
                        //
                        // More output always starts the wait again, for as long as it keeps coming: a line redrawn in
                        // the middle of it would be undrawn again before anyone could read it.  Input ends the wait.
                        self.flush_output(false);
                        match timeout_at(redraw_at, rx.recv()).await {
                            Ok(Some(msg)) => batch.push_back(msg),
                            _ => break,
                        }
                    }
                    None => break,
                }
            }
            if displaying {
                self.redraw_input();
            }
            self.flush_output(false);

            // Act on the message after the output, if any.
            if let Some(msg) = batch.pop_front()
                && self.handle(msg)
            {
                return;
            }
            self.flush_output(false);
        }
    }

    // Entries of the session history have been acknowledged.  (The session hears about them with the next input line.)
    pub fn delivered(&self, count: usize) {
        self.0.acknowledged.fetch_add(count, Ordering::Relaxed);
    }

    // Display output now, or keep it until the terminal comes home.
    pub fn display_output(&self, output: Arc<Output>, acknowledge: bool, displaying: &mut bool) {
        if self.0.closing.load(Ordering::Relaxed) {
            return; // (The connection is being closed.)
        }
        if self.can_display() {
            if !std::mem::replace(displaying, true) {
                self.undraw_input();
            }
            output.output(self);
            if acknowledge {
                self.timing_mark();
            }
        } else {
            self.0.queued.lock().push((output, acknowledge));
        }
    }

    // Act on a message (other than output).  Returns true if the connection has closed.
    pub fn handle(&self, msg: EditorMsg) -> bool {
        match msg {
            EditorMsg::Closed => return true,
            EditorMsg::Delivered(count) => self.delivered(count),
            _ if self.0.closing.load(Ordering::Relaxed) => {} // (The connection is being closed.)
            EditorMsg::Input(_) if self.0.handed_over.load(Ordering::Relaxed) => {}
            EditorMsg::Input(input) => {
                for byte in input {
                    self.input_char(char::from(byte));
                }
            }
            EditorMsg::EraseChar => self.typed(Typed::EraseChar),
            EditorMsg::EraseLine => self.typed(Typed::EraseLine),
            EditorMsg::Interrupt => self.typed(Typed::Interrupt),
            EditorMsg::AbortOutput => self.abort_output(),
            EditorMsg::Echo(control) => self.typed(Typed::Echo(control)), // (This takes its place in the input.)
            EditorMsg::EndOfInput => self.typed(Typed::End),              // (This takes its place in the input too, after the last line.)
            EditorMsg::SetEcho(flag) => self.change_echo(flag),
            EditorMsg::Resized(width, height) => {
                if self.has_terminal() {
                    self.set_new_width(width);
                    self.set_new_height(height);
                } else {
                    *self.0.new_size.lock() = Some((width, height)); // (It is set when the terminal comes home.)
                }
            }
            EditorMsg::Terminal(terminal) => {
                if let Some(drain) = self.terminal_home(terminal) {
                    self.close_connection(drain);
                }
            }
            EditorMsg::ResetHistory => self.reset_history(),
            EditorMsg::HandOver => self.typed(Typed::HandOver),
            EditorMsg::Close(drain) => self.close_connection(drain),
            EditorMsg::Output(_) | EditorMsg::Text(_) => {}
        }
        false
    }

    // The client has aborted all output up to now.  The connection drops it until it is told that this was the last of it.
    //
    // This takes its place in the input: if a line is being processed, or others are waiting for that, the responses to them are
    // dropped as well.
    pub fn abort_output(&self) {
        self.flush_output(false);
        if let Some(connection) = self.connection() {
            connection.send(ConnectionMsg::OutputAborted);
        }
        self.0.aborting.fetch_add(1, Ordering::Relaxed);
        self.typed(Typed::AbortOutput);
    }

    // All of the aborted output has been dropped.  The prompt and the input line could have been among it, so they are displayed
    // again on a new line.
    fn output_aborted(&self) {
        self.flush_output(false);
        if self.0.aborting.fetch_sub(1, Ordering::Relaxed) == 1 {
            self.output("\n");
            self.set_undrawn(true);
            self.redraw_input();
        }
    }

    // Close the connection, after the output so far, or at once without it.  (The connection detaches the login or
    // session.  Nothing more is typed or displayed meanwhile; output for the session stays in its history.)
    pub fn close_connection(&self, drain: bool) {
        if drain {
            self.flush_output(false);
        } else {
            self.0.out.lock().clear();
        }
        self.0.closing.store(true, Ordering::Relaxed);
        if let Some(connection) = self.connection() {
            connection.send(ConnectionMsg::Close { drain });
        }
    }

    // The client has hung up, and everything it sent before that has been processed.  The connection closes when it has sent the
    // output, since the client could still be reading.
    fn input_done(&self) {
        self.flush_output(false);
        self.0.closing.store(true, Ordering::Relaxed);
        if let Some(connection) = self.connection() {
            connection.send(ConnectionMsg::InputDone);
        }
    }

    // Everything which was typed before the session is transferred has been processed.
    fn hand_over(&self) {
        self.0.handed_over.store(true, Ordering::Relaxed);
        if let Some(session) = self.session() {
            session.send(SessionMsg::HandedOver(self.clone()));
        }
    }

    // Set whether the connection closes on EOF.
    pub fn set_close_on_eof(&self, value: bool) {
        if let Some(connection) = self.connection() {
            connection.set_close_on_eof(value);
        }
    }

    // How far does the server control echoing of the user's input?
    pub fn echo_control(&self) -> EchoControl {
        EchoControl::from(self.0.echo.load(Ordering::Relaxed))
    }

    // Prompt for a password, with echoing disabled.
    pub fn prompt_for_password(&self, terminal: &mut Terminal, prompt: &str) {
        // Warn if echo can't be turned off.
        if self.echo_control() == EchoControl::None {
            terminal.output("\n\x07Sorry, password probably WILL echo.\n\n");
        } else if self.echo_control() != EchoControl::Full {
            terminal.output("\nWarning: password may echo.\n\n");
        }

        terminal.set_echo(false); // Disable echoing.
        terminal.set_prompt(prompt); // Password prompt.
    }

    // Is the server echoing the user's input?
    pub fn get_echo(&self) -> bool {
        self.echo_control() == EchoControl::Full
    }

    // Should the server echo the user's input?  (This is for the session.)
    pub fn set_echo(&self, flag: bool) {
        self.send(EditorMsg::SetEcho(flag));
    }

    // Change whether the server echoes the user's input, whatever was agreed with the client.  (Only the editor's own task does this.)
    fn change_echo(&self, flag: bool) {
        let control = if flag { EchoControl::Full } else { EchoControl::None };
        self.0.echo.store(control as u8, Ordering::Relaxed);
    }

    // Send the output so far to the connection, as an entry of the session history to be acknowledged.
    pub fn timing_mark(&self) {
        self.flush_output(true);
    }

    // Send the output so far to the connection.
    pub fn flush_output(&self, acknowledge: bool) {
        let text = std::mem::take(&mut *self.0.out.lock());
        if self.0.aborting.load(Ordering::Relaxed) > 0 {
            // (Output which is dropped isn't waiting to be acknowledged.)
            if acknowledge {
                self.delivered(1);
            }
            return;
        }
        if (acknowledge || !text.is_empty())
            && let Some(connection) = self.connection()
        {
            connection.send(ConnectionMsg::Output { text, acknowledge });
        }
    }

    // Get the session linked to this connection, if any.
    pub fn session(&self) -> Option<Session> {
        self.0.session.snapshot()
    }

    pub fn set_session(&self, value: Option<Session>) {
        self.0.session.set(value);
    }

    // Link this connection to a session, which has just been created for it or attached to it.  If the connection closed
    // in the meantime, the session is detached again.  (A connection is marked as gone before its links are looked at, so
    // either that finds the session, or this finds the mark.)
    pub fn link_session(&self, session: &Session) {
        self.set_session(Some(session.clone()));
        if self.0.gone.load(Ordering::SeqCst) {
            session.send(SessionMsg::Detached(self.clone(), false));
        }
    }

    // Link this connection to a login.  If the connection closed in the meantime, the login is detached again.
    pub fn link_login(&self, login: Login) {
        self.set_login(Some(login.clone()));
        if self.0.gone.load(Ordering::SeqCst) {
            login.send(LoginMsg::Detached);
        }
    }

    // The login of this connection is finished: it belongs to a session now.
    pub fn logged_in(&self, session: &Session) {
        self.set_close_on_eof(false);
        self.link_session(session);
        self.set_login(None);
    }

    // The connection has closed, or is closing: detach the login or session.
    pub fn detach(&self, intentional: bool) {
        self.0.gone.store(true, Ordering::SeqCst);
        if let Some(attached) = self.attached() {
            attached.detach(self, intentional);
        }
        self.set_login(None);
        self.set_session(None);
    }

    // Get the login for this connection, while it is still logging in.
    pub fn login(&self) -> Option<Login> {
        self.0.login.snapshot()
    }

    pub fn set_login(&self, value: Option<Login>) {
        self.0.login.set(value);
    }

    // Get what this connection is attached to: its login while logging in, and its session after that.
    pub fn attached(&self) -> Option<Attached> {
        match self.login() {
            Some(login) => Some(Attached::Login(login)),
            None => self.session().map(Attached::Session),
        }
    }

    pub fn reply_to(&self) -> Option<Name> {
        self.0.reply_to.snapshot()
    }

    pub fn set_reply_to(&self, value: Option<Name>) {
        self.0.reply_to.set(value);
    }

    // Output is collected here as it is produced, and sent to the connection when there is an entry to acknowledge, or
    // when the editor has finished with a message.

    // queue output byte
    pub fn output_char(&self, byte: char) {
        self.0.out.lock().push(byte);
    }

    // queue output data
    pub fn output(&self, buf: &str) {
        self.0.out.lock().push_str(buf);
    }

    // queue output data (with length)
    pub fn output_chars(&self, buf: &[char]) {
        self.0.out.lock().extend(buf);
    }

    // Should input be echoed right now?
    pub fn echoing(&self) -> bool {
        self.get_echo() && self.do_echo() && !self.undrawn()
    }

    // echo output byte
    pub fn echo_char(&self, byte: char) {
        if self.echoing() {
            self.output_char(byte);
        }
    }

    // echo output data
    pub fn echo(&self, buf: &str) {
        if self.echoing() {
            self.output(buf);
        }
    }

    // Output terminal codes, which depend on the type of the terminal.  (A dumb terminal, which has no terminal type,
    // gets nothing.)
    pub fn output_codes(&self, codes: impl FnOnce(TerminalType, &mut String)) {
        if let Some(terminal_type) = self.terminal_type() {
            let mut out = String::new();
            codes(terminal_type, &mut out);
            self.output(&out);
        }
    }

    // Echo terminal codes, which depend on the type of the terminal.  (A dumb terminal, which has no terminal type,
    // gets nothing.)
    pub fn echo_codes(&self, codes: impl FnOnce(TerminalType, &mut String)) {
        if self.echoing() {
            self.output_codes(codes);
        }
    }

    // echo output data (with length)
    pub fn echo_chars(&self, buf: &[char]) {
        if self.echoing() {
            self.output_chars(buf);
        }
    }

    // Is the terminal home?  (It is away while an input line is processed, and before the first prompt.)
    pub fn has_terminal(&self) -> bool {
        self.0.terminal.lock().is_some()
    }

    // Can output be displayed now?  It can't while an input line is being processed: it waits for the terminal to come
    // home with the response, and then goes above the line.  (Before the first prompt there is no input line, so
    // output is displayed as it arrives.)
    pub fn can_display(&self) -> bool {
        self.has_terminal() || !self.0.submitted.load(Ordering::Relaxed)
    }

    // Get the ID of the terminal, if it is home.
    pub fn terminal_id(&self) -> Option<usize> {
        self.0.terminal.lock().as_ref().map(Terminal::id)
    }

    // Get the terminal type, or None for a dumb terminal.  (Nothing is displayed while the terminal is away.)
    pub fn terminal_type(&self) -> Option<TerminalType> {
        self.0.terminal.lock().as_ref().and_then(Terminal::kind)
    }

    pub fn width(&self) -> i32 {
        self.0.terminal.lock().as_ref().map_or_else(|| i32::from(self.0.config.width), Terminal::width)
    }

    pub fn height(&self) -> i32 {
        self.0.terminal.lock().as_ref().map_or_else(|| i32::from(self.0.config.height), Terminal::height)
    }

    // Get the input data.
    pub fn data(&self) -> MutexGuard<'_, Vec<char>> {
        self.0.data.lock()
    }

    pub fn free(&self) -> usize {
        self.0.free.load(Ordering::Relaxed)
    }

    pub fn set_free(&self, value: usize) {
        self.0.free.store(value, Ordering::Relaxed);
    }

    pub fn set_point(&self, value: usize) {
        self.0.point.store(value, Ordering::Relaxed);
    }

    pub fn prompt(&self) -> Text {
        self.0.prompt.snapshot()
    }

    pub fn set_prompt(&self, value: impl Into<Text>) {
        self.0.prompt.set(value.into());
    }

    pub fn set_mark(&self, value: Option<usize>) {
        self.0.mark.store(value, Ordering::Relaxed);
    }

    // Get the history lines.
    pub fn history(&self) -> MutexGuard<'_, VecDeque<String>> {
        self.0.history.lock()
    }

    pub fn history_position(&self) -> Option<usize> {
        self.0.history_position.load(Ordering::Relaxed)
    }

    pub fn set_history_position(&self, value: Option<usize>) {
        self.0.history_position.store(value, Ordering::Relaxed);
    }

    // Get the kill-ring.
    pub fn kill_ring(&self) -> MutexGuard<'_, VecDeque<String>> {
        self.0.kill_ring.lock()
    }

    pub fn undrawn(&self) -> bool {
        self.0.undrawn.load(Ordering::Relaxed)
    }

    pub fn set_undrawn(&self, value: bool) {
        self.0.undrawn.store(value, Ordering::Relaxed);
    }

    pub fn do_echo(&self) -> bool {
        self.0.do_echo.load(Ordering::Relaxed)
    }

    pub fn set_do_echo(&self, value: bool) {
        self.0.do_echo.store(value, Ordering::Relaxed);
    }

    pub fn state(&self) -> EditorState {
        EditorState::from(self.0.state.load(Ordering::Relaxed))
    }

    pub fn set_state(&self, value: EditorState) {
        self.0.state.store(value as u8, Ordering::Relaxed);
    }

    // Print user message.
    pub fn print_message(&self, message_type: MessageType, time: Timestamp, from: &Name, to: &Sendlist, start: &str) {
        let Some(session) = self.session() else { return };
        match message_type {
            MessageType::Public => {
                // Print message header.
                if session.signal_public() {
                    self.output_char(BELL);
                }
                self.output(&format!("\n -> From {from} to everyone:"));
            }
            MessageType::Private => {
                // Save name to reply to.
                self.0.reply_to.set(Some(from.clone()));

                // Decide if "private".
                let mut flag = false;
                if to.sessions().contains(&session) {
                    flag = true;
                } else {
                    for discussion in to.discussions().iter() {
                        if !discussion.is_public() && discussion.is_member(&session) {
                            flag = true;
                            break;
                        }
                    }
                }

                // Print message header.
                if flag {
                    // Quote reply sendlist if necessary, escaping any quotes and backslashes in the name.
                    let mut quote = false;
                    let mut reply_sendlist = String::new();
                    for c in from.name().chars() {
                        if c == QUOTE || c == BACKSLASH {
                            reply_sendlist.push(BACKSLASH);
                            quote = true;
                        } else if [SPACE, COMMA, COLON, SEMICOLON, UNDERSCORE].contains(&c) {
                            quote = true;
                        }
                        reply_sendlist.push(c);
                    }
                    if quote {
                        reply_sendlist.insert(0, QUOTE);
                        reply_sendlist.push(QUOTE);
                    }
                    session.set_reply_sendlist(reply_sendlist);

                    if session.signal_private() {
                        self.output_char(BELL);
                    }
                    if to.sessions().contains(&session) {
                        self.output("\n >> Private message from ");
                    } else {
                        if !session.signal_private() && session.signal_public() {
                            self.output_char(BELL);
                        }
                        self.output("\n >> From ");
                    }
                } else {
                    if session.signal_public() {
                        self.output_char(BELL);
                    }
                    self.output("\n -> From ");
                }
                self.output(from);
                if to.sessions().len() > 1 || !to.discussions().is_empty() {
                    self.output(" to ");
                    let mut first = true;

                    for s in to.sessions().iter() {
                        if first {
                            first = false;
                        } else {
                            self.output(", ");
                        }
                        self.output(&s.name_only());
                    }

                    if !to.discussions().is_empty() {
                        if !first {
                            self.output("; ");
                        }
                        let s = if to.discussions().len() == 1 { "" } else { "s" };
                        self.output(&format!("discussion{s} "));
                        first = true;

                        for discussion in to.discussions().iter() {
                            if first {
                                first = false;
                            } else {
                                self.output(", ");
                            }
                            self.output(&discussion.name());
                        }
                    }
                }
                self.output_char(COLON);
            }
        }

        // Print timestamp. (XXX make optional?)
        let stamp = time.stamp();
        self.output(&format!(" [{stamp}]\n - "));

        let text: Vec<char> = start.chars().collect();
        let mut start = 0;
        while start < text.len() {
            let mut wrap = None;
            let mut p = start;
            let mut col = 0;

            while p < text.len() && col < self.width() - 4 {
                if text[p] == SPACE {
                    wrap = Some(p);
                }
                p += 1;
                col += 1;
            }

            if p >= text.len() {
                self.output_chars(&text[start..p]);
                break;
            } else if let Some(wrap) = wrap {
                self.output_chars(&text[start..wrap]);
                start = wrap + 1;
                if text.get(start) == Some(&SPACE) {
                    start += 1;
                }
            } else {
                self.output_chars(&text[start..p]);
                start = p;
            }
            self.output("\n - ");
        }
        self.output_char(NEWLINE);
    }

    // Print and set new prompt.
    pub fn show_prompt(&self, p: &str) {
        self.set_prompt(p);
        if !self.undrawn() {
            self.output(p);
        }
    }

    // Reset input history.
    pub fn reset_history(&self) {
        self.history().clear();
        self.set_history_position(None);
    }

    // at start of input?
    pub fn at_start(&self) -> bool {
        self.0.point.load(Ordering::Relaxed) == 0
    }

    // at end of input?
    pub fn at_end(&self) -> bool {
        self.0.point.load(Ordering::Relaxed) == self.free()
    }

    // start (after prompt)
    pub fn start(&self) -> i32 {
        self.prompt().chars().count() as i32
    }

    // start line
    pub fn start_line(&self) -> i32 {
        self.start() / self.width()
    }

    // start column
    pub fn start_column(&self) -> i32 {
        self.start() % self.width()
    }

    // cursor position
    pub fn point(&self) -> i32 {
        self.0.point.load(Ordering::Relaxed) as i32
    }

    // point line
    pub fn point_line(&self) -> i32 {
        (self.start() + self.point()) / self.width()
    }

    // point column
    pub fn point_column(&self) -> i32 {
        (self.start() + self.point()) % self.width()
    }

    // saved position
    pub fn mark(&self) -> i32 {
        self.0.mark.load(Ordering::Relaxed).unwrap_or(0) as i32
    }

    // mark line
    pub fn mark_line(&self) -> i32 {
        (self.start() + self.mark()) / self.width()
    }

    // mark column
    pub fn mark_column(&self) -> i32 {
        (self.start() + self.mark()) % self.width()
    }

    // end of input
    pub fn end(&self) -> i32 {
        self.free() as i32
    }

    // end line
    pub fn end_line(&self) -> i32 {
        (self.start() + self.end()) / self.width()
    }

    // end column
    pub fn end_column(&self) -> i32 {
        (self.start() + self.end()) % self.width()
    }

    // Get a character from the input line buffer.  (This may be past the end of the input, as in the C++ code, but not
    // past the end of the buffer.)
    pub fn data_at(&self, pos: usize) -> char {
        self.data().get(pos).copied().unwrap_or(NULL)
    }

    // Erase input line from screen.
    pub fn undraw_input(&self) {
        if self.undrawn() {
            return;
        }
        self.set_undrawn(true);
        let lines = if self.get_echo() && self.do_echo() {
            if self.start() == 0 && self.end() == 0 {
                return;
            }
            self.point_line()
        } else {
            if self.start() == 0 {
                return;
            }
            self.start_line()
        };
        if lines != 0 {
            // Move cursor up and erase.
            self.output_codes(|t, out| {
                out.push('\r');
                t.cursor_up(lines, out);
                t.erase_to_end(out);
            });
        } else {
            // Erase line.
            self.output_codes(|t, out| {
                out.push('\r');
                t.erase_to_end(out);
            });
        }
    }

    // Redraw input line on screen.
    pub fn redraw_input(&self) {
        if !self.undrawn() {
            return;
        }
        self.set_undrawn(false);
        let prompt = self.prompt();
        if !prompt.is_empty() {
            self.output(&prompt);
        }
        self.draw_line();
    }

    // Draw the input line after the prompt.
    fn draw_line(&self) {
        if self.end() != 0 {
            let data = self.data()[..self.free()].to_vec();
            self.echo_chars(&data);
            if self.end_column() == 0 {
                self.echo(" \x08"); // Force line wrap.
            }
            if !self.at_end() {
                // Move cursor back to point.
                let lines = self.end_line() - self.point_line();
                let columns = self.end_column() - self.point_column();
                if lines != 0 {
                    self.echo_codes(|t, out| t.cursor_up(lines, out));
                }
                if columns > 0 {
                    self.echo_codes(|t, out| t.cursor_left(columns, out));
                } else if columns < 0 {
                    let columns = -columns;
                    self.echo_codes(|t, out| t.cursor_right(columns, out));
                }
            }
        }
    }

    // Set terminal width.  (The connection does this when the client reports the size of its window.)
    pub fn set_new_width(&self, n: i32) -> i32 {
        let width = self.width();
        let new_width = self.0.terminal.lock().as_ref().map_or(width, |terminal| terminal.new_width(n));

        // Redraw line if terminal width changed.
        if width != new_width {
            self.undraw_input();
            if let Some(terminal) = self.0.terminal.lock().as_mut() {
                terminal.set_width(new_width);
            }
            self.redraw_input();
        }

        // Return new terminal width.
        self.width()
    }

    // Set terminal height.
    pub fn set_new_height(&self, n: i32) -> i32 {
        if let Some(terminal) = self.0.terminal.lock().as_mut() {
            terminal.set_new_height(n);
        }

        // Return new terminal height.
        self.height()
    }

    // Insert string at point.
    pub fn insert_string(&self, s: &str) {
        let s: Vec<char> = s.chars().collect();
        let slen = s.len();
        let (point, free) = (self.0.point.load(Ordering::Relaxed), self.free());

        if s.is_empty() {
            return;
        }
        {
            let mut data = self.data();
            if free + slen >= data.len() {
                let n = data.len();
                data.resize(n + slen, NULL);
            }
            if let Some(mark) = self.0.mark.load(Ordering::Relaxed)
                && mark >= point
            {
                self.set_mark(Some(mark + slen));
            }
            data.copy_within(point..=free, point + slen);
            data[point..point + slen].copy_from_slice(&s);
        }
        let (point, free) = (point + slen, free + slen);
        self.set_point(point);
        self.set_free(free);
        // XXX This kludge simply redraws the rest of the line!
        let data = self.data()[point - slen..free].to_vec();
        self.echo_chars(&data);
        if self.end_column() == 0 {
            self.echo(" \x08"); // Force line wrap.
        }
        if !self.at_end() {
            // Move cursor back to point.
            let lines = self.end_line() - self.point_line();
            let columns = self.end_column() - self.point_column();
            if lines != 0 {
                self.echo_codes(|t, out| t.cursor_up(lines, out));
            }
            if columns > 0 {
                self.echo_codes(|t, out| t.cursor_left(columns, out));
            } else if columns < 0 {
                let columns = -columns;
                self.echo_codes(|t, out| t.cursor_right(columns, out));
            }
        }
    }

    // Jump to beginning of line.
    pub fn beginning_of_line(&self) {
        if self.point() != 0 {
            let lines = self.point_line() - self.start_line();
            let columns = self.point_column() - self.start_column();
            if lines != 0 {
                self.echo_codes(|t, out| t.cursor_up(lines, out));
            }
            if columns > 0 {
                self.echo_codes(|t, out| t.cursor_left(columns, out));
            } else if columns < 0 {
                let columns = -columns;
                self.echo_codes(|t, out| t.cursor_right(columns, out));
            }
        }
        self.set_point(0);
    }

    // Jump to end of line.
    pub fn end_of_line(&self) {
        if self.end() != 0 && !self.at_end() {
            let lines = self.end_line() - self.point_line();
            let columns = self.end_column() - self.point_column();
            if lines != 0 {
                self.echo_codes(|t, out| t.cursor_down(lines, out));
            }
            if columns > 0 {
                self.echo_codes(|t, out| t.cursor_right(columns, out));
            } else if columns < 0 {
                let columns = -columns;
                self.echo_codes(|t, out| t.cursor_left(columns, out));
            }
        }
        self.set_point(self.free());
    }

    // Kill from point to end of line.
    pub fn kill_line(&self) {
        if !self.at_end() {
            let (point, free) = (self.0.point.load(Ordering::Relaxed), self.free());

            self.echo_codes(|t, out| t.erase_to_end(out));

            // Don't keep kills not echoed!  (They could be yanked where they are.)
            if self.do_echo() {
                let kill: String = self.data()[point..free].iter().collect();
                let mut kill_ring = self.kill_ring();

                // Remove a previous kill if at maximum.
                if kill_ring.len() >= Self::KILL_RING_MAX {
                    kill_ring.pop_front();
                }

                // Add new kill.
                kill_ring.push_back(kill);
            }

            self.set_free(point); // Truncate input buffer.
            if self.0.mark.load(Ordering::Relaxed).is_some_and(|mark| mark > point) {
                self.set_mark(Some(point));
            }
        }
    }

    // Erase input line.
    pub fn erase_line(&self) {
        self.beginning_of_line();
        self.kill_line();
    }

    // Go to previous input line.
    pub fn previous_line(&self) {
        // Go to previous history input line.
        self.erase_line();
        let line = {
            let history = self.history();
            let pos = match self.history_position() {
                Some(pos) => pos.checked_sub(1),
                None => history.len().checked_sub(1),
            };
            self.set_history_position(pos);
            pos.and_then(|pos| history.get(pos).cloned())
        };
        if let Some(line) = line {
            self.insert_string(&line);
        } else {
            self.output_char(BELL);
        }
    }

    // Go to next input line.
    pub fn next_line(&self) {
        // Go to next history input line.
        self.erase_line();
        let line = {
            let history = self.history();
            let pos = match self.history_position() {
                Some(pos) => Some(pos + 1).filter(|&pos| pos < history.len()),
                None => Some(0).filter(|&pos| pos < history.len()),
            };
            self.set_history_position(pos);
            pos.and_then(|pos| history.get(pos).cloned())
        };
        if let Some(line) = line {
            self.insert_string(&line);
        } else {
            self.output_char(BELL);
        }
    }

    // Yank from kill-ring.
    pub fn yank(&self) {
        // Handle previous yanks.
        let kill = self.kill_ring().back().cloned();
        if let Some(kill) = kill {
            self.insert_string(&kill);
        } else {
            self.output_char(BELL);
        }
    }

    // Do semicolon processing.
    pub fn do_semicolon(&self) {
        if self.at_start()
            && let Some(session) = self.session()
        {
            let last_explicit = session.last_explicit();
            self.insert_string(&last_explicit);
        }
        self.insert_char(SEMICOLON);
    }

    // Do colon processing.
    pub fn do_colon(&self) {
        if self.at_start()
            && let Some(session) = self.session()
        {
            let reply_sendlist = session.reply_sendlist();
            self.insert_string(&reply_sendlist);
        }
        self.insert_char(COLON);
    }

    // Can the input line be aborted?  (Only if it isn't echoed, since it is a password then.  There is no need to compose
    // characters in those.)
    pub fn can_abort(&self) -> bool {
        self.has_terminal() && !self.do_echo()
    }

    // Abort input line: submit an empty one instead, which is marked as aborted.
    pub fn abort_input(&self) {
        self.set_state(EditorState::Data);
        self.erase_line();
        self.submit_input(true);
    }

    // Accept input line: submit it for processing.
    pub fn accept_input(&self) {
        self.submit_input(false);
    }

    // Submit input line for processing.
    //
    // The line goes to the login or session in the terminal, which is away until the line has been processed.  The
    // line stays displayed as it is meanwhile; the newline after it is displayed with the response.
    fn submit_input(&self, aborted: bool) {
        let Some(attached) = self.attached() else { return };

        let free = self.free();
        self.data()[free] = NULL; // Make input line null-terminated.

        self.set_history_position(None); // Reset history iterator.

        let line: String = self.data()[..free].iter().collect();

        let echoed = self.do_echo();
        if echoed {
            // Don't add lines not echoed!
            let mut history = self.history();

            // Remove a history line if at maximum.
            if history.len() >= Self::HISTORY_MAX {
                history.pop_front();
            }

            // Add new history line.
            if free > 0 {
                history.push_back(line.clone());
            }
        }

        // Send the line in the terminal.  (The terminal is home, or the input would have been kept for later.)
        let terminal = self.0.terminal.lock().take();
        let Some(mut terminal) = terminal else { return };
        self.0.submitted.store(true, Ordering::Relaxed);
        terminal.set_line(line, echoed, aborted);

        // Jump to end of line.  (The newline is echoed when the response comes, if input is being echoed now; processing
        // the line may change that.)
        if !self.at_end() {
            self.end_of_line();
        }
        self.0.submitted_echo.store(self.echoing(), Ordering::Relaxed);

        // The line is processed while this editor carries on: it keeps whatever is typed, and whatever output arrives,
        // until the terminal comes home.
        attached.input_line(terminal, self.0.acknowledged.swap(0, Ordering::Relaxed));
    }

    // The terminal comes home, from the connection (for the first prompt) or with the response to an input line.
    // Display what was waiting for it, and start the next input line.
    //
    // Returns whether the connection is to be closed now (and whether to drain it first).
    pub fn home(&self, mut terminal: Terminal) -> Option<bool> {
        let entry = terminal.take_entry();
        let response = terminal.take_response();
        let close = terminal.take_close();
        let prompt = terminal.prompt().clone();
        let echo = terminal.echo();
        terminal.set_home(self.0.tx.clone());
        if let Some((width, height)) = self.0.new_size.lock().take() {
            terminal.set_new_width(width);
            terminal.set_new_height(height);
        }
        *self.0.terminal.lock() = Some(terminal);

        // Output which arrived while the terminal was away goes above the input line submitted, as it would have if
        // it had arrived while the line was being typed.
        let queued = std::mem::take(&mut *self.0.queued.lock());
        if !queued.is_empty() {
            self.undraw_input();
            for (output, acknowledge) in queued {
                output.output(self);
                if acknowledge {
                    self.timing_mark();
                }
            }
            self.redraw_input();
        }

        if self.0.submitted.swap(false, Ordering::Relaxed) {
            // Echo newline, if the line was echoed.
            if self.0.submitted_echo.load(Ordering::Relaxed) {
                self.output_char(NEWLINE);
            }

            self.set_point(0); // Wipe input line. (data intact)
            self.set_free(0);
            self.set_mark(None); // Wipe mark.
        }
        self.set_prompt(Text::default()); // Wipe prompt.

        // Display the response.  (If it was recorded in the session history, it is acknowledged like other output.)
        if let Some(entry) = entry {
            entry.output(self);
            self.timing_mark();
        }
        self.output(&response);

        // Start the next input line, unless the connection is about to be closed.
        self.set_do_echo(echo);
        if close.is_none() && !prompt.is_empty() {
            self.show_prompt(&prompt);
        }

        {
            let mut data = self.data();
            if data.len() > Self::INPUT_SIZE {
                // Drop buffer back to normal size.
                *data = vec![NULL; Self::INPUT_SIZE];
                self.set_point(0);
                self.set_free(0);
                self.set_mark(None);
            }
        }

        // (The connection is closed now if the response was the last thing to display.)
        close
    }

    // The terminal comes home.  Display what was waiting for it, and process the input received while it was away.
    pub fn terminal_home(&self, terminal: Terminal) -> Option<bool> {
        let close = self.home(terminal);
        if close.is_none() {
            self.replay_typeahead();
        }
        close
    }

    // Process the input which was received while the terminal was away, for as long as the terminal is home.
    pub fn replay_typeahead(&self) {
        while self.has_terminal() {
            let typed = self.0.typeahead.lock().pop_front();
            let Some(typed) = typed else { break };
            let echo = self.get_echo();
            self.typed(typed);

            // Until it was agreed that the server echoes input, the client did, so what was typed before that has been displayed
            // already.  But a line which isn't finished belongs to the server now, so it is drawn at the prompt.
            if matches!(typed, Typed::Echo(_)) && self.get_echo() && !echo {
                self.draw_line();
            }
        }
    }

    // Process a piece of input, or keep it until the terminal comes home.
    //
    // The connection's commands to erase are not keys: they act at once, whatever sequence of characters the editor
    // is in the middle of, and that sequence then carries on.
    pub fn typed(&self, typed: Typed) {
        if !self.has_terminal() {
            // Nothing can be edited or displayed while the terminal is away, so keep the input until it comes home.
            self.0.typeahead.lock().push_back(typed);
            return;
        }
        match typed {
            Typed::End => self.input_done(),
            Typed::AbortOutput => self.output_aborted(),
            _ if self.0.handed_over.load(Ordering::Relaxed) => {} // (There is nobody to type to.)
            Typed::HandOver => self.hand_over(),
            Typed::Char(n) => self.input_char(n),
            Typed::EraseChar => self.erase_char(),
            Typed::EraseLine => self.erase_line(),
            Typed::Interrupt => {
                if self.can_abort() {
                    self.abort_input();
                }
            }
            Typed::Echo(control) => self.0.echo.store(control as u8, Ordering::Relaxed),
        }
    }

    // Is any input waiting for the terminal to come home?
    pub fn has_typeahead(&self) -> bool {
        !self.0.typeahead.lock().is_empty()
    }

    // Insert character at point.
    pub fn insert_char(&self, ch: char) {
        if (ch >= SPACE && ch < DELETE) || (ch >= NBSP && ch <= Y_UMLAUT_LOWER) {
            let (point, free) = (self.0.point.load(Ordering::Relaxed), self.free());

            // Make room for the new character if necessary.
            if self.at_end() {
                // Insert character at point (end), echo if necessary.
                self.set_free(free + 1);
                self.data()[point] = ch;
                self.set_point(point + 1);
                self.echo_char(ch);
                if self.point_column() == 0 {
                    self.echo(" \x08"); // Force line wrapping.
                }
            } else {
                self.data().copy_within(point..free, point + 1);
                let free = free + 1;
                self.set_free(free);
                let mut lines = self.end_line() - self.point_line();
                let mut wrap = point as i32 - self.point_column();
                self.echo_codes(|t, out| t.insert_char(out)); // Insert character.
                while lines > 0 {
                    // Handle line wrapping.
                    lines -= 1;
                    // Go to the start of the next line and insert a character.
                    self.echo_codes(|t, out| {
                        out.push_str("\r\n");
                        t.insert_char(out);
                    });
                    wrap += self.width(); // Find wrapped character.
                    self.echo_char(if wrap < free as i32 { self.data_at(wrap as usize) } else { SPACE }); // Echo wrapped character.
                }
                if self.end_line() > self.point_line() {
                    // Move cursor back to point.
                    let columns = 1 - self.point_column();
                    let lines = self.end_line() - self.point_line();
                    self.echo_codes(|t, out| t.cursor_up(lines, out));
                    if columns > 0 {
                        self.echo_codes(|t, out| t.cursor_left(columns, out));
                    } else if columns < 0 {
                        let columns = -columns;
                        self.echo_codes(|t, out| t.cursor_right(columns, out));
                    }
                }
                // Insert character at point, echo if necessary.
                self.data()[point] = ch;
                self.set_point(point + 1);
                self.echo_char(ch);
                if self.point_column() == 0 {
                    // Force line wrapping.
                    self.echo_char(self.data_at(point + 1));
                    self.echo_char(BACKSPACE);
                }
            }
        } else {
            self.output_char(BELL);
        }
    }

    // Move point forward one character.
    pub fn forward_char(&self) {
        if !self.at_end() {
            self.set_point(self.0.point.load(Ordering::Relaxed) + 1); // Change point in buffer.
            if self.point_column() != 0 {
                // Advance cursor on current line.
                self.echo_codes(|t, out| t.cursor_right_one(out));
            } else {
                // Move to start of next screen line.
                self.echo("\r\n");
            }
        }
    }

    // Move point backward one character.
    pub fn backward_char(&self) {
        if self.point() != 0 {
            if self.point_column() != 0 {
                // Backspace on current screen line.
                self.echo_char(BACKSPACE);
            } else {
                // Move to end of previous screen line.
                let columns = self.width() - 1;
                self.echo_codes(|t, out| {
                    t.cursor_up_one(out);
                    t.cursor_right(columns, out);
                });
            }
            self.set_point(self.0.point.load(Ordering::Relaxed) - 1); // Change point in buffer.
        }
    }

    // Erase character before point.
    pub fn erase_char(&self) {
        if self.point() != 0 {
            self.backward_char();
            self.delete_char();
        }
    }

    // Delete character at point.
    pub fn delete_char(&self) {
        if self.end() != 0 && !self.at_end() {
            let (point, free) = (self.0.point.load(Ordering::Relaxed), self.free());

            self.echo_codes(|t, out| t.delete_char(out)); // Delete character.
            // Make room for the new character if necessary.
            if !self.at_end() {
                let mut lines = self.end_line() - self.point_line();
                let mut wrap = point as i32 - self.point_column();
                while lines > 0 {
                    // Handle line wrapping.
                    lines -= 1;
                    // Go to the end of the current line.
                    let columns = self.width() - 1;
                    self.echo_codes(|t, out| {
                        out.push('\r');
                        t.cursor_right(columns, out);
                    });
                    wrap += self.width(); // Find wrapped character.
                    self.echo_char(if wrap < free as i32 { self.data_at(wrap as usize) } else { SPACE }); // Echo wrapped character.
                    // Force line wrap and delete a character.
                    self.echo_codes(|t, out| {
                        out.push_str(" \x08");
                        t.delete_char(out);
                    });
                }
                if self.end_line() > self.point_line() {
                    // Move cursor back to point.
                    let columns = -self.point_column();
                    let lines = self.end_line() - self.point_line();
                    self.echo_codes(|t, out| t.cursor_up(lines, out));
                    if columns > 0 {
                        self.echo_codes(|t, out| t.cursor_left(columns, out));
                    } else if columns < 0 {
                        let columns = -columns;
                        self.echo_codes(|t, out| t.cursor_right(columns, out));
                    }
                }
            }
            self.set_free(free - 1);
            self.data().copy_within(point + 1..free, point);
        }
    }

    // Interaction two characters at point.
    pub fn transpose_chars(&self) {
        if self.point() == 0 || self.end() < 2 {
            self.output_char(BELL);
        } else {
            if self.at_end() {
                self.backward_char();
            }
            self.backward_char(); // Move back to the first character.
            let point = self.0.point.load(Ordering::Relaxed);
            self.data().swap(point, point + 1);
            self.echo_char(self.data_at(point));
            self.echo_char(self.data_at(point + 1));
            self.set_point(point + 2);
            if self.point_column() == 0 {
                // Force line wrapping.
                self.echo_char(if self.at_end() { SPACE } else { self.data_at(point + 2) });
                self.echo_char(BACKSPACE);
            }
        }
    }

    // Is point before the end of the input, at a character which is alphabetic (or not)?
    pub fn at_alpha(&self, alpha: bool) -> bool {
        self.0.point.load(Ordering::Relaxed) < self.free() && self.data_at(self.0.point.load(Ordering::Relaxed)).is_ascii_alphabetic() == alpha
    }

    // Is point after the start of the input, after a character which is alphabetic (or not)?
    pub fn after_alpha(&self, alpha: bool) -> bool {
        self.0.point.load(Ordering::Relaxed) > 0 && self.data_at(self.0.point.load(Ordering::Relaxed) - 1).is_ascii_alphabetic() == alpha
    }

    // Move point forward one word.
    pub fn forward_word(&self) {
        while self.at_alpha(false) {
            self.forward_char();
        }
        while self.at_alpha(true) {
            self.forward_char();
        }
    }

    // Move point backward one word.
    pub fn backward_word(&self) {
        while self.after_alpha(false) {
            self.backward_char();
        }
        while self.after_alpha(true) {
            self.backward_char();
        }
    }

    // Erase word before point.
    pub fn erase_word(&self) {
        while self.after_alpha(false) {
            self.erase_char();
        }
        while self.after_alpha(true) {
            self.erase_char();
        }
    }

    // Delete word at point.
    pub fn delete_word(&self) {
        while self.at_alpha(false) {
            self.delete_char();
        }
        while self.at_alpha(true) {
            self.delete_char();
        }
    }

    // Change the case of the character at point if necessary, echo it and advance point.
    pub fn change_case(&self, upper: bool) {
        let point = self.0.point.load(Ordering::Relaxed);
        let mut ch = self.data_at(point);
        if upper && ch.is_ascii_lowercase() {
            ch = ch.to_ascii_uppercase();
        } else if !upper && ch.is_ascii_uppercase() {
            ch = ch.to_ascii_lowercase();
        }
        self.data()[point] = ch;
        self.echo_char(ch);
        self.set_point(point + 1);
    }

    // Force line wrapping after changing the case of a word.
    pub fn wrap_word(&self) {
        if self.point_column() == 0 {
            // Force line wrapping.
            self.echo_char(if self.at_end() { SPACE } else { self.data_at(self.0.point.load(Ordering::Relaxed)) });
            self.echo_char(BACKSPACE);
        }
    }

    // Upcase word at point.
    pub fn upcase_word(&self) {
        while self.at_alpha(false) {
            self.forward_char();
        }
        while self.at_alpha(true) {
            self.change_case(true);
        }
        self.wrap_word();
    }

    // Downcase word at point.
    pub fn downcase_word(&self) {
        while self.at_alpha(false) {
            self.forward_char();
        }
        while self.at_alpha(true) {
            self.change_case(false);
        }
        self.wrap_word();
    }

    // Capitalize word at point.
    pub fn capitalize_word(&self) {
        while self.at_alpha(false) {
            self.forward_char();
        }
        if self.at_alpha(true) {
            self.change_case(true);
        }
        while self.at_alpha(true) {
            self.change_case(false);
        }
        self.wrap_word();
    }

    // Interaction two words at point.
    pub fn transpose_words(&self) {
        self.output_char(BELL);
    }

    // Make sure there's room for more in the buffer.
    pub fn make_room(&self) {
        let mut data = self.data();
        if self.free() >= data.len() {
            let n = data.len();
            data.resize(n + Self::INPUT_SIZE, NULL);
        }
    }

    // Process an input character.  (The connection has already taken out anything which belongs to its own protocol.)
    pub fn input_char(&self, n: char) {
        // Nothing can be edited or displayed while the terminal is away, so keep the input until it comes home.
        if !self.has_terminal() {
            self.0.typeahead.lock().push_back(Typed::Char(n));
            return;
        }

        self.make_room();

        // Character 255 is never part of a sequence, since it is also TELNET's command escape (a telnet client sends
        // it doubled to mean the character).  It is input as itself, which abandons any sequence in progress.
        if n == Y_UMLAUT_LOWER {
            self.set_state(EditorState::Data);
            self.insert_char(n);
            return;
        }

        let mut state = self.state();
        if state == EditorState::Return {
            // Throw away next character.
            self.set_state(EditorState::Data);
            if n == NULL || n == NEWLINE {
                return;
            }
            state = EditorState::Data;
        }

        match state {
            EditorState::Escape => match n {
                ESCAPE if self.can_abort() => self.abort_input(),
                '[' | 'O' => self.set_state(EditorState::CSI),
                CONTROL_L => {
                    self.undraw_input();
                    self.output_codes(|t, out| t.clear_screen(out));
                    self.redraw_input();
                    self.set_state(EditorState::Data);
                }
                'b' => {
                    self.backward_word();
                    self.set_state(EditorState::Data);
                }
                'c' => {
                    self.capitalize_word();
                    self.set_state(EditorState::Data);
                }
                'd' => {
                    self.delete_word();
                    self.set_state(EditorState::Data);
                }
                'f' => {
                    self.forward_word();
                    self.set_state(EditorState::Data);
                }
                'l' => {
                    self.downcase_word();
                    self.set_state(EditorState::Data);
                }
                't' => {
                    self.transpose_words();
                    self.set_state(EditorState::Data);
                }
                'u' => {
                    self.upcase_word();
                    self.set_state(EditorState::Data);
                }
                BACKSPACE | DELETE => {
                    self.erase_word();
                    self.set_state(EditorState::Data);
                }
                _ => {
                    self.output_char(BELL);
                    self.set_state(EditorState::Data);
                }
            },
            EditorState::CSI => {
                match n {
                    'A' => self.previous_line(),
                    'B' => self.next_line(),
                    'C' => self.forward_char(),
                    'D' => self.backward_char(),
                    _ => self.output_char(BELL),
                }
                self.set_state(EditorState::Data);
            }
            EditorState::ControlC => {
                // Compose character.
                self.set_state(EditorState::Data);
                match n {
                    // Extended compose sequences.
                    CONTROL_I => self.set_state(EditorState::ControlI),       // Compose Icelandic character.
                    CONTROL_L => self.set_state(EditorState::ControlL),       // Compose ligature.
                    CONTROL_O => self.set_state(EditorState::DegreeSign),     // Compose ring-accented character.
                    QUOTE => self.set_state(EditorState::Umlaut),             // Compose umlaut-accented character.
                    BACKQUOTE => self.set_state(EditorState::Backquote),      // Compose grave-accented character.
                    SINGLE_QUOTE => self.set_state(EditorState::AcuteAccent), // Compose acute-accented character.
                    CARAT => self.set_state(EditorState::Carat),              // Compose circumflex-accented character.
                    TILDE => self.set_state(EditorState::Tilde),              // Compose tilde-accented character.
                    SLASH => self.set_state(EditorState::Slash),              // Compose slash-accented character.
                    COMMA => self.set_state(EditorState::Cedilla),            // Compose cedilla-accented character.

                    // Simple compose sequences.
                    CONTROL_N => self.insert_char(NOT_SIGN),
                    CONTROL_U => self.insert_char(MICRO_SIGN),
                    CONTROL_Y => self.insert_char(YEN_SIGN),
                    SPACE => self.insert_char(NBSP),
                    EXCLAMATION => self.insert_char(INVERTED_EXCLAMATION),
                    POUND_SIGN => self.insert_char(POUND_STERLING),
                    DOLLAR_SIGN => self.insert_char(GENERAL_CURRENCY_SIGN),
                    PERIOD => self.insert_char(MIDDLE_DOT),
                    ONE => self.insert_char(SUPERSCRIPT_ONE),
                    TWO => self.insert_char(SUPERSCRIPT_TWO),
                    THREE => self.insert_char(SUPERSCRIPT_THREE),
                    PLUS => self.insert_char(PLUS_MINUS),
                    MINUS => self.insert_char(SOFT_HYPHEN),
                    LESS_THAN => self.insert_char(LEFT_ANGLE_QUOTE),
                    GREATER_THAN => self.insert_char(RIGHT_ANGLE_QUOTE),
                    QUESTION => self.insert_char(INVERTED_QUESTION),
                    'A' => self.insert_char(A_ACUTE),
                    'C' => self.insert_char(COPYRIGHT),
                    'E' => self.insert_char(E_ACUTE),
                    'F' => self.insert_char(FEMININE_ORDINAL),
                    'I' => self.insert_char(I_ACUTE),
                    'M' => self.insert_char(MASCULINE_ORDINAL),
                    'N' => self.insert_char(N_TILDE),
                    'O' => self.insert_char(O_ACUTE),
                    'P' => self.insert_char(PARAGRAPH_SIGN),
                    'R' => self.insert_char(REGISTERED_TRADEMARK),
                    'S' => self.insert_char(SECTION_SIGN),
                    'U' => self.insert_char(U_ACUTE),
                    'Y' => self.insert_char(Y_ACUTE),
                    'a' => self.insert_char(A_ACUTE_LOWER),
                    'c' => self.insert_char(CENT_SIGN),
                    'd' => self.insert_char(DEGREE_SIGN),
                    'e' => self.insert_char(E_ACUTE_LOWER),
                    'i' => self.insert_char(I_ACUTE_LOWER),
                    'n' => self.insert_char(N_TILDE_LOWER),
                    'o' => self.insert_char(O_ACUTE_LOWER),
                    'u' => self.insert_char(U_ACUTE_LOWER),
                    'x' => self.insert_char(MULTIPLY_SIGN),
                    'y' => self.insert_char(Y_ACUTE_LOWER),
                    VERTICAL_BAR => self.insert_char(BROKEN_VERTICAL_BAR),
                    UNDERSCORE => self.insert_char(MACRON_ACCENT),
                    _ => self.output_char(BELL),
                }
            }
            EditorState::ControlX => {
                // Command character.
                self.set_state(EditorState::Data);
                match n {
                    CONTROL_E => {
                        // Toggle remote echo.
                        self.change_echo(!self.get_echo());
                    }
                    _ => self.output_char(BELL),
                }
            }
            EditorState::Umlaut => {
                // Compose umlaut-accented character.
                match n {
                    QUOTE => self.insert_char(UMLAUT),
                    'A' => self.insert_char(A_UMLAUT),
                    'E' => self.insert_char(E_UMLAUT),
                    'I' => self.insert_char(I_UMLAUT),
                    'O' => self.insert_char(O_UMLAUT),
                    'U' => self.insert_char(U_UMLAUT),
                    'a' => self.insert_char(A_UMLAUT_LOWER),
                    'e' => self.insert_char(E_UMLAUT_LOWER),
                    'i' => self.insert_char(I_UMLAUT_LOWER),
                    'o' => self.insert_char(O_UMLAUT_LOWER),
                    'u' => self.insert_char(U_UMLAUT_LOWER),
                    'y' => self.insert_char(Y_UMLAUT_LOWER),
                    _ => self.output_char(BELL),
                }
                self.set_state(EditorState::Data);
            }
            EditorState::Backquote => {
                // Compose grave-accented character.
                match n {
                    BACKQUOTE => self.insert_char(BACKQUOTE),
                    'A' => self.insert_char(A_GRAVE),
                    'E' => self.insert_char(E_GRAVE),
                    'I' => self.insert_char(I_GRAVE),
                    'O' => self.insert_char(O_GRAVE),
                    'U' => self.insert_char(U_GRAVE),
                    'a' => self.insert_char(A_GRAVE_LOWER),
                    'e' => self.insert_char(E_GRAVE_LOWER),
                    'i' => self.insert_char(I_GRAVE_LOWER),
                    'o' => self.insert_char(O_GRAVE_LOWER),
                    'u' => self.insert_char(U_GRAVE_LOWER),
                    _ => self.output_char(BELL),
                }
                self.set_state(EditorState::Data);
            }
            EditorState::AcuteAccent => {
                // Compose acute-accented character.
                match n {
                    SINGLE_QUOTE => self.insert_char(ACUTE_ACCENT),
                    'A' => self.insert_char(A_ACUTE),
                    'E' => self.insert_char(E_ACUTE),
                    'I' => self.insert_char(I_ACUTE),
                    'O' => self.insert_char(O_ACUTE),
                    'U' => self.insert_char(U_ACUTE),
                    'Y' => self.insert_char(Y_ACUTE),
                    'a' => self.insert_char(A_ACUTE_LOWER),
                    'e' => self.insert_char(E_ACUTE_LOWER),
                    'i' => self.insert_char(I_ACUTE_LOWER),
                    'o' => self.insert_char(O_ACUTE_LOWER),
                    'u' => self.insert_char(U_ACUTE_LOWER),
                    'y' => self.insert_char(Y_ACUTE_LOWER),
                    _ => self.output_char(BELL),
                }
                self.set_state(EditorState::Data);
            }
            EditorState::Carat => {
                // Compose circumflex-accented character.
                match n {
                    CARAT => self.insert_char(CARAT),
                    'A' => self.insert_char(A_CIRCUMFLEX),
                    'E' => self.insert_char(E_CIRCUMFLEX),
                    'I' => self.insert_char(I_CIRCUMFLEX),
                    'O' => self.insert_char(O_CIRCUMFLEX),
                    'U' => self.insert_char(U_CIRCUMFLEX),
                    'a' => self.insert_char(A_CIRCUMFLEX_LOWER),
                    'e' => self.insert_char(E_CIRCUMFLEX_LOWER),
                    'i' => self.insert_char(I_CIRCUMFLEX_LOWER),
                    'o' => self.insert_char(O_CIRCUMFLEX_LOWER),
                    'u' => self.insert_char(U_CIRCUMFLEX_LOWER),
                    _ => self.output_char(BELL),
                }
                self.set_state(EditorState::Data);
            }
            EditorState::Tilde => {
                // Compose tilde-accented character.
                match n {
                    TILDE => self.insert_char(TILDE),
                    'A' => self.insert_char(A_TILDE),
                    'N' => self.insert_char(N_TILDE),
                    'O' => self.insert_char(O_TILDE),
                    'a' => self.insert_char(A_TILDE_LOWER),
                    'n' => self.insert_char(N_TILDE_LOWER),
                    'o' => self.insert_char(O_TILDE_LOWER),
                    _ => self.output_char(BELL),
                }
                self.set_state(EditorState::Data);
            }
            EditorState::DegreeSign => {
                // Compose ring-accented character.
                match n {
                    CONTROL_O | 'o' => self.insert_char(DEGREE_SIGN),
                    'A' => self.insert_char(A_RING),
                    'a' => self.insert_char(A_RING_LOWER),
                    _ => self.output_char(BELL),
                }
                self.set_state(EditorState::Data);
            }
            EditorState::Slash => {
                // Compose slash-accented character.
                match n {
                    SLASH => self.insert_char(DIVISION_SIGN),
                    TWO => self.insert_char(ONE_HALF),
                    THREE => self.insert_char(THREE_FOURTHS),
                    FOUR => self.insert_char(ONE_FOURTH),
                    'O' => self.insert_char(O_SLASH),
                    'o' => self.insert_char(O_SLASH_LOWER),
                    _ => self.output_char(BELL),
                }
                self.set_state(EditorState::Data);
            }
            EditorState::Cedilla => {
                // Compose cedilla-accented character.
                match n {
                    COMMA => self.insert_char(CEDILLA),
                    'C' => self.insert_char(C_CEDILLA),
                    'c' => self.insert_char(C_CEDILLA_LOWER),
                    _ => self.output_char(BELL),
                }
                self.set_state(EditorState::Data);
            }
            EditorState::ControlI => {
                // Compose Icelandic character.
                match n {
                    'E' => self.insert_char(ETH_ICELANDIC),
                    'T' => self.insert_char(THORN_ICELANDIC),
                    'e' => self.insert_char(ETH_ICELANDIC_LOWER),
                    't' => self.insert_char(THORN_ICELANDIC_LOWER),
                    _ => self.output_char(BELL),
                }
                self.set_state(EditorState::Data);
            }
            EditorState::ControlL => {
                // Compose ligature.
                match n {
                    'A' => self.insert_char(AE_LIGATURE),
                    'a' => self.insert_char(AE_LIGATURE_LOWER),
                    's' => self.insert_char(SZ_LIGATURE_LOWER),
                    _ => self.output_char(BELL),
                }
                self.set_state(EditorState::Data);
            }
            _ => {
                // Normal data.
                match n {
                    CONTROL_A => self.beginning_of_line(),
                    CONTROL_B => self.backward_char(),
                    CONTROL_C if self.can_abort() => self.abort_input(),
                    CONTROL_C => self.set_state(EditorState::ControlC), // Compose character.
                    CONTROL_D => {
                        if self.connection().is_some_and(|connection| connection.close_on_eof())
                            && self.0.point.load(Ordering::Relaxed) == self.free()
                            && self.free() == 0
                        {
                            // (Ask for this like anything else which closes the connection, so that it is done after
                            // the input before it.)
                            self.close(true);
                        } else {
                            self.delete_char();
                        }
                    }
                    CONTROL_E => self.end_of_line(),
                    CONTROL_F => self.forward_char(),
                    CONTROL_K => self.kill_line(),
                    CONTROL_L => {
                        self.undraw_input();
                        self.redraw_input();
                    }
                    CONTROL_N => self.next_line(),
                    CONTROL_P => self.previous_line(),
                    CONTROL_T => self.transpose_chars(),
                    CONTROL_U => self.erase_line(),
                    CONTROL_Y => self.yank(),
                    CONTROL_X => self.set_state(EditorState::ControlX), // Command character.
                    BACKSPACE | DELETE => self.erase_char(),
                    SEMICOLON => self.do_semicolon(),
                    COLON => self.do_colon(),
                    RETURN => {
                        self.set_state(EditorState::Return);
                        self.accept_input();
                    }
                    NEWLINE => self.accept_input(),
                    ESCAPE => self.set_state(EditorState::Escape),
                    CSI => self.set_state(EditorState::CSI),
                    _ => self.insert_char(n),
                }
            }
        }
    }
}

const fn assert_send_sync_static<T: Send + Sync + 'static>() {}
const _: () = {
    assert_send_sync_static::<EditorState>();
    assert_send_sync_static::<EditorMsg>();
    assert_send_sync_static::<Typed>();
    assert_send_sync_static::<EchoControl>();
    assert_send_sync_static::<Attached>();
    assert_send_sync_static::<Editor>();
    assert_send_sync_static::<EditorInner>();
};

#[cfg(test)]
mod tests {
    use super::*;

    // An editor with no connection: what it would display goes nowhere, but its input line can be examined.
    fn editor() -> Editor {
        let editor = Editor::new(Weak::new(), 0, TerminalConfig::default());
        editor.home(Terminal::new(Some(TerminalType::Ansi), TerminalConfig::default()));
        editor
    }

    fn type_in(editor: &Editor, input: &str) {
        for n in input.chars() {
            editor.input_char(n);
        }
    }

    // Get the input line and the point.
    fn line(editor: &Editor) -> (String, usize) {
        let free = editor.free();
        (editor.data()[..free].iter().collect(), editor.point() as usize)
    }

    // Input received while the terminal is away is kept, and processed when the terminal comes home.
    #[test]
    fn test_typeahead() {
        let editor = Editor::new(Weak::new(), 0, TerminalConfig::default());
        assert!(!editor.has_terminal());
        assert_eq!(editor.terminal_id(), None);
        type_in(&editor, "gue");
        assert!(editor.has_typeahead());
        assert_eq!(line(&editor), (String::new(), 0));

        let mut terminal = Terminal::new(Some(TerminalType::Ansi), TerminalConfig::default());
        terminal.set_prompt("login: ");
        let id = terminal.id();
        assert_eq!(editor.terminal_home(terminal), None);
        assert_eq!(editor.terminal_id(), Some(id));
        assert!(!editor.has_typeahead());
        assert_eq!(editor.prompt().to_string(), "login: ");
        assert_eq!(line(&editor), (String::from("gue"), 3));

        type_in(&editor, "st");
        assert_eq!(line(&editor), (String::from("guest"), 5));
    }

    #[test]
    fn test_insert_and_move() {
        let editor = editor();
        type_in(&editor, "ac");
        assert_eq!(line(&editor), (String::from("ac"), 2));

        editor.input_char(CONTROL_B);
        editor.input_char('b');
        assert_eq!(line(&editor), (String::from("abc"), 2));

        editor.input_char(CONTROL_A);
        assert!(editor.at_start());
        editor.input_char(CONTROL_F);
        assert_eq!(line(&editor).1, 1);
        editor.input_char(CONTROL_E);
        assert!(editor.at_end());
    }

    #[test]
    fn test_erase_and_delete() {
        let editor = editor();
        type_in(&editor, "abcd");
        editor.input_char(BACKSPACE);
        assert_eq!(line(&editor), (String::from("abc"), 3));
        editor.input_char(DELETE);
        assert_eq!(line(&editor), (String::from("ab"), 2));

        // Control-D deletes the character at point.  (At the start of an empty line it may close the connection
        // instead, which is up to the connection.)
        editor.input_char(CONTROL_A);
        editor.input_char(CONTROL_D);
        assert_eq!(line(&editor), (String::from("b"), 0));

        editor.input_char(CONTROL_U);
        assert_eq!(line(&editor), (String::new(), 0));
    }

    #[test]
    fn test_kill_and_yank() {
        let editor = editor();
        type_in(&editor, "hello world");
        for _ in 0..5 {
            editor.input_char(CONTROL_B);
        }
        editor.input_char(CONTROL_K);
        assert_eq!(line(&editor), (String::from("hello "), 6));

        editor.input_char(CONTROL_A);
        editor.input_char(CONTROL_Y);
        assert_eq!(line(&editor), (String::from("worldhello "), 5));
    }

    // The character after a carriage return is thrown away if it is a newline or a null, and is input otherwise.
    #[test]
    fn test_return() {
        let editor = editor();
        type_in(&editor, "ab");
        editor.input_char(RETURN);
        assert_eq!(editor.state(), EditorState::Return);
        editor.input_char(NEWLINE);
        assert_eq!(editor.state(), EditorState::Data);

        editor.input_char(RETURN);
        editor.input_char(NULL);
        assert_eq!(editor.state(), EditorState::Data);

        editor.input_char(RETURN);
        editor.input_char('c');
        assert_eq!(editor.state(), EditorState::Data);

        // (With no connection the line was never accepted, so it is still there.)
        assert_eq!(line(&editor), (String::from("abc"), 3));
    }

    #[test]
    fn test_escape_sequences() {
        let editor = editor();
        type_in(&editor, "one two");

        // Cursor left, as an escape sequence and as a CSI character.
        type_in(&editor, "\x1b[D");
        assert_eq!(line(&editor).1, 6);
        editor.input_char(CSI);
        editor.input_char('D');
        assert_eq!(line(&editor).1, 5);
        assert_eq!(editor.state(), EditorState::Data);

        // The editor keeps its place in a sequence between characters, so a sequence which the connection interrupts
        // (with a telnet command, which the editor never sees) resumes where it left off.
        editor.input_char(ESCAPE);
        assert_eq!(editor.state(), EditorState::Escape);
        editor.input_char('b');
        assert_eq!(line(&editor).1, 4);

        type_in(&editor, "\x1bu");
        assert_eq!(line(&editor), (String::from("one TWO"), 7));
    }

    #[test]
    fn test_compose() {
        let editor = editor();
        editor.input_char(CONTROL_C);
        assert_eq!(editor.state(), EditorState::ControlC);
        editor.input_char(QUOTE);
        assert_eq!(editor.state(), EditorState::Umlaut);
        editor.input_char('a');
        assert_eq!(editor.state(), EditorState::Data);
        assert_eq!(line(&editor), (String::from(A_UMLAUT_LOWER), 1));
    }

    // Characters which can't be displayed are not inserted.
    #[test]
    fn test_unprintable() {
        let editor = editor();
        editor.insert_char('\u{80}');
        editor.insert_char(DELETE);
        editor.insert_char(NULL);
        assert_eq!(line(&editor), (String::new(), 0));
        editor.insert_char(NBSP);
        assert_eq!(line(&editor), (String::from(NBSP), 1));
    }

    // The input line buffer grows as needed.
    #[test]
    fn test_long_line() {
        let editor = editor();
        let long = "x".repeat(Editor::INPUT_SIZE * 2 + 100);
        type_in(&editor, &long);
        assert_eq!(line(&editor), (long.clone(), long.len()));
        assert!(editor.data().len() > Editor::INPUT_SIZE * 2);
    }

    #[test]
    fn test_prompt_and_screen() {
        let editor = editor();
        assert_eq!(editor.terminal_type(), Some(TerminalType::Ansi));
        assert_eq!((editor.width(), editor.height()), (80, 24));

        // The input line starts after the prompt, and wraps at the width of the screen.
        editor.set_prompt("login: ");
        type_in(&editor, "guest");
        assert_eq!((editor.start(), editor.point_line(), editor.point_column()), (7, 0, 12));
        assert_eq!(editor.set_new_width(10), 10);
        assert_eq!((editor.point_line(), editor.point_column()), (1, 2));

        // A width which is too small is raised to the minimum, and zero means the default.
        assert_eq!(editor.set_new_width(3), 10);
        assert_eq!(editor.set_new_width(0), 80);
    }
}
