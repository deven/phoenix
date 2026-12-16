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
use crate::atomic::{AtomicAbortHandleOption, AtomicLoginOption, AtomicNameOption, AtomicSessionOption, AtomicText, AtomicUsizeOption};
use crate::constants::*;
use crate::login::Login;
use crate::name::Name;
use crate::outbuf::OutputBuffer;
use crate::output::MessageType;
use crate::phoenix::{SERVER, log, warn};
use crate::sendlist::Sendlist;
use crate::server::Server;
use crate::session::Session;
use crate::string::{isalpha, islower, isupper, length};
use crate::terminal::{Terminal, TerminalType};
use crate::text::Text;
use crate::timestamp::Timestamp;
use crossbeam_utils::atomic::AtomicCell;
use parking_lot::{Mutex, MutexGuard};
use std::collections::VecDeque;
use std::fmt;
use std::io::{self, ErrorKind};
use std::os::fd::{AsRawFd, RawFd};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU8, AtomicUsize, Ordering};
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
        Return = 8,
        Escape = 9,
        CSI = 10,
        // Compose states
        ControlC = 11,
        ControlX = 12,
        ControlI = 13,
        ControlL = 14,
        ControlO = 15,
        Umlaut = 16,
        Backquote = 17,
        AcuteAccent = 18,
        Carat = 19,
        Tilde = 20,
        Slash = 21,
        Cedilla = 22,
        DegreeSign = 23,
    }
    default = Data
}

impl TelnetState {
    // Is this the state of an editing sequence (such as an escape sequence or a compose sequence), and not that of
    // plain data or of a telnet command?
    #[inline]
    pub fn is_editing(self) -> bool {
        self as u8 >= Self::Return as u8
    }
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
    pub fn handle_input(&self, line: &str) {
        match self {
            Attached::Login(login) => login.handle_input(line),
            Attached::Session(session) => session.handle_input(line),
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
    pub fd: AtomicI32,                          // file descriptor
    pub select: Select,                         // I/O events selected
    pub stream: Mutex<Option<Arc<TcpStream>>>,  // TCP connection
    pub terminal: Mutex<Terminal>,              // terminal: its type and current screen size
    pub naws_width: AtomicI32,                  // NAWS negotiated screen width
    pub naws_height: AtomicI32,                 // NAWS negotiated screen height
    pub login: AtomicLoginOption,               // link to login object, until logged in
    pub session: AtomicSessionOption,           // link to session object
    pub data: Mutex<Vec<char>>,                 // input data (allocated block)
    pub free: AtomicUsize,                      // start of free area of allocated block
    pub point: AtomicUsize,                     // current point location
    pub mark: AtomicUsizeOption,                // current mark location
    pub prompt: AtomicText,                     // current prompt
    pub history: Mutex<VecDeque<String>>,       // history lines
    pub history_position: AtomicUsizeOption,    // history position
    pub kill_ring: Mutex<VecDeque<String>>,     // kill-ring
    pub reply_to: AtomicNameOption,             // sender of last private message
    pub output_buffer: Mutex<OutputBuffer>,     // pending data output
    pub command_buffer: Mutex<OutputBuffer>,    // pending command output
    pub outstanding: AtomicI32,                 // outstanding acknowledgement count
    pub state: AtomicU8,                        // input state (0/\r/IAC/WILL/WONT/DO/DONT/SB)
    pub resume_state: AtomicU8,                 // input state to resume after telnet command
    pub undrawn: AtomicBool,                    // input line undrawn for output?
    pub closing: AtomicBool,                    // connection closing?
    pub close_timeout: AtomicAbortHandleOption, // close timeout task
    pub close_on_eof: AtomicBool,               // close connection on EOF?
    pub acknowledge: AtomicBool,                // use telnet TIMING-MARK option?
    pub do_echo: AtomicBool,                    // should server be echoing?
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
    pub const INPUT_SIZE: usize = 1024; // default size of input line buffer
    pub const DEFAULT_WIDTH: i32 = 80; // XXX Hardcoded default screen width
    pub const MINIMUM_WIDTH: i32 = 10; // XXX Hardcoded minimum screen width
    pub const DEFAULT_HEIGHT: i32 = 24; // XXX Hardcoded default screen height
    pub const HISTORY_MAX: usize = 200; // XXX Save last 200 input lines.
    pub const KILL_RING_MAX: usize = 1; // XXX Save last kill.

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

    // Should input be echoed right now?
    pub fn echoing(&self) -> bool {
        self.echo_option() == TELNET_ENABLED && self.do_echo() && !self.undrawn()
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

    // Send welcome banner.
    pub fn welcome(&self) {
        if !self.welcome_sent() {
            self.output(&format!("\nWelcome to Phoenix! ({VERSION})\n\n"));
            self.set_welcome_sent(true);
        }
    }

    // Check the initial option negotiations and send the login prompt.  (This is the C++ Welcome() function; with
    // "force", the options are first set as they are assumed to be for a raw TCP connection.)
    pub fn check_options(&self, force: bool) {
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
            login.init_input_function();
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

    // Get the terminal of this connection.
    pub fn terminal(&self) -> MutexGuard<'_, Terminal> {
        self.0.terminal.lock()
    }

    // Get the terminal type, or None for a dumb terminal.
    pub fn terminal_type(&self) -> Option<TerminalType> {
        self.terminal().kind()
    }

    pub fn width(&self) -> i32 {
        self.terminal().width()
    }

    pub fn set_width(&self, value: i32) {
        self.terminal().set_width(value);
    }

    pub fn height(&self) -> i32 {
        self.terminal().height()
    }

    pub fn set_height(&self, value: i32) {
        self.terminal().set_height(value);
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

    // Resume the input state which a telnet command interrupted, if any.
    pub fn resume_state(&self) {
        let state = self.0.resume_state.swap(TelnetState::Data as u8, Ordering::Relaxed);
        self.0.state.store(state, Ordering::Relaxed);
    }

    pub fn undrawn(&self) -> bool {
        self.0.undrawn.load(Ordering::Relaxed)
    }

    pub fn set_undrawn(&self, value: bool) {
        self.0.undrawn.store(value, Ordering::Relaxed);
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

    pub fn do_echo(&self) -> bool {
        self.0.do_echo.load(Ordering::Relaxed)
    }

    pub fn set_do_echo(&self, value: bool) {
        self.0.do_echo.store(value, Ordering::Relaxed);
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
        let telnet = Telnet(Arc::new(TelnetInner {
            server: server.clone(),
            fd: AtomicI32::new(stream.as_raw_fd()), // Accepted TCP connection.
            select: Select::new(),
            stream: Mutex::new(Some(Arc::new(stream))),
            // Assume an ANSI terminal of the default size.
            terminal: Mutex::new(Terminal::new(Some(TerminalType::Ansi), Self::DEFAULT_WIDTH, Self::DEFAULT_HEIGHT)),
            naws_width: AtomicI32::new(0),  // No NAWS subnegotiation yet.
            naws_height: AtomicI32::new(0), // No NAWS subnegotiation yet.
            login: AtomicLoginOption::new(None),
            session: AtomicSessionOption::new(None),
            data: Mutex::new(vec![NULL; Self::INPUT_SIZE]), // Allocate input line buffer.
            free: AtomicUsize::new(0),                      // Mark input line as empty.
            point: AtomicUsize::new(0),
            mark: AtomicUsizeOption::new(None), // No mark set initially.
            prompt: AtomicText::new(Text::default()),
            history: Mutex::new(VecDeque::new()),
            history_position: AtomicUsizeOption::new(None), // Initialize history iterator.
            kill_ring: Mutex::new(VecDeque::new()),
            reply_to: AtomicNameOption::new(None), // No last sender.
            output_buffer: Mutex::new(OutputBuffer::new()),
            command_buffer: Mutex::new(OutputBuffer::new()),
            outstanding: AtomicI32::new(0),
            state: AtomicU8::new(TelnetState::Data as u8),                  // telnet input state = 0 (data)
            resume_state: AtomicU8::new(TelnetState::Data as u8),           // no input state to resume
            undrawn: AtomicBool::new(false),                                // Input line not undrawn.
            closing: AtomicBool::new(false),                                // connection not closing
            close_timeout: AtomicAbortHandleOption::new(None),              // no close timeout
            close_on_eof: AtomicBool::new(true),                            // close on EOF
            acknowledge: AtomicBool::new(false),                            // Test TIMING-MARK option before use.
            do_echo: AtomicBool::new(true),                                 // Do echoing, if ECHO option enabled.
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

    // Print and set new prompt.
    pub fn show_prompt(&self, p: &str) {
        if let Some(attached) = self.attached() {
            attached.enqueue_output();
        }
        self.set_prompt(p);
        if !self.undrawn() {
            self.output(p);
        }
    }

    pub fn get_echo(&self) -> bool {
        self.echo_option() == TELNET_ENABLED
    }

    pub fn set_echo(&self, flag: bool) {
        self.0.echo.store(if flag { TELNET_ENABLED } else { 0 }, Ordering::Relaxed);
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
        length(&self.prompt()) as i32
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

    // Close telnet connection.
    pub fn close(&self, drain: bool) {
        self.set_closing(true); // Closing intentionally.
        if !self.output_buffer().is_empty() && drain {
            // Drain connection, then close.
            self.set_do_echo(false);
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

    // Erase input line from screen.
    pub fn undraw_input(&self) {
        if self.undrawn() {
            return;
        }
        self.set_undrawn(true);
        let lines = if self.echo_option() == TELNET_ENABLED && self.do_echo() {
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

    // Set terminal width.
    pub fn set_new_width(&self, n: i32) -> i32 {
        let mut new_width = self.width();

        // Determine new terminal width, if any.
        if n == 0 {
            new_width = Self::DEFAULT_WIDTH;
        } else if n > 0 && n < Self::MINIMUM_WIDTH {
            new_width = Self::MINIMUM_WIDTH;
        } else if n > 0 {
            new_width = n;
        }

        // Redraw line if terminal width changed.
        if self.width() != new_width {
            self.undraw_input();
            self.set_width(new_width);
            self.redraw_input();
        }

        // Return new terminal width.
        self.width()
    }

    // Set terminal height.
    pub fn set_new_height(&self, n: i32) -> i32 {
        // XXX Keep this one simple; height isn't currently used.
        if n == 0 {
            self.set_height(Self::DEFAULT_HEIGHT);
        } else if n > 0 {
            self.set_height(n);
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

            let kill: String = self.data()[point..free].iter().collect();
            let mut kill_ring = self.kill_ring();

            // Remove a previous kill if at maximum.
            if kill_ring.len() >= Self::KILL_RING_MAX {
                kill_ring.pop_front();
            }

            // Add new kill.
            kill_ring.push_back(kill);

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

    // Accept input line.
    pub fn accept_input(&self) {
        let Some(attached) = self.attached() else { return };

        if let Some(login) = self.login()
            && login.has_login_timeout()
        {
            login.reset_login_timeout();
        }

        let free = self.free();
        self.data()[free] = NULL; // Make input line null-terminated.

        // Check if initial option negotiations are pending: if no reply to any of them has arrived (every callback is
        // still armed), assume a raw TCP connection.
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
            self.check_options(true);
            if free == 0 {
                return; // Don't queue line if blank.
            }
        }

        self.set_history_position(None); // Reset history iterator.

        let line: String = self.data()[..free].iter().collect();

        if self.do_echo() {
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

        // Flush any pending output to connection.
        if !self.acknowledge() {
            while attached.output_next(self) {
                attached.acknowledge_output();
            }
        }

        if self.undrawn() {
            // Line undrawn, queue as text output.
            attached.output(&line);
            attached.output_char(NEWLINE);
        } else {
            // Jump to end of line and echo newline.
            if !self.at_end() {
                self.end_of_line();
            }
            self.echo_char(NEWLINE);
        }

        self.set_point(0); // Wipe input line. (data intact)
        self.set_free(0);
        self.set_mark(None); // Wipe mark.
        self.set_prompt(Text::default()); // Wipe prompt.

        attached.handle_input(&line); // Call state-specific input line processor.

        let mut data = self.data();
        if data.len() > Self::INPUT_SIZE {
            // Drop buffer back to normal size.
            *data = vec![NULL; Self::INPUT_SIZE];
            self.set_point(0);
            self.set_free(0);
            self.set_mark(None);
        }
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

    // Exchange two characters at point.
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
        self.0.point.load(Ordering::Relaxed) < self.free() && isalpha(self.data_at(self.0.point.load(Ordering::Relaxed))) == alpha
    }

    // Is point after the start of the input, after a character which is alphabetic (or not)?
    pub fn after_alpha(&self, alpha: bool) -> bool {
        self.0.point.load(Ordering::Relaxed) > 0 && isalpha(self.data_at(self.0.point.load(Ordering::Relaxed) - 1)) == alpha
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
        if upper && islower(ch) {
            ch = ch.to_ascii_uppercase();
        } else if !upper && isupper(ch) {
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

    // Exchange two words at point.
    pub fn transpose_words(&self) {
        self.output_char(BELL);
    }

    // Telnet stream can input data.
    pub fn input_ready(&self) {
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

            // Make sure there's room for more in the buffer.
            {
                let mut data = self.data();
                if self.free() >= data.len() {
                    let n = data.len();
                    data.resize(n + Self::INPUT_SIZE, NULL);
                }
            }
            let n = char::from(buf[from]);
            from += 1;
            let state = self.state();

            // Telnet commands can appear anywhere in the input, even in the middle of an editing sequence (such as an
            // escape sequence or a compose sequence), so save the editing state to resume after the command.
            if n == TELNET_IAC && state.is_editing() {
                self.0.resume_state.store(state as u8, Ordering::Relaxed);
                self.set_state(TelnetState::IAC);
                continue;
            }

            match state {
                TelnetState::IAC => match n {
                    TELNET_ABORT_OUTPUT => {
                        // Abort all output data.
                        self.output_buffer().reset();
                        self.resume_state();
                    }
                    TELNET_ARE_YOU_THERE => {
                        // Are we here?  Yes!  Queue confirmation to command queue, to be output as soon as possible.
                        self.command_str("\r\n[Yes]\r\n");
                        self.resume_state();
                    }
                    TELNET_ERASE_CHARACTER => {
                        // Erase last input character.
                        self.erase_char();
                        self.resume_state();
                    }
                    TELNET_ERASE_LINE => {
                        // Erase current input line.
                        self.erase_line();
                        self.resume_state();
                    }
                    // Option negotiation/subnegotiation.  Remember which type.
                    TELNET_WILL => self.set_state(TelnetState::Will),
                    TELNET_WONT => self.set_state(TelnetState::Wont),
                    TELNET_DO => self.set_state(TelnetState::Do),
                    TELNET_DONT => self.set_state(TelnetState::Dont),
                    TELNET_SUBNEGOTIATION_BEGIN => self.set_state(TelnetState::SubnegotiationBegin),
                    TELNET_IAC => {
                        // Escaped (doubled) TelnetIAC is data.  (This abandons any interrupted editing sequence.)
                        self.insert_char(TELNET_IAC);
                        self.0.resume_state.store(TelnetState::Data as u8, Ordering::Relaxed);
                        self.set_state(TelnetState::Data);
                    }
                    _ => {
                        // Ignore any other telnet command.
                        self.resume_state();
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
                                self.check_options(false);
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
                                self.check_options(false);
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
                                self.check_options(false);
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
                    self.resume_state();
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
                                self.check_options(false);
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
                                self.check_options(false);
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
                                self.check_options(false);
                            }
                        }
                        _ => {
                            // Don't know this option, refuse it.
                            if state == TelnetState::Do {
                                self.command(&[TELNET_IAC, TELNET_WONT, n]);
                            }
                        }
                    }
                    self.resume_state();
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
                                    self.set_new_width(self.naws_width());
                                    self.set_new_height(self.naws_height());
                                }
                                _ => {
                                    // Subnegotiation was unsuccessful; do nothing.
                                }
                            }
                            self.resume_state();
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
                TelnetState::Return => {
                    // Throw away next character.
                    self.set_state(TelnetState::Data);
                    if n != NULL && n != NEWLINE {
                        from -= 1;
                    }
                }
                TelnetState::Escape => match n {
                    '[' | 'O' => self.set_state(TelnetState::CSI),
                    CONTROL_L => {
                        self.undraw_input();
                        self.output_codes(|t, out| t.clear_screen(out));
                        self.redraw_input();
                        self.set_state(TelnetState::Data);
                    }
                    'b' => {
                        self.backward_word();
                        self.set_state(TelnetState::Data);
                    }
                    'c' => {
                        self.capitalize_word();
                        self.set_state(TelnetState::Data);
                    }
                    'd' => {
                        self.delete_word();
                        self.set_state(TelnetState::Data);
                    }
                    'f' => {
                        self.forward_word();
                        self.set_state(TelnetState::Data);
                    }
                    'l' => {
                        self.downcase_word();
                        self.set_state(TelnetState::Data);
                    }
                    't' => {
                        self.transpose_words();
                        self.set_state(TelnetState::Data);
                    }
                    'u' => {
                        self.upcase_word();
                        self.set_state(TelnetState::Data);
                    }
                    BACKSPACE | DELETE => {
                        self.erase_word();
                        self.set_state(TelnetState::Data);
                    }
                    _ => {
                        self.output_char(BELL);
                        self.set_state(TelnetState::Data);
                    }
                },
                TelnetState::CSI => {
                    match n {
                        'A' => self.previous_line(),
                        'B' => self.next_line(),
                        'C' => self.forward_char(),
                        'D' => self.backward_char(),
                        _ => self.output_char(BELL),
                    }
                    self.set_state(TelnetState::Data);
                }
                TelnetState::ControlC => {
                    // Compose character.
                    self.set_state(TelnetState::Data);
                    match n {
                        // Extended compose sequences.
                        CONTROL_I => self.set_state(TelnetState::ControlI),   // Compose Icelandic character.
                        CONTROL_L => self.set_state(TelnetState::ControlL),   // Compose ligature.
                        CONTROL_O => self.set_state(TelnetState::DegreeSign), // Compose ring-accented character.
                        QUOTE => self.set_state(TelnetState::Umlaut),         // Compose umlaut-accented character.
                        BACKQUOTE => self.set_state(TelnetState::Backquote),  // Compose grave-accented character.
                        SINGLE_QUOTE => self.set_state(TelnetState::AcuteAccent), // Compose acute-accented character.
                        CARAT => self.set_state(TelnetState::Carat),          // Compose circumflex-accented character.
                        TILDE => self.set_state(TelnetState::Tilde),          // Compose tilde-accented character.
                        SLASH => self.set_state(TelnetState::Slash),          // Compose slash-accented character.
                        COMMA => self.set_state(TelnetState::Cedilla),        // Compose cedilla-accented character.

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
                TelnetState::ControlX => {
                    // Command character.
                    self.set_state(TelnetState::Data);
                    match n {
                        CONTROL_E => self.set_echo(!self.get_echo()), // Toggle remote echo.
                        _ => self.output_char(BELL),
                    }
                }
                TelnetState::Umlaut => {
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
                    self.set_state(TelnetState::Data);
                }
                TelnetState::Backquote => {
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
                    self.set_state(TelnetState::Data);
                }
                TelnetState::AcuteAccent => {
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
                    self.set_state(TelnetState::Data);
                }
                TelnetState::Carat => {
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
                    self.set_state(TelnetState::Data);
                }
                TelnetState::Tilde => {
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
                    self.set_state(TelnetState::Data);
                }
                TelnetState::DegreeSign => {
                    // Compose ring-accented character.
                    match n {
                        CONTROL_O | 'o' => self.insert_char(DEGREE_SIGN),
                        'A' => self.insert_char(A_RING),
                        'a' => self.insert_char(A_RING_LOWER),
                        _ => self.output_char(BELL),
                    }
                    self.set_state(TelnetState::Data);
                }
                TelnetState::Slash => {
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
                    self.set_state(TelnetState::Data);
                }
                TelnetState::Cedilla => {
                    // Compose cedilla-accented character.
                    match n {
                        COMMA => self.insert_char(CEDILLA),
                        'C' => self.insert_char(C_CEDILLA),
                        'c' => self.insert_char(C_CEDILLA_LOWER),
                        _ => self.output_char(BELL),
                    }
                    self.set_state(TelnetState::Data);
                }
                TelnetState::ControlI => {
                    // Compose Icelandic character.
                    match n {
                        'E' => self.insert_char(ETH_ICELANDIC),
                        'T' => self.insert_char(THORN_ICELANDIC),
                        'e' => self.insert_char(ETH_ICELANDIC_LOWER),
                        't' => self.insert_char(THORN_ICELANDIC_LOWER),
                        _ => self.output_char(BELL),
                    }
                    self.set_state(TelnetState::Data);
                }
                TelnetState::ControlL => {
                    // Compose ligature.
                    match n {
                        'A' => self.insert_char(AE_LIGATURE),
                        'a' => self.insert_char(AE_LIGATURE_LOWER),
                        's' => self.insert_char(SZ_LIGATURE_LOWER),
                        _ => self.output_char(BELL),
                    }
                    self.set_state(TelnetState::Data);
                }
                _ => {
                    // Normal data.
                    self.set_state(TelnetState::Data);
                    from -= 1; // Backup to current input character.
                    while self.state() == TelnetState::Data && from < from_end && self.free() < self.data().len() && self.fd() != -1 {
                        let n = char::from(buf[from]);
                        from += 1;
                        match n {
                            TELNET_IAC => self.set_state(TelnetState::IAC),
                            CONTROL_A => self.beginning_of_line(),
                            CONTROL_B => self.backward_char(),
                            CONTROL_C => self.set_state(TelnetState::ControlC), // Compose character.
                            CONTROL_D => {
                                if self.close_on_eof() && self.0.point.load(Ordering::Relaxed) == self.free() && self.free() == 0 {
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
                            CONTROL_X => self.set_state(TelnetState::ControlX), // Command character.
                            BACKSPACE | DELETE => self.erase_char(),
                            SEMICOLON => self.do_semicolon(),
                            COLON => self.do_colon(),
                            RETURN => {
                                self.set_state(TelnetState::Return);
                                self.accept_input();
                            }
                            NEWLINE => self.accept_input(),
                            ESCAPE => self.set_state(TelnetState::Escape),
                            CSI => self.set_state(TelnetState::CSI),
                            _ => self.insert_char(n),
                        }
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

                let _server = SERVER.lock();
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
                        let _server = SERVER.lock();
                        match ready {
                            Ok(ready) => {
                                if ready.is_readable() && telnet.0.select.reading() {
                                    telnet.input_ready();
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
