// -*- Rust -*-
//
// Telnet class interface and implementation.
//
// Copyright 1992-2026 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

// The telnet command and option codes keep their original names, to match
// the character constants they are used with.
use crate::VERSION;
use crate::atomic::{AtomicAbortHandleOption, AtomicLoginOption, AtomicNameOption, AtomicSessionOption};
use crate::constants::*;
use crate::editor::{Editor, EditorState};
use crate::login::Login;
use crate::name::Name;
use crate::outbuf::OutputBuffer;
use crate::output::MessageType;
use crate::phoenix::{SERVER, log, warn};
use crate::sendlist::Sendlist;
use crate::server::Server;
use crate::session::Session;
use crate::timestamp::Timestamp;
use crossbeam_utils::atomic::AtomicCell;
use parking_lot::{Mutex, MutexGuard};
use std::fmt;
use std::io::{self, ErrorKind};
use std::os::fd::{AsRawFd, RawFd};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU8, Ordering};
use std::time::Duration;
use tokio::io::Interest;
use tokio::net::TcpStream;
use tokio::sync::Notify;
use tokio::time::sleep;

// Telnet commands.
pub const TELNET_SUBNEGOTIATION_END: char = '\u{f0}';
pub const TELNET_NOP: char = '\u{f1}';
pub const TELNET_DATA_MARK: char = '\u{f2}';
pub const TELNET_BREAK: char = '\u{f3}';
pub const TELNET_INTERRUPT_PROCESS: char = '\u{f4}';
pub const TELNET_ABORT_OUTPUT: char = '\u{f5}';
pub const TELNET_ARE_YOU_THERE: char = '\u{f6}';
pub const TELNET_ERASE_CHARACTER: char = '\u{f7}';
pub const TELNET_ERASE_LINE: char = '\u{f8}';
pub const TELNET_GO_AHEAD: char = '\u{f9}';
pub const TELNET_SUBNEGOTIATION_BEGIN: char = '\u{fa}';
pub const TELNET_WILL: char = '\u{fb}';
pub const TELNET_WONT: char = '\u{fc}';
pub const TELNET_DO: char = '\u{fd}';
pub const TELNET_DONT: char = '\u{fe}';
pub const TELNET_IAC: char = '\u{ff}';

// Telnet options.
pub const TELNET_TRANSMIT_BINARY: char = '\x00';
pub const TELNET_ECHO: char = '\x01';
pub const TELNET_SUPPRESS_GO_AHEAD: char = '\x03';
pub const TELNET_TIMING_MARK: char = '\x06';
pub const TELNET_NAWS: char = '\x1f';

// Telnet options are stored in a single byte each, with bit 0 representing WILL or WON'T state and bit 1 representing
// DO or DON'T state.  The option is only enabled when both bits are set.

// Telnet option bits.
pub const TELNET_WILL_WONT: u8 = 1;
pub const TELNET_DO_DONT: u8 = 2;
pub const TELNET_ENABLED: u8 = TELNET_DO_DONT | TELNET_WILL_WONT;

// Telnet input states.
// Telnet input states.  (Data is anything which isn't part of a telnet command; it goes to the editor.)
repr_u8_enum! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum TelnetState {
        Data = 0,
        IAC = 1,
        Will = 2,
        Wont = 3,
        Do = 4,
        Dont = 5,
        SubnegotiationBegin = 6,
        SubnegotiationEnd = 7,
    }
    default = Data
}

// Telnet subnegotiation states.
repr_u8_enum! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum TelnetSubnegotiationState {
        Idle = 0,
        NawsWidthHigh = 1,
        NawsWidthLow = 2,
        NawsHeightHigh = 3,
        NawsHeightLow = 4,
        NawsDone = 5,
        Unknown = 6,
    }
    default = Idle
}

static COUNT: AtomicCell<i32> = AtomicCell::new(0); // Count of telnet connections. (global)

// I/O events selected for a connection.  (This replaces the fd_set bits used for select() by the C++ FDTable class.)
#[derive(Debug)]
pub struct Select {
    pub read: AtomicCell<bool>,  // selected for reading?
    pub write: AtomicCell<bool>, // selected for writing?
    pub changed: Notify,         // notified when selection changes
}

impl Select {
    pub const fn new() -> Self {
        Select { read: AtomicCell::new(false), write: AtomicCell::new(false), changed: Notify::const_new() }
    }

    pub fn set(&self, flag: &AtomicCell<bool>, value: bool) {
        if flag.swap(value) != value {
            self.changed.notify_one();
        }
    }

    // Selected for reading?
    pub fn reading(&self) -> bool {
        self.read.load()
    }

    // Selected for writing?
    pub fn writing(&self) -> bool {
        self.write.load()
    }

    // Get the I/O events currently selected, if any.
    pub fn interest(&self) -> Option<Interest> {
        match (self.reading(), self.writing()) {
            (true, true) => Some(Interest::READABLE | Interest::WRITABLE),
            (true, false) => Some(Interest::READABLE),
            (false, true) => Some(Interest::WRITABLE),
            (false, false) => None,
        }
    }

    // Wait until the selection changes.
    pub async fn changed(&self) {
        self.changed.notified().await;
    }
}

impl Default for Select {
    fn default() -> Self {
        Self::new()
    }
}

// Telnet handle.  (This is cheap to clone; all clones refer to the same connection.)
#[derive(Clone)]
pub struct Telnet(pub Arc<TelnetInner>);

// A telnet handle is formatted for debugging as a one-line summary, and not as the data of the connection, which refers
// to the session which refers back to it.
impl fmt::Debug for Telnet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let fd = self.fd();
        write!(f, "Telnet(fd {fd})")
    }
}

// What a connection is attached to: a login in progress, or a session.  (Input lines go to it, and it is told when its
// output has been acknowledged.)
#[derive(Debug, Clone)]
pub enum Attached {
    Login(Login),
    Session(Session),
}

impl Attached {
    // queue output byte
    pub fn output_char(&self, byte: char) {
        match self {
            Attached::Login(login) => login.output_char(byte),
            Attached::Session(session) => session.output_char(byte),
        }
    }

    // queue output data
    pub fn output(&self, buf: &str) {
        match self {
            Attached::Login(login) => login.output(buf),
            Attached::Session(session) => session.output(buf),
        }
    }

    // Enqueue output buffer.
    pub fn enqueue_output(&self) {
        match self {
            Attached::Login(login) => login.enqueue_output(),
            Attached::Session(session) => session.enqueue_output(),
        }
    }

    // Output acknowledgement.
    pub fn acknowledge_output(&self) {
        match self {
            Attached::Login(login) => login.acknowledge_output(),
            Attached::Session(session) => session.acknowledge_output(),
        }
    }

    // Output next output block.
    pub fn output_next(&self, telnet: &Telnet) -> bool {
        match self {
            Attached::Login(login) => login.output_next(telnet),
            Attached::Session(session) => session.output_next(telnet),
        }
    }

    // Process an input line.
    pub async fn handle_input(&self, line: &str) {
        match self {
            Attached::Login(login) => login.handle_input(line).await,
            Attached::Session(session) => session.handle_input(line).await,
        }
    }

    // Detach from specified telnet connection.
    pub fn detach(&self, telnet: &Telnet, intentional: bool) {
        match self {
            Attached::Login(login) => login.detach(telnet, intentional),
            Attached::Session(session) => session.detach(telnet, intentional),
        }
    }
}

// Connections are compared by identity.
impl PartialEq for Telnet {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for Telnet {}

// Data about a particular telnet connection.
#[derive(Debug)]
pub struct TelnetInner {
    pub server: Server,                         // server this connection belongs to
    pub editor: Editor,                         // line editor for this connection
    pub fd: AtomicI32,                          // file descriptor
    pub select: Select,                         // I/O events selected
    pub stream: Mutex<Option<Arc<TcpStream>>>,  // TCP connection
    pub naws_width: AtomicI32,                  // NAWS negotiated screen width
    pub naws_height: AtomicI32,                 // NAWS negotiated screen height
    pub login: AtomicLoginOption,               // link to login object, until logged in
    pub session: AtomicSessionOption,           // link to session object
    pub reply_to: AtomicNameOption,             // sender of last private message
    pub output_buffer: Mutex<OutputBuffer>,     // pending data output
    pub command_buffer: Mutex<OutputBuffer>,    // pending command output
    pub outstanding: AtomicI32,                 // outstanding acknowledgement count
    pub state: AtomicU8,                        // input state (0/\r/IAC/WILL/WONT/DO/DONT/SB)
    pub closing: AtomicBool,                    // connection closing?
    pub close_timeout: AtomicAbortHandleOption, // close timeout task
    pub close_on_eof: AtomicBool,               // close connection on EOF?
    pub acknowledge: AtomicBool,                // use telnet TIMING-MARK option?
    pub echo: AtomicU8,                         // ECHO option (local)
    pub lsga: AtomicU8,                         // SUPPRESS-GO-AHEAD option (local)
    pub rsga: AtomicU8,                         // SUPPRESS-GO-AHEAD option (remote)
    pub lbin: AtomicU8,                         // TRANSMIT-BINARY option (local)
    pub rbin: AtomicU8,                         // TRANSMIT-BINARY option (remote)
    pub naws: AtomicU8,                         // NAWS option (remote)
    // One-shot option callbacks: call check_options() when the reply to the option's initial negotiation arrives, then
    // disarm.  (The C++ called the function pointer and then set it to NULL.)
    pub echo_callback: AtomicBool, // ECHO callback (local)
    pub lsga_callback: AtomicBool, // SUPPRESS-GO-AHEAD callback (local)
    pub rsga_callback: AtomicBool, // SUPPRESS-GO-AHEAD callback (remote)
    pub lbin_callback: AtomicBool, // TRANSMIT-BINARY callback (local)
    pub rbin_callback: AtomicBool, // TRANSMIT-BINARY callback (remote)
    pub naws_callback: AtomicBool, // NAWS callback (remote)
    pub welcome_sent: AtomicBool,  // welcome banner sent?
    pub sb_state: AtomicU8,        // subnegotiation state
}

impl Telnet {
    pub const CLOSE_TIMEOUT_TIME: Duration = Duration::from_secs(10); // close timeout
    pub const BUF_SIZE: usize = 32768; // size of input buffer

    // Log calling host and port.
    pub fn log_caller(&self) {
        let Some(stream) = self.0.stream.lock().clone() else { return };

        let fd = self.fd();
        match stream.peer_addr() {
            Ok(saddr) => {
                let ip = saddr.ip();
                let port = saddr.port();
                log!("Accepted connection on fd #{fd} from {ip} port {port}.")
            }
            Err(e) => warn(&e, format_args!("Telnet::LogCaller(): getpeername()")),
        }
    }

    // queue output byte
    pub fn output_char(&self, byte: char) {
        let select = match byte {
            TELNET_IAC => self.output_buffer().out(&[TELNET_IAC as u8, TELNET_IAC as u8]), // command escape: double it
            RETURN => self.output_buffer().out(&[RETURN as u8, NULL as u8]),               // carriage return: send "\r\0"
            NEWLINE => self.output_buffer().out(&[RETURN as u8, NEWLINE as u8]),           // newline: send "\r\n"
            _ => self.output_buffer().out(&[byte as u8]),                                  // normal character: send it
        };
        if select {
            self.write_select();
        }
    }

    // queue output data
    pub fn output(&self, buf: &str) {
        let mut buf = buf.chars();

        let Some(byte) = buf.next() else { return }; // return if no data
        self.output_char(byte); // Handle WriteSelect().
        let mut output = self.output_buffer();
        for byte in buf {
            match byte {
                TELNET_IAC => output.out(&[TELNET_IAC as u8, TELNET_IAC as u8]), // command escape: double it
                RETURN => output.out(&[RETURN as u8, NULL as u8]),               // carriage return: send "\r\0"
                NEWLINE => output.out(&[RETURN as u8, NEWLINE as u8]),           // newline: send "\r\n"
                _ => output.out(&[byte as u8]),                                  // normal character: send it
            };
        }
    }

    // queue output data (with length)
    pub fn output_chars(&self, buf: &[char]) {
        let Some((&byte, buf)) = buf.split_first() else { return }; // return if no data
        self.output_char(byte); // Handle WriteSelect().
        let mut output = self.output_buffer();
        for &byte in buf {
            match byte {
                TELNET_IAC => output.out(&[TELNET_IAC as u8, TELNET_IAC as u8]), // command escape: double it
                RETURN => output.out(&[RETURN as u8, NULL as u8]),               // carriage return: send "\r\0"
                NEWLINE => output.out(&[RETURN as u8, NEWLINE as u8]),           // newline: send "\r\n"
                _ => output.out(&[byte as u8]),                                  // normal character: send it
            };
        }
    }

    // Queue command bytes. (together in one block)
    pub fn command(&self, bytes: &[char]) {
        let bytes: Vec<u8> = bytes.iter().map(|&byte| byte as u8).collect();
        self.write_select(); // Always write for command output.
        self.command_buffer().out(&bytes); // Queue command bytes.
    }

    // queue command data
    pub fn command_str(&self, buf: &str) {
        if buf.is_empty() {
            return; // return if no data
        }
        self.write_select(); // Always write for command output.
        let mut command = self.command_buffer();
        for byte in buf.chars() {
            command.out(&[byte as u8]);
        }
    }

    // Queue Telnet TIMING-MARK option.
    pub fn timing_mark(&self) {
        if self.acknowledge() {
            self.increment_outstanding();
            self.output_buffer().out(&[TELNET_IAC as u8, TELNET_DO as u8, TELNET_TIMING_MARK as u8]);
        }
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
                    for discussion in &to.discussions() {
                        if discussion.is_member(&session) && !discussion.is_public() {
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

                    for s in &to.sessions() {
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

                        for discussion in &to.discussions() {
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

            while p < text.len() && col < self.editor().width() - 4 {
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

    // Send welcome banner.
    pub fn welcome(&self) {
        if !self.welcome_sent() {
            self.output(&format!("\nWelcome to Phoenix! ({VERSION})\n\n"));
            self.set_welcome_sent(true);
        }
    }

    // Check the initial option negotiations and send the login prompt.  (This is the C++ Welcome() function; with
    // "force", the options are first set as they are assumed to be for a raw TCP connection.)
    pub async fn check_options(&self, force: bool) {
        if force {
            // Assume this is a raw TCP connection.
            self.0.lsga.store(TELNET_ENABLED, Ordering::Relaxed);
            self.0.rsga.store(TELNET_ENABLED, Ordering::Relaxed);
            self.0.lbin.store(TELNET_ENABLED, Ordering::Relaxed);
            self.0.rbin.store(TELNET_ENABLED, Ordering::Relaxed);
            self.0.echo.store(0, Ordering::Relaxed);
            self.0.naws.store(0, Ordering::Relaxed);
            self.output(concat!(
                "You don't appear to be running a telnet client.  Assuming raw ",
                "TCP connection.\n(Use C-x C-e to toggle remote echo if you ",
                "need it.)\n\n"
            ));
        } else {
            // Make sure we're done with required initial option negotiations.  Intentionally use == with bitfield mask
            // to test both bits at once.
            if self.lbin() == TELNET_WILL_WONT {
                return;
            }
            if self.rbin() == TELNET_DO_DONT {
                return;
            }
            if self.echo_option() == TELNET_WILL_WONT {
                return;
            }
        }

        // Only welcome once, even if other option negotiations finish later.
        self.0.lsga_callback.store(false, Ordering::Relaxed);
        self.0.rsga_callback.store(false, Ordering::Relaxed);
        self.0.lbin_callback.store(false, Ordering::Relaxed);
        self.0.rbin_callback.store(false, Ordering::Relaxed);
        self.0.echo_callback.store(false, Ordering::Relaxed);

        // Announce guest account.
        #[cfg(feature = "guest-access")]
        self.output("A \"guest\" account is available.\n\n");

        // Did the SUPPRESS-GO-AHEAD option work?  I don't care!

        // (Most of the world doesn't do Go Aheads right anyhow, so why bother?)

        // See if local TRANSMIT-BINARY option worked.
        if self.lbin() == 0 {
            // We were denied binary transmission.  Blow it off and do it anyhow.
            self.output("Binary output refused, but the refusal will be ignored...\n");
        }

        // See if remote TRANSMIT-BINARY option worked.
        if self.rbin() == 0 {
            // Client refuses to send binary data; that's okay.
            self.output("Binary input refused.  Use compose sequences as necessary.\n");
        }

        // See if TIMING-MARK option worked properly.
        if !self.acknowledge() {
            // Sigh.  Timing marks not acknowledged properly.  Inform the user.
            self.output("Sorry, your telnet client is broken.  Output may be lost by the network.\n\n");
        }

        // Warn if about to shut down or restart!
        if self.server().shutdown_handle().is_some() {
            if self.server().restarting() {
                self.output("*** This server is about to restart! ***\n\n");
            } else {
                self.output("*** This server is about to shut down! ***\n\n");
            }
        }

        // Initialize user input processing function, send login prompt.
        if let Some(login) = self.login() {
            login.init_input_function().await;
        }
    }

    // Send IAC WILL ECHO option sequence.
    pub fn will_echo(&self) {
        self.command(&[TELNET_IAC, TELNET_WILL, TELNET_ECHO]);
        self.0.echo.store(self.echo_option() | TELNET_WILL_WONT, Ordering::Relaxed);
    }

    // Send IAC WONT ECHO option sequence.
    pub fn wont_echo(&self) {
        self.command(&[TELNET_IAC, TELNET_WONT, TELNET_ECHO]);
        self.0.echo.store(self.echo_option() & !TELNET_WILL_WONT, Ordering::Relaxed);
    }

    // Send IAC WILL SUPPRESS-GO-AHEAD option sequence. (local)
    pub fn will_lsga(&self) {
        self.command(&[TELNET_IAC, TELNET_WILL, TELNET_SUPPRESS_GO_AHEAD]);
        self.0.lsga.store(self.lsga() | TELNET_WILL_WONT, Ordering::Relaxed);
    }

    // Send IAC WONT SUPPRESS-GO-AHEAD option sequence. (local)
    pub fn wont_lsga(&self) {
        self.command(&[TELNET_IAC, TELNET_WONT, TELNET_SUPPRESS_GO_AHEAD]);
        self.0.lsga.store(self.lsga() & !TELNET_WILL_WONT, Ordering::Relaxed);
    }

    // Send IAC DO SUPPRESS-GO-AHEAD option sequence. (remote)
    pub fn do_rsga(&self) {
        self.command(&[TELNET_IAC, TELNET_DO, TELNET_SUPPRESS_GO_AHEAD]);
        self.0.rsga.store(self.rsga() | TELNET_DO_DONT, Ordering::Relaxed);
    }

    // Send IAC DONT SUPPRESS-GO-AHEAD option sequence. (remote)
    pub fn dont_rsga(&self) {
        self.command(&[TELNET_IAC, TELNET_DONT, TELNET_SUPPRESS_GO_AHEAD]);
        self.0.rsga.store(self.rsga() & !TELNET_DO_DONT, Ordering::Relaxed);
    }

    // Send IAC WILL TRANSMIT-BINARY option sequence. (local)
    pub fn will_lbin(&self) {
        self.command(&[TELNET_IAC, TELNET_WILL, TELNET_TRANSMIT_BINARY]);
        self.0.lbin.store(self.lbin() | TELNET_WILL_WONT, Ordering::Relaxed);
    }

    // Send IAC WONT TRANSMIT-BINARY option sequence. (local)
    pub fn wont_lbin(&self) {
        self.command(&[TELNET_IAC, TELNET_WONT, TELNET_TRANSMIT_BINARY]);
        self.0.lbin.store(self.lbin() & !TELNET_WILL_WONT, Ordering::Relaxed);
    }

    // Send IAC DO TRANSMIT-BINARY option sequence. (remote)
    pub fn do_rbin(&self) {
        self.command(&[TELNET_IAC, TELNET_DO, TELNET_TRANSMIT_BINARY]);
        self.0.rbin.store(self.rbin() | TELNET_DO_DONT, Ordering::Relaxed);
    }

    // Send IAC DONT TRANSMIT-BINARY option sequence. (remote)
    pub fn dont_rbin(&self) {
        self.command(&[TELNET_IAC, TELNET_DONT, TELNET_TRANSMIT_BINARY]);
        self.0.rbin.store(self.rbin() & !TELNET_DO_DONT, Ordering::Relaxed);
    }

    // Send IAC DO NAWS option sequence.
    pub fn do_naws(&self) {
        self.command(&[TELNET_IAC, TELNET_DO, TELNET_NAWS]);
        self.0.naws.store(self.naws() | TELNET_DO_DONT, Ordering::Relaxed);
    }

    // Send IAC DONT NAWS option sequence.
    pub fn dont_naws(&self) {
        self.command(&[TELNET_IAC, TELNET_DONT, TELNET_NAWS]);
        self.0.naws.store(self.naws() & !TELNET_DO_DONT, Ordering::Relaxed);
    }

    // Get the server this connection belongs to.
    pub fn server(&self) -> Server {
        self.0.server.clone()
    }

    // Get the line editor for this connection.
    pub fn editor(&self) -> &Editor {
        &self.0.editor
    }

    // A line was entered.  If no reply to any of the initial option negotiations has arrived by now (every callback is
    // still armed), assume a raw TCP connection.  Returns true if that was decided by this line.
    pub async fn line_entered(&self) -> bool {
        if self.0.echo_callback.load(Ordering::Relaxed)
            && self.0.lsga_callback.load(Ordering::Relaxed)
            && self.0.rsga_callback.load(Ordering::Relaxed)
            && self.0.lbin_callback.load(Ordering::Relaxed)
            && self.0.rbin_callback.load(Ordering::Relaxed)
        {
            self.0.echo_callback.store(false, Ordering::Relaxed);
            self.0.lsga_callback.store(false, Ordering::Relaxed);
            self.0.rsga_callback.store(false, Ordering::Relaxed);
            self.0.lbin_callback.store(false, Ordering::Relaxed);
            self.0.rbin_callback.store(false, Ordering::Relaxed);
            self.0.naws_callback.store(false, Ordering::Relaxed);
            self.check_options(true).await;
            true
        } else {
            false
        }
    }

    // file descriptor
    pub fn fd(&self) -> RawFd {
        self.0.fd.load(Ordering::Relaxed)
    }

    // Get the session linked to this connection, if any.
    pub fn session(&self) -> Option<Session> {
        self.0.session.snapshot()
    }

    pub fn set_session(&self, value: Option<Session>) {
        self.0.session.set(value);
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

    pub fn naws_width(&self) -> i32 {
        self.0.naws_width.load(Ordering::Relaxed)
    }

    pub fn set_naws_width(&self, value: i32) {
        self.0.naws_width.store(value, Ordering::Relaxed);
    }

    pub fn naws_height(&self) -> i32 {
        self.0.naws_height.load(Ordering::Relaxed)
    }

    pub fn set_naws_height(&self, value: i32) {
        self.0.naws_height.store(value, Ordering::Relaxed);
    }

    pub fn reply_to(&self) -> Option<Name> {
        self.0.reply_to.snapshot()
    }

    pub fn set_reply_to(&self, value: Option<Name>) {
        self.0.reply_to.set(value);
    }

    // Get the pending data output.
    pub fn output_buffer(&self) -> MutexGuard<'_, OutputBuffer> {
        self.0.output_buffer.lock()
    }

    // Get the pending command output.
    pub fn command_buffer(&self) -> MutexGuard<'_, OutputBuffer> {
        self.0.command_buffer.lock()
    }

    pub fn outstanding(&self) -> i32 {
        self.0.outstanding.load(Ordering::Relaxed)
    }

    pub fn set_outstanding(&self, value: i32) {
        self.0.outstanding.store(value, Ordering::Relaxed);
    }

    // Increment the outstanding count.
    pub fn increment_outstanding(&self) {
        self.0.outstanding.fetch_add(1, Ordering::Relaxed);
    }

    // Decrement the outstanding count, unless it is zero.
    pub fn decrement_outstanding(&self) {
        self.0.outstanding.try_update(Ordering::Relaxed, Ordering::Relaxed, |x| if x > 0 { Some(x - 1) } else { None }).ok();
    }

    pub fn state(&self) -> TelnetState {
        TelnetState::from(self.0.state.load(Ordering::Relaxed))
    }

    pub fn set_state(&self, value: TelnetState) {
        self.0.state.store(value as u8, Ordering::Relaxed);
    }

    pub fn closing(&self) -> bool {
        self.0.closing.load(Ordering::Relaxed)
    }

    pub fn set_closing(&self, value: bool) {
        self.0.closing.store(value, Ordering::Relaxed);
    }

    pub fn close_on_eof(&self) -> bool {
        self.0.close_on_eof.load(Ordering::Relaxed)
    }

    pub fn set_close_on_eof(&self, value: bool) {
        self.0.close_on_eof.store(value, Ordering::Relaxed);
    }

    pub fn acknowledge(&self) -> bool {
        self.0.acknowledge.load(Ordering::Relaxed)
    }

    pub fn set_acknowledge(&self, value: bool) {
        self.0.acknowledge.store(value, Ordering::Relaxed);
    }

    pub fn welcome_sent(&self) -> bool {
        self.0.welcome_sent.load(Ordering::Relaxed)
    }

    pub fn set_welcome_sent(&self, value: bool) {
        self.0.welcome_sent.store(value, Ordering::Relaxed);
    }

    // Get the state of the ECHO option. (local)
    pub fn echo_option(&self) -> u8 {
        self.0.echo.load(Ordering::Relaxed)
    }

    // Get the state of the SUPPRESS-GO-AHEAD option. (local)
    pub fn lsga(&self) -> u8 {
        self.0.lsga.load(Ordering::Relaxed)
    }

    // Get the state of the SUPPRESS-GO-AHEAD option. (remote)
    pub fn rsga(&self) -> u8 {
        self.0.rsga.load(Ordering::Relaxed)
    }

    // Get the state of the TRANSMIT-BINARY option. (local)
    pub fn lbin(&self) -> u8 {
        self.0.lbin.load(Ordering::Relaxed)
    }

    // Get the state of the TRANSMIT-BINARY option. (remote)
    pub fn rbin(&self) -> u8 {
        self.0.rbin.load(Ordering::Relaxed)
    }

    // Get the state of the NAWS option. (remote)
    pub fn naws(&self) -> u8 {
        self.0.naws.load(Ordering::Relaxed)
    }

    pub fn sb_state(&self) -> TelnetSubnegotiationState {
        TelnetSubnegotiationState::from(self.0.sb_state.load(Ordering::Relaxed))
    }

    pub fn set_sb_state(&self, value: TelnetSubnegotiationState) {
        self.0.sb_state.store(value as u8, Ordering::Relaxed);
    }

    // Telnet constructor.
    pub fn new(server: &Server, stream: TcpStream) -> Self {
        // (The editor refers back to its connection.)
        let telnet = Telnet(Arc::new_cyclic(|telnet| TelnetInner {
            server: server.clone(),
            editor: Editor::new(telnet.clone()),
            fd: AtomicI32::new(stream.as_raw_fd()), // Accepted TCP connection.
            select: Select::new(),
            stream: Mutex::new(Some(Arc::new(stream))),
            naws_width: AtomicI32::new(0),  // No NAWS subnegotiation yet.
            naws_height: AtomicI32::new(0), // No NAWS subnegotiation yet.
            login: AtomicLoginOption::new(None),
            session: AtomicSessionOption::new(None),
            reply_to: AtomicNameOption::new(None), // No last sender.
            output_buffer: Mutex::new(OutputBuffer::new()),
            command_buffer: Mutex::new(OutputBuffer::new()),
            outstanding: AtomicI32::new(0),
            state: AtomicU8::new(TelnetState::Data as u8),                  // telnet input state = 0 (data)
            closing: AtomicBool::new(false),                                // connection not closing
            close_timeout: AtomicAbortHandleOption::new(None),              // no close timeout
            close_on_eof: AtomicBool::new(true),                            // close on EOF
            acknowledge: AtomicBool::new(false),                            // Test TIMING-MARK option before use.
            echo: AtomicU8::new(0),                                         // ECHO option off (local)
            lsga: AtomicU8::new(0),                                         // SUPPRESS-GO-AHEAD option off (local)
            rsga: AtomicU8::new(0),                                         // SUPPRESS-GO-AHEAD option off (remote)
            lbin: AtomicU8::new(0),                                         // TRANSMIT-BINARY option off (local)
            rbin: AtomicU8::new(0),                                         // TRANSMIT-BINARY option off (remote)
            naws: AtomicU8::new(0),                                         // NAWS option off (remote)
            echo_callback: AtomicBool::new(false),                          // no ECHO callback (local)
            lsga_callback: AtomicBool::new(false),                          // no SUPPRESS-GO-AHEAD callback (local)
            rsga_callback: AtomicBool::new(false),                          // no SUPPRESS-GO-AHEAD callback (remote)
            lbin_callback: AtomicBool::new(false),                          // no TRANSMIT-BINARY callback (local)
            rbin_callback: AtomicBool::new(false),                          // no TRANSMIT-BINARY callback (remote)
            naws_callback: AtomicBool::new(false),                          // no NAWS callback (remote)
            welcome_sent: AtomicBool::new(false),                           // welcome banner not sent yet
            sb_state: AtomicU8::new(TelnetSubnegotiationState::Idle as u8), // telnet subnegotiation state = idle
        }));

        COUNT.fetch_add(1); // Increment connection count.

        telnet.log_caller(); // Log calling host and port.

        let login = Login::new(server, &telnet); // Create a new Login for this connection.
        telnet.0.login.set(Some(login.clone()));

        telnet.read_select(); // Select new connection for reading.

        login.reset_login_timeout(); // Reset login timeout.

        // Initiate TELNET protocol option negotiations.
        telnet.init_telnet_options();

        telnet
    }

    // Initiate TELNET protocol option negotiations.
    pub fn init_telnet_options(&self) {
        // Test TIMING-MARK option before sending initial option negotions.
        self.command(&[TELNET_IAC, TELNET_DO, TELNET_TIMING_MARK]);
        self.command(&[TELNET_IAC, TELNET_DO, TELNET_TIMING_MARK]);
        self.set_outstanding(2); // Two outstanding acknowledgements.

        // Start initial options negotiations, arming each option's one-shot callback.  NAWS is requested but gets no
        // callback, as in the C++: its reply often arrives after the required options are settled, and must not repeat
        // the check.
        self.0.lsga_callback.store(true, Ordering::Relaxed);
        self.will_lsga(); // Send IAC WILL SUPPRESS-GO-AHEAD option sequence. (local)
        self.0.rsga_callback.store(true, Ordering::Relaxed);
        self.do_rsga(); // Send IAC DO SUPPRESS-GO-AHEAD option sequence. (remote)
        self.0.lbin_callback.store(true, Ordering::Relaxed);
        self.will_lbin(); // Send IAC WILL TRANSMIT-BINARY option sequence. (local)
        self.0.rbin_callback.store(true, Ordering::Relaxed);
        self.do_rbin(); // Send IAC DO TRANSMIT-BINARY option sequence. (remote)
        self.0.echo_callback.store(true, Ordering::Relaxed);
        self.will_echo(); // Send IAC WILL ECHO option sequence.
        self.do_naws(); // Send IAC DO NAWS option sequence.

        // Send welcome banner.
        self.welcome();
    }

    // Count of telnet connections.
    pub fn count() -> i32 {
        COUNT.load()
    }

    pub fn get_echo(&self) -> bool {
        self.echo_option() == TELNET_ENABLED
    }

    pub fn set_echo(&self, flag: bool) {
        self.0.echo.store(if flag { TELNET_ENABLED } else { 0 }, Ordering::Relaxed);
    }

    // Close telnet connection.
    pub fn close(&self, drain: bool) {
        self.set_closing(true); // Closing intentionally.
        if !self.output_buffer().is_empty() && drain {
            // Drain connection, then close.
            self.editor().set_do_echo(false);
            if self.acknowledge() {
                self.timing_mark(); // Send final acknowledgement.
            } else {
                while let Some(attached) = self.attached() {
                    if !attached.output_next(self) {
                        break;
                    }
                    attached.acknowledge_output();
                }
            }
            self.write_select();

            // Detach associated login or session.
            if let Some(attached) = self.attached() {
                attached.detach(self, self.closing());
            }
            self.set_login(None);
            let session = self.session();
            self.set_session(None);
            drop(session);
        } else {
            // No output pending, close immediately.
            self.closed();
        }
    }

    // Connection is closed.
    pub fn closed(&self) {
        // Cancel close timeout, if any.  (The login timeout is cancelled when the login is closed.)
        if let Some(handle) = self.0.close_timeout.swap(None) {
            handle.abort();
        }

        // Detach associated login or session.
        if let Some(attached) = self.attached() {
            attached.detach(self, self.closing());
        }
        self.set_login(None);
        let session = self.session();
        self.set_session(None);
        drop(session);

        // (The input line buffer is kept, but no more input will be processed.)

        if self.fd() == -1 {
            return; // Skip the rest if there's no connection.
        }

        self.server().closed(self.fd()); // Remove from the server's connections.
        let stream = self.0.stream.lock().take(); // Close connection.
        drop(stream);
        self.no_read_select(); // Don't select closed connections!
        self.no_write_select();
        self.command_buffer().reset(); // Destroy command output buffer.
        self.output_buffer().reset(); // Destroy data output buffer.
        COUNT.fetch_sub(1); // Decrement connection count.
        self.0.fd.store(-1, Ordering::Relaxed); // Connection is closed.
    }

    // Telnet stream can input data.
    pub async fn input_ready(&self) {
        let mut buf = [0u8; Self::BUF_SIZE];

        let Some(stream) = self.0.stream.lock().clone() else { return };
        let from_end = match stream.try_read(&mut buf) {
            Err(e) => {
                match e.kind() {
                    ErrorKind::WouldBlock | ErrorKind::Interrupted => {}
                    ErrorKind::ConnectionReset | ErrorKind::TimedOut => self.closed(),
                    _ => {
                        let fd = self.fd();
                        warn(&e, format_args!("Telnet::InputReady(): read(fd = {fd})"));
                        self.closed();
                    }
                }
                return;
            }
            Ok(0) => {
                self.closed();
                return;
            }
            Ok(n) => {
                Self::quick_ack(&stream); // Acknowledge this input at once.
                n
            }
        };

        let mut from = 0;
        while from < from_end {
            // Stop if the connection was closed while processing the input.
            if self.fd() == -1 {
                return;
            }

            let n = char::from(buf[from]);
            from += 1;
            let state = self.state();

            match state {
                TelnetState::IAC => match n {
                    TELNET_ABORT_OUTPUT => {
                        // Abort all output data.
                        self.output_buffer().reset();
                        self.set_state(TelnetState::Data);
                    }
                    TELNET_ARE_YOU_THERE => {
                        // Are we here?  Yes!  Queue confirmation to command queue, to be output as soon as possible.
                        self.command_str("\r\n[Yes]\r\n");
                        self.set_state(TelnetState::Data);
                    }
                    TELNET_ERASE_CHARACTER => {
                        // Erase last input character.
                        self.editor().erase_char();
                        self.set_state(TelnetState::Data);
                    }
                    TELNET_ERASE_LINE => {
                        // Erase current input line.
                        self.editor().erase_line();
                        self.set_state(TelnetState::Data);
                    }
                    // Option negotiation/subnegotiation.  Remember which type.
                    TELNET_WILL => self.set_state(TelnetState::Will),
                    TELNET_WONT => self.set_state(TelnetState::Wont),
                    TELNET_DO => self.set_state(TelnetState::Do),
                    TELNET_DONT => self.set_state(TelnetState::Dont),
                    TELNET_SUBNEGOTIATION_BEGIN => self.set_state(TelnetState::SubnegotiationBegin),
                    TELNET_IAC => {
                        // Escaped (doubled) TelnetIAC is data.  (This abandons any interrupted editing sequence.)
                        self.editor().set_state(EditorState::Data);
                        self.editor().make_room();
                        self.editor().insert_char(TELNET_IAC);
                        self.set_state(TelnetState::Data);
                    }
                    _ => {
                        // Ignore any other telnet command.
                        self.set_state(TelnetState::Data);
                    }
                },
                TelnetState::Will | TelnetState::Wont => {
                    // Negotiate remote option.
                    match n {
                        TELNET_TRANSMIT_BINARY => {
                            if state == TelnetState::Will {
                                self.0.rbin.store(self.rbin() | TELNET_WILL_WONT, Ordering::Relaxed);
                                if self.rbin() & TELNET_DO_DONT == 0 {
                                    // Turn on TRANSMIT-BINARY option.
                                    self.0.rbin.store(self.rbin() | TELNET_DO_DONT, Ordering::Relaxed);
                                    self.command(&[TELNET_IAC, TELNET_DO, TELNET_TRANSMIT_BINARY]);

                                    // Me, too!
                                    if self.lbin() == 0 {
                                        self.will_lbin();
                                    }
                                }
                            } else {
                                self.0.rbin.store(self.rbin() & !TELNET_WILL_WONT, Ordering::Relaxed);
                                if self.rbin() & TELNET_DO_DONT != 0 {
                                    // Turn off TRANSMIT-BINARY option.
                                    self.0.rbin.store(self.rbin() & !TELNET_DO_DONT, Ordering::Relaxed);
                                    self.command(&[TELNET_IAC, TELNET_DONT, TELNET_TRANSMIT_BINARY]);
                                }
                            }
                            // Invoke this option's one-shot callback, if still armed.
                            if self.0.rbin_callback.swap(false, Ordering::Relaxed) {
                                self.check_options(false).await;
                            }
                        }
                        TELNET_SUPPRESS_GO_AHEAD => {
                            if state == TelnetState::Will {
                                self.0.rsga.store(self.rsga() | TELNET_WILL_WONT, Ordering::Relaxed);
                                if self.rsga() & TELNET_DO_DONT == 0 {
                                    // Turn on SUPPRESS-GO-AHEAD option.
                                    self.0.rsga.store(self.rsga() | TELNET_DO_DONT, Ordering::Relaxed);
                                    self.command(&[TELNET_IAC, TELNET_DO, TELNET_SUPPRESS_GO_AHEAD]);

                                    // Me, too!
                                    if self.lsga() == 0 {
                                        self.will_lsga();
                                    }
                                }
                            } else {
                                self.0.rsga.store(self.rsga() & !TELNET_WILL_WONT, Ordering::Relaxed);
                                if self.rsga() & TELNET_DO_DONT != 0 {
                                    // Turn off SUPPRESS-GO-AHEAD option.
                                    self.0.rsga.store(self.rsga() & !TELNET_DO_DONT, Ordering::Relaxed);
                                    self.command(&[TELNET_IAC, TELNET_DONT, TELNET_SUPPRESS_GO_AHEAD]);
                                }
                            }
                            // Invoke this option's one-shot callback, if still armed.
                            if self.0.rsga_callback.swap(false, Ordering::Relaxed) {
                                self.check_options(false).await;
                            }
                        }
                        TELNET_NAWS => {
                            if state == TelnetState::Will {
                                self.0.naws.store(self.naws() | TELNET_WILL_WONT, Ordering::Relaxed);
                                if self.naws() & TELNET_DO_DONT == 0 {
                                    // Turn on NAWS option.
                                    self.0.naws.store(self.naws() | TELNET_DO_DONT, Ordering::Relaxed);
                                    self.command(&[TELNET_IAC, TELNET_DO, TELNET_NAWS]);
                                }
                            } else {
                                self.0.naws.store(self.naws() & !TELNET_WILL_WONT, Ordering::Relaxed);
                                if self.naws() & TELNET_DO_DONT != 0 {
                                    // Turn off NAWS option.
                                    self.0.naws.store(self.naws() & !TELNET_DO_DONT, Ordering::Relaxed);
                                    self.command(&[TELNET_IAC, TELNET_DONT, TELNET_NAWS]);
                                }
                            }
                            // Invoke this option's one-shot callback, if still armed.
                            if self.0.naws_callback.swap(false, Ordering::Relaxed) {
                                self.check_options(false).await;
                            }
                        }
                        TELNET_TIMING_MARK => {
                            self.decrement_outstanding();
                            if self.acknowledge()
                                && let Some(attached) = self.attached()
                            {
                                attached.acknowledge_output();
                            }
                            if self.outstanding() == 0 {
                                self.set_acknowledge(true);
                            }
                        }
                        _ => {
                            // Don't know this option, refuse it.
                            if state == TelnetState::Will {
                                self.command(&[TELNET_IAC, TELNET_DONT, n]);
                            }
                        }
                    }
                    self.set_state(TelnetState::Data);
                }
                TelnetState::Do | TelnetState::Dont => {
                    // Negotiate local option.
                    match n {
                        TELNET_TRANSMIT_BINARY => {
                            if state == TelnetState::Do {
                                self.0.lbin.store(self.lbin() | TELNET_DO_DONT, Ordering::Relaxed);
                                if self.lbin() & TELNET_WILL_WONT == 0 {
                                    // Turn on TRANSMIT-BINARY option.
                                    self.0.lbin.store(self.lbin() | TELNET_WILL_WONT, Ordering::Relaxed);
                                    self.command(&[TELNET_IAC, TELNET_WILL, TELNET_TRANSMIT_BINARY]);

                                    // You can too.
                                    if self.rbin() == 0 {
                                        self.do_rbin();
                                    }
                                }
                            } else {
                                self.0.lbin.store(self.lbin() & !TELNET_DO_DONT, Ordering::Relaxed);
                                if self.lbin() & TELNET_WILL_WONT != 0 {
                                    // Turn off TRANSMIT-BINARY option.
                                    self.0.lbin.store(self.lbin() & !TELNET_WILL_WONT, Ordering::Relaxed);
                                    self.command(&[TELNET_IAC, TELNET_WONT, TELNET_TRANSMIT_BINARY]);
                                }
                            }
                            // Invoke this option's one-shot callback, if still armed.
                            if self.0.lbin_callback.swap(false, Ordering::Relaxed) {
                                self.check_options(false).await;
                            }
                        }
                        TELNET_ECHO => {
                            if state == TelnetState::Do {
                                self.0.echo.store(self.echo_option() | TELNET_DO_DONT, Ordering::Relaxed);
                                if self.echo_option() & TELNET_WILL_WONT == 0 {
                                    // Turn on ECHO option.
                                    self.0.echo.store(self.echo_option() | TELNET_WILL_WONT, Ordering::Relaxed);
                                    self.command(&[TELNET_IAC, TELNET_WILL, TELNET_ECHO]);
                                }
                            } else {
                                self.0.echo.store(self.echo_option() & !TELNET_DO_DONT, Ordering::Relaxed);
                                if self.echo_option() & TELNET_WILL_WONT != 0 {
                                    // Turn off ECHO option.
                                    self.0.echo.store(self.echo_option() & !TELNET_WILL_WONT, Ordering::Relaxed);
                                    self.command(&[TELNET_IAC, TELNET_WONT, TELNET_ECHO]);
                                }
                            }
                            // Invoke this option's one-shot callback, if still armed.
                            if self.0.echo_callback.swap(false, Ordering::Relaxed) {
                                self.check_options(false).await;
                            }
                        }
                        TELNET_SUPPRESS_GO_AHEAD => {
                            if state == TelnetState::Do {
                                self.0.lsga.store(self.lsga() | TELNET_DO_DONT, Ordering::Relaxed);
                                if self.lsga() & TELNET_WILL_WONT == 0 {
                                    // Turn on SUPPRESS-GO-AHEAD option.
                                    self.0.lsga.store(self.lsga() | TELNET_WILL_WONT, Ordering::Relaxed);
                                    self.command(&[TELNET_IAC, TELNET_WILL, TELNET_SUPPRESS_GO_AHEAD]);

                                    // You can too.
                                    if self.rsga() == 0 {
                                        self.do_rsga();
                                    }
                                }
                            } else {
                                self.0.lsga.store(self.lsga() & !TELNET_DO_DONT, Ordering::Relaxed);
                                if self.lsga() & TELNET_WILL_WONT != 0 {
                                    // Turn off SUPPRESS-GO-AHEAD option.
                                    self.0.lsga.store(self.lsga() & !TELNET_WILL_WONT, Ordering::Relaxed);
                                    self.command(&[TELNET_IAC, TELNET_WONT, TELNET_SUPPRESS_GO_AHEAD]);
                                }
                            }
                            // Invoke this option's one-shot callback, if still armed.
                            if self.0.lsga_callback.swap(false, Ordering::Relaxed) {
                                self.check_options(false).await;
                            }
                        }
                        _ => {
                            // Don't know this option, refuse it.
                            if state == TelnetState::Do {
                                self.command(&[TELNET_IAC, TELNET_WONT, n]);
                            }
                        }
                    }
                    self.set_state(TelnetState::Data);
                }
                TelnetState::SubnegotiationBegin | TelnetState::SubnegotiationEnd => {
                    // Process option subnegotiation sequence.
                    if state == TelnetState::SubnegotiationBegin && n == TELNET_IAC {
                        // Watch for IAC in subnegotiation sequence.
                        self.set_state(TelnetState::SubnegotiationEnd);
                        continue;
                    } else if state == TelnetState::SubnegotiationEnd {
                        // Received IAC during subnegotiation sequence, check for SE.
                        if n == TELNET_SUBNEGOTIATION_END {
                            // Subnegotiation sequence is complete.
                            match self.sb_state() {
                                TelnetSubnegotiationState::NawsDone => {
                                    // NAWS subnegotiation was successful; set the new size.
                                    self.editor().set_new_width(self.naws_width());
                                    self.editor().set_new_height(self.naws_height());
                                }
                                _ => {
                                    // Subnegotiation was unsuccessful; do nothing.
                                }
                            }
                            self.set_state(TelnetState::Data);
                            self.set_sb_state(TelnetSubnegotiationState::Idle);
                            continue;
                        } else {
                            // Return to subnegotiation sequence processing.
                            self.set_state(TelnetState::SubnegotiationBegin);
                        }

                        // Allow doubled IAC to fall through as data, ignore others.
                        if n != TELNET_IAC {
                            continue;
                        }
                    }

                    // Process subnegotiation data.
                    match self.sb_state() {
                        TelnetSubnegotiationState::Idle => {
                            // Get subnegotiation option.
                            match n {
                                TELNET_NAWS => {
                                    // NAWS subnegotiation started.
                                    self.set_sb_state(TelnetSubnegotiationState::NawsWidthHigh);
                                }
                                _ => {
                                    // Unknown option subnegotiation started; ignore it.
                                    self.set_sb_state(TelnetSubnegotiationState::Unknown);
                                }
                            }
                        }
                        TelnetSubnegotiationState::NawsWidthHigh => {
                            // Get high byte of terminal width.
                            self.set_naws_width(n as i32 * 256);
                            self.set_sb_state(TelnetSubnegotiationState::NawsWidthLow);
                        }
                        TelnetSubnegotiationState::NawsWidthLow => {
                            // Get low byte of terminal width.
                            self.set_naws_width(self.naws_width() + n as i32);
                            self.set_sb_state(TelnetSubnegotiationState::NawsHeightHigh);
                        }
                        TelnetSubnegotiationState::NawsHeightHigh => {
                            // Get high byte of terminal height.
                            self.set_naws_height(n as i32 * 256);
                            self.set_sb_state(TelnetSubnegotiationState::NawsHeightLow);
                        }
                        TelnetSubnegotiationState::NawsHeightLow => {
                            // Get low byte of terminal height.
                            self.set_naws_height(self.naws_height() + n as i32);
                            self.set_sb_state(TelnetSubnegotiationState::NawsDone);
                        }
                        _ => {
                            // Ignore subnegotiation data in other states.
                        }
                    }
                }
                TelnetState::Data => {
                    if n == TELNET_IAC {
                        // Telnet commands can appear anywhere in the input, even in the middle of an editing sequence
                        // (such as an escape sequence or a compose sequence).  The editor keeps its own state, so the
                        // sequence resumes after the command.
                        self.set_state(TelnetState::IAC);
                    } else {
                        self.editor().input_char(n).await;
                    }
                }
            }
        }
        if self.closing() && self.outstanding() == 0 && self.command_buffer().is_empty() && self.output_buffer().is_empty() {
            self.closed();
        }
    }

    // Write the first block of an output buffer to the connection, if any.
    pub fn write_block(stream: &TcpStream, buffer: &Mutex<OutputBuffer>) -> Option<io::Result<usize>> {
        let mut buffer = buffer.lock();
        let block = buffer.head()?;
        let result = stream.try_write(block.data());
        if let Ok(n) = result {
            block.data += n;
            if block.data >= block.free {
                buffer.remove_head();
            }
        }
        Some(result)
    }

    // Telnet stream can output data.
    pub fn output_ready(&self) {
        let Some(stream) = self.0.stream.lock().clone() else { return };

        // Send command data, if any.
        while let Some(result) = Self::write_block(&stream, &self.0.command_buffer) {
            if let Err(e) = result {
                match e.kind() {
                    ErrorKind::WouldBlock | ErrorKind::Interrupted => {}
                    ErrorKind::ConnectionReset | ErrorKind::TimedOut => self.closed(),
                    _ => {
                        let fd = self.fd();
                        warn(&e, format_args!("Telnet::OutputReady(): write(fd = {fd})"));
                        self.closed();
                    }
                }
                return;
            }
        }

        // Send user data, if any.
        while !self.output_buffer().is_empty() {
            while let Some(result) = Self::write_block(&stream, &self.0.output_buffer) {
                if let Err(e) = result {
                    match e.kind() {
                        ErrorKind::WouldBlock | ErrorKind::Interrupted => {}
                        _ => {
                            let fd = self.fd();
                            warn(&e, format_args!("Telnet::OutputReady(): write(fd = {fd})"));
                            self.closed();
                        }
                    }
                    return;
                }
            }

            // If the telnet TIMING-MARK option doesn't get a response from the remote end, then generate a fake
            // acknowledge locally when the output is fully buffered by the kernel.  Some output might well get lost,
            // but at least the data has passed from the output buffers into the kernel.  That will have to do when
            // end-to-end synchronization can't be done.  Any telnet implementation which follows the telnet
            // specifications is supposed to reject any and all unknown option requests that come in, so the only reason
            // for the TIMING-MARK option to be disabled is if the remote end is really straight TCP or a very broken
            // telnet implementation.  If acknowledgements are enabled, all output is dumped to the Telnet buffers as it
            // is queued.

            if !self.acknowledge()
                && let Some(attached) = self.attached()
            {
                attached.acknowledge_output();
                attached.output_next(self);
            }
        }

        // Done sending all queued output.
        self.no_write_select();

        // Close connection if ready to.
        if self.closing() && self.outstanding() == 0 {
            self.closed();
            return;
        }

        // If closing, only TIMING-MARK replies are still awaited.  Don't wait for them forever, since raw TCP clients
        // never reply.
        if self.closing() && self.0.close_timeout.snapshot().is_none() {
            // The connection reference is weak, since the connection refers to its close timeout task.
            let telnet = Arc::downgrade(&self.0);
            let handle = tokio::spawn(async move {
                sleep(Self::CLOSE_TIMEOUT_TIME).await;

                let _server = SERVER.lock().await;
                let id = tokio::task::id();
                if let Some(telnet) = telnet.upgrade().map(Telnet)
                    && telnet.0.close_timeout.snapshot().is_some_and(|handle| handle.id() == id)
                {
                    telnet.0.close_timeout.set(None);
                    telnet.closed(); // Stop waiting for TIMING-MARK replies.
                    telnet.server().notify();
                }
            });
            self.0.close_timeout.set(Some(handle.abort_handle()));
        }

        // We are NOT going to do the Go Ahead thing, it isn't worth the problems.
    }
}

impl Telnet {
    // Select fd for reading.
    pub fn read_select(&self) {
        if self.fd() != -1 {
            self.0.select.set(&self.0.select.read, true);
        }
    }

    // Do not select fd for reading.
    pub fn no_read_select(&self) {
        if self.fd() != -1 {
            self.0.select.set(&self.0.select.read, false);
        }
    }

    // Select fd for writing.
    pub fn write_select(&self) {
        if self.fd() != -1 {
            self.0.select.set(&self.0.select.write, true);
        }
    }

    // Do not select fd for writing.
    pub fn no_write_select(&self) {
        if self.fd() != -1 {
            self.0.select.set(&self.0.select.write, false);
        }
    }

    // Acknowledge what the client sends at once.
    //
    // TCP may wait a while (40 ms on Linux) before it acknowledges data, in case there is output to send the
    // acknowledgment with.  A client which doesn't set TCP_NODELAY holds back what is typed next until the last piece
    // is acknowledged, so when nothing is echoed (a password, or a client which echoes for itself) each piece typed
    // would wait that long.
    //
    // TCP_QUICKACK is a Linux option, and it doesn't stay set: the kernel leaves this mode again by itself.  So this is
    // called after every read.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    pub fn quick_ack(stream: &TcpStream) {
        let _ = stream.set_quickack(true);
    }

    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    pub fn quick_ack(_stream: &TcpStream) {}

    // Spawn a task to handle the selected I/O events as they occur, until the connection is closed.  (This replaces the
    // select() loop.)
    pub fn spawn(&self) {
        let Some(stream) = self.0.stream.lock().clone() else { return };
        let telnet = self.clone();
        tokio::spawn(async move {
            // Handle I/O until the connection is closed.
            while let Some(interest) = telnet.0.select.interest() {
                tokio::select! {
                    ready = stream.ready(interest) => {
                        let _server = SERVER.lock().await;
                        match ready {
                            Ok(ready) => {
                                if ready.is_readable() && telnet.0.select.reading() {
                                    telnet.input_ready().await;
                                }
                                if ready.is_writable() && telnet.0.select.writing() {
                                    telnet.output_ready();
                                }
                            }
                            Err(_) => telnet.closed(),
                        }
                        telnet.server().notify();
                    }
                    () = telnet.0.select.changed() => {}
                }
            }
        });
    }
}

const fn assert_send_sync_static<T: Send + Sync + 'static>() {}
const _: () = {
    assert_send_sync_static::<TelnetState>();
    assert_send_sync_static::<TelnetSubnegotiationState>();
    assert_send_sync_static::<Select>();
    assert_send_sync_static::<Attached>();
    assert_send_sync_static::<Telnet>();
    assert_send_sync_static::<TelnetInner>();
};
