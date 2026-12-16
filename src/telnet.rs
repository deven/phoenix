// -*- Rust -*-
//
// Telnet class interface and implementation.
//
// Copyright 1992-2021 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

// The telnet command and option codes keep their original names, to match
// the character constants they are used with.
#![allow(non_upper_case_globals)]

use crate::constants::*;
use crate::name::Name;
use crate::outbuf::OutputBuffer;
use crate::output::OutputType;
use crate::phoenix::{SERVER, VERSION, log, warn};
use crate::sendlist::Sendlist;
use crate::server::Server;
use crate::session::Session;
use crate::string::{isalpha, islower, isupper, length};
use crate::timestamp::Timestamp;
use crossbeam_utils::atomic::AtomicCell;
use parking_lot::{Mutex, MutexGuard};
use std::collections::VecDeque;
use std::io::{self, ErrorKind};
use std::os::fd::{AsRawFd, RawFd};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::Interest;
use tokio::net::TcpStream;
use tokio::sync::Notify;
use tokio::task::AbortHandle;
use tokio::time::sleep;

// Telnet commands.
pub const TelnetSubnegotiationEnd: char = '\u{f0}';
pub const TelnetNOP: char = '\u{f1}';
pub const TelnetDataMark: char = '\u{f2}';
pub const TelnetBreak: char = '\u{f3}';
pub const TelnetInterruptProcess: char = '\u{f4}';
pub const TelnetAbortOutput: char = '\u{f5}';
pub const TelnetAreYouThere: char = '\u{f6}';
pub const TelnetEraseCharacter: char = '\u{f7}';
pub const TelnetEraseLine: char = '\u{f8}';
pub const TelnetGoAhead: char = '\u{f9}';
pub const TelnetSubnegotiationBegin: char = '\u{fa}';
pub const TelnetWill: char = '\u{fb}';
pub const TelnetWont: char = '\u{fc}';
pub const TelnetDo: char = '\u{fd}';
pub const TelnetDont: char = '\u{fe}';
pub const TelnetIAC: char = '\u{ff}';

// Telnet options.
pub const TelnetTransmitBinary: char = '\x00';
pub const TelnetEcho: char = '\x01';
pub const TelnetSuppressGoAhead: char = '\x03';
pub const TelnetTimingMark: char = '\x06';
pub const TelnetNAWS: char = '\x1f';

// Telnet options are stored in a single byte each, with bit 0 representing
// WILL or WON'T state and bit 1 representing DO or DON'T state.  The option
// is only enabled when both bits are set.

// Telnet option bits.
pub const TELNET_WILL_WONT: u8 = 1;
pub const TELNET_DO_DONT: u8 = 2;
pub const TELNET_ENABLED: u8 = TELNET_DO_DONT | TELNET_WILL_WONT;

// Telnet subnegotiation states.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TelnetSubnegotiationState {
    Idle,
    NawsWidthHigh,
    NawsWidthLow,
    NawsHeightHigh,
    NawsHeightLow,
    NawsDone,
    Unknown,
}

// Callback function pointer type.
pub type CallbackFuncPtr = fn(&Telnet);

static COUNT: AtomicCell<i32> = AtomicCell::new(0); // Count of telnet connections. (global)

// I/O events selected for a connection.  (This replaces the fd_set bits used
// for select() by the C++ FDTable class.)
#[derive(Debug)]
pub struct Select {
    read: AtomicCell<bool>,  // selected for reading?
    write: AtomicCell<bool>, // selected for writing?
    changed: Notify,         // notified when selection changes
}

impl Select {
    pub const fn new() -> Self {
        Select { read: AtomicCell::new(false), write: AtomicCell::new(false), changed: Notify::const_new() }
    }

    fn set(&self, flag: &AtomicCell<bool>, value: bool) {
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
#[derive(Clone, Debug)]
pub struct Telnet(pub Arc<TelnetInner>);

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
    pub server: Server,                                     // server this connection belongs to
    pub fd: AtomicCell<RawFd>,                              // file descriptor
    select: Select,                                         // I/O events selected
    stream: Mutex<Option<Arc<TcpStream>>>,                  // TCP connection
    pub width: AtomicCell<i32>,                             // current screen width
    pub height: AtomicCell<i32>,                            // current screen height
    pub naws_width: AtomicCell<i32>,                        // NAWS negotiated screen width
    pub naws_height: AtomicCell<i32>,                       // NAWS negotiated screen height
    pub session: Mutex<Option<Session>>,                    // link to session object
    pub login_timeout: Mutex<Option<AbortHandle>>,          // login timeout task
    pub close_timeout: Mutex<Option<AbortHandle>>,          // close timeout task
    pub data: Mutex<Vec<char>>,                             // input data (allocated block)
    pub free: AtomicCell<usize>,                            // start of free area of allocated block
    pub point: AtomicCell<usize>,                           // current point location
    pub mark: AtomicCell<Option<usize>>,                    // current mark location
    pub prompt: Mutex<String>,                              // current prompt
    pub history: Mutex<VecDeque<String>>,                   // history lines
    pub history_position: AtomicCell<Option<usize>>,        // history position
    pub kill_ring: Mutex<VecDeque<String>>,                 // kill-ring
    pub reply_to: Mutex<Option<Name>>,                      // sender of last private message
    pub output_buffer: Mutex<OutputBuffer>,                 // pending data output
    pub command_buffer: Mutex<OutputBuffer>,                // pending command output
    pub outstanding: AtomicCell<i32>,                       // outstanding acknowledgement count
    pub state: AtomicCell<char>,                            // input state (0/\r/IAC/WILL/WONT/DO/DONT/SB)
    pub resume_state: AtomicCell<char>,                     // input state to resume after telnet command
    pub undrawn: AtomicCell<bool>,                          // input line undrawn for output?
    pub closing: AtomicCell<bool>,                          // connection closing?
    pub close_on_eof: AtomicCell<bool>,                     // close connection on EOF?
    pub acknowledge: AtomicCell<bool>,                      // use telnet TIMING-MARK option?
    pub do_echo: AtomicCell<bool>,                          // should server be echoing?
    pub echo: AtomicCell<u8>,                               // ECHO option (local)
    pub lsga: AtomicCell<u8>,                               // SUPPRESS-GO-AHEAD option (local)
    pub rsga: AtomicCell<u8>,                               // SUPPRESS-GO-AHEAD option (remote)
    pub lbin: AtomicCell<u8>,                               // TRANSMIT-BINARY option (local)
    pub rbin: AtomicCell<u8>,                               // TRANSMIT-BINARY option (remote)
    pub naws: AtomicCell<u8>,                               // NAWS option (remote)
    pub echo_callback: AtomicCell<Option<CallbackFuncPtr>>, // ECHO callback (local)
    pub lsga_callback: AtomicCell<Option<CallbackFuncPtr>>, // SUPPRESS-GO-AHEAD callback (local)
    pub rsga_callback: AtomicCell<Option<CallbackFuncPtr>>, // SUPPRESS-GO-AHEAD callback (remote)
    pub lbin_callback: AtomicCell<Option<CallbackFuncPtr>>, // TRANSMIT-BINARY callback (local)
    pub rbin_callback: AtomicCell<Option<CallbackFuncPtr>>, // TRANSMIT-BINARY callback (remote)
    pub naws_callback: AtomicCell<Option<CallbackFuncPtr>>, // NAWS callback (remote)
    pub sb_state: AtomicCell<TelnetSubnegotiationState>,    // subnegotiation state
}

impl Telnet {
    pub const LOGIN_TIMEOUT_TIME: Duration = Duration::from_secs(60); // login timeout
    pub const CLOSE_TIMEOUT_TIME: Duration = Duration::from_secs(10); // close timeout
    pub const BUF_SIZE: usize = 32768; // size of input buffer
    pub const INPUT_SIZE: usize = 1024; // default size of input line buffer
    pub const DEFAULT_WIDTH: i32 = 80; // XXX Hardcoded default screen width
    pub const MINIMUM_WIDTH: i32 = 10; // XXX Hardcoded minimum screen width
    pub const DEFAULT_HEIGHT: i32 = 24; // XXX Hardcoded default screen height
    pub const HISTORY_MAX: usize = 200; // XXX Save last 200 input lines.
    pub const KILL_RING_MAX: usize = 1; // XXX Save last kill.

    // Log calling host and port.
    fn log_caller(&self) {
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
            TelnetIAC => self.output_buffer().out(&[TelnetIAC as u8, TelnetIAC as u8]), // command escape: double it
            Return => self.output_buffer().out(&[Return as u8, Null as u8]),            // carriage return: send "\r\0"
            Newline => self.output_buffer().out(&[Return as u8, Newline as u8]),        // newline: send "\r\n"
            _ => self.output_buffer().out(&[byte as u8]),                               // normal character: send it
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
                TelnetIAC => output.out(&[TelnetIAC as u8, TelnetIAC as u8]), // command escape: double it
                Return => output.out(&[Return as u8, Null as u8]),            // carriage return: send "\r\0"
                Newline => output.out(&[Return as u8, Newline as u8]),        // newline: send "\r\n"
                _ => output.out(&[byte as u8]),                               // normal character: send it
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
                TelnetIAC => output.out(&[TelnetIAC as u8, TelnetIAC as u8]), // command escape: double it
                Return => output.out(&[Return as u8, Null as u8]),            // carriage return: send "\r\0"
                Newline => output.out(&[Return as u8, Newline as u8]),        // newline: send "\r\n"
                _ => output.out(&[byte as u8]),                               // normal character: send it
            };
        }
    }

    // Should input be echoed right now?
    fn echoing(&self) -> bool {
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
            self.set_outstanding(self.outstanding() + 1);
            self.output_buffer().out(&[TelnetIAC as u8, TelnetDo as u8, TelnetTimingMark as u8]);
        }
    }

    // Print user message.
    pub fn print_message(&self, output_type: OutputType, time: Timestamp, from: &Name, to: &Sendlist, start: &str) {
        let Some(session) = self.session() else { return };
        match output_type {
            OutputType::PublicMessage => {
                // Print message header.
                if session.signal_public() {
                    self.output_char(Bell);
                }
                self.output(&format!("\n -> From {from} to everyone:"));
            }
            OutputType::PrivateMessage => {
                // Save name to reply to.
                *self.0.reply_to.lock() = Some(from.clone());

                // Decide if "private".
                let mut flag = false;
                if to.sessions.contains(&session) {
                    flag = true;
                } else {
                    for discussion in &to.discussions {
                        if discussion.is_member(&session) && !discussion.is_public() {
                            flag = true;
                            break;
                        }
                    }
                }

                // Print message header.
                if flag {
                    // Quote reply sendlist if necessary, escaping any quotes and
                    // backslashes in the name.
                    let mut quote = false;
                    let mut reply_sendlist = String::new();
                    for c in from.name().chars() {
                        if c == Quote || c == Backslash {
                            reply_sendlist.push(Backslash);
                            quote = true;
                        } else if [Space, Comma, Colon, Semicolon, Underscore].contains(&c) {
                            quote = true;
                        }
                        reply_sendlist.push(c);
                    }
                    if quote {
                        reply_sendlist.insert(0, Quote);
                        reply_sendlist.push(Quote);
                    }
                    session.set_reply_sendlist(reply_sendlist);

                    if session.signal_private() {
                        self.output_char(Bell);
                    }
                    if to.sessions.contains(&session) {
                        self.output("\n >> Private message from ");
                    } else {
                        if !session.signal_private() && session.signal_public() {
                            self.output_char(Bell);
                        }
                        self.output("\n >> From ");
                    }
                } else {
                    if session.signal_public() {
                        self.output_char(Bell);
                    }
                    self.output("\n -> From ");
                }
                self.output(from);
                if to.sessions.len() > 1 || !to.discussions.is_empty() {
                    self.output(" to ");
                    let mut first = true;

                    for s in &to.sessions {
                        if first {
                            first = false;
                        } else {
                            self.output(", ");
                        }
                        self.output(&s.name_only());
                    }

                    if !to.discussions.is_empty() {
                        if !first {
                            self.output("; ");
                        }
                        let s = if to.discussions.len() == 1 { "" } else { "s" };
                        self.output(&format!("discussion{s} "));
                        first = true;

                        for discussion in &to.discussions {
                            if first {
                                first = false;
                            } else {
                                self.output(", ");
                            }
                            self.output(&discussion.name());
                        }
                    }
                }
                self.output_char(Colon);
            }
            _ => {
                let file = file!();
                let line = line!();
                log!("Internal error! ({file}:{line})\n")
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
                if text[p] == Space {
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
                if text.get(start) == Some(&Space) {
                    start += 1;
                }
            } else {
                self.output_chars(&text[start..p]);
                start = p;
            }
            self.output("\n - ");
        }
        self.output_char(Newline);
    }

    // Send welcome banner and login prompt.
    pub fn welcome(&self) {
        // Make sure we're done with required initial option negotiations.
        // Intentionally use == with bitfield mask to test both bits at once.
        if self.lbin() == TELNET_WILL_WONT {
            return;
        }
        if self.rbin() == TELNET_DO_DONT {
            return;
        }
        if self.echo_option() == TELNET_WILL_WONT {
            return;
        }

        // Only welcome once, even if other option negotiations finish later.
        for callback in [&self.0.lsga_callback, &self.0.rsga_callback, &self.0.lbin_callback, &self.0.rbin_callback, &self.0.echo_callback] {
            callback.store(None);
        }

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
        if let Some(session) = self.session()
            && session.server().shutdown_handle().is_some()
        {
            if session.server().restarting() {
                self.output("*** This server is about to restart! ***\n\n");
            } else {
                self.output("*** This server is about to shut down! ***\n\n");
            }
        }

        // Initialize user input processing function, send login prompt.
        if let Some(session) = self.session() {
            session.init_login_sequence();
        }
    }

    // Set telnet ECHO option. (local)
    pub fn set_echo_option(&self, callback: Option<CallbackFuncPtr>, state: bool) {
        if state {
            self.command(&[TelnetIAC, TelnetWill, TelnetEcho]);
            self.0.echo.store(self.echo_option() | TELNET_WILL_WONT); // mark WILL sent
        } else {
            self.command(&[TelnetIAC, TelnetWont, TelnetEcho]);
            self.0.echo.store(self.echo_option() & !TELNET_WILL_WONT); // mark WON'T sent
        }
        self.0.echo_callback.store(callback); // save callback function
    }

    // Set telnet SUPPRESS-GO-AHEAD option. (local)
    pub fn set_lsga(&self, callback: Option<CallbackFuncPtr>, state: bool) {
        if state {
            self.command(&[TelnetIAC, TelnetWill, TelnetSuppressGoAhead]);
            self.0.lsga.store(self.lsga() | TELNET_WILL_WONT); // mark WILL sent
        } else {
            self.command(&[TelnetIAC, TelnetWont, TelnetSuppressGoAhead]);
            self.0.lsga.store(self.lsga() & !TELNET_WILL_WONT); // mark WON'T sent
        }
        self.0.lsga_callback.store(callback); // save callback function
    }

    // Set telnet SUPPRESS-GO-AHEAD option. (remote)
    pub fn set_rsga(&self, callback: Option<CallbackFuncPtr>, state: bool) {
        if state {
            self.command(&[TelnetIAC, TelnetDo, TelnetSuppressGoAhead]);
            self.0.rsga.store(self.rsga() | TELNET_DO_DONT); // mark DO sent
        } else {
            self.command(&[TelnetIAC, TelnetDont, TelnetSuppressGoAhead]);
            self.0.rsga.store(self.rsga() & !TELNET_DO_DONT); // mark DON'T sent
        }
        self.0.rsga_callback.store(callback); // save callback function
    }

    // Set telnet TRANSMIT-BINARY option. (local)
    pub fn set_lbin(&self, callback: Option<CallbackFuncPtr>, state: bool) {
        if state {
            self.command(&[TelnetIAC, TelnetWill, TelnetTransmitBinary]);
            self.0.lbin.store(self.lbin() | TELNET_WILL_WONT); // mark WILL sent
        } else {
            self.command(&[TelnetIAC, TelnetWont, TelnetTransmitBinary]);
            self.0.lbin.store(self.lbin() & !TELNET_WILL_WONT); // mark WON'T sent
        }
        self.0.lbin_callback.store(callback); // save callback function
    }

    // Set telnet TRANSMIT-BINARY option. (remote)
    pub fn set_rbin(&self, callback: Option<CallbackFuncPtr>, state: bool) {
        if state {
            self.command(&[TelnetIAC, TelnetDo, TelnetTransmitBinary]);
            self.0.rbin.store(self.rbin() | TELNET_DO_DONT); // mark DO sent
        } else {
            self.command(&[TelnetIAC, TelnetDont, TelnetTransmitBinary]);
            self.0.rbin.store(self.rbin() & !TELNET_DO_DONT); // mark DON'T sent
        }
        self.0.rbin_callback.store(callback); // save callback function
    }

    // Set telnet NAWS option. (remote)
    pub fn set_naws(&self, callback: Option<CallbackFuncPtr>, state: bool) {
        if state {
            self.command(&[TelnetIAC, TelnetDo, TelnetNAWS]);
            self.0.naws.store(self.naws() | TELNET_DO_DONT); // mark DO sent
        } else {
            self.command(&[TelnetIAC, TelnetDont, TelnetNAWS]);
            self.0.naws.store(self.naws() & !TELNET_DO_DONT); // mark DON'T sent
        }
        self.0.naws_callback.store(callback); // save callback function
    }

    // Get the server this connection belongs to.
    pub fn server(&self) -> Server {
        self.0.server.clone()
    }

    // file descriptor
    pub fn fd(&self) -> RawFd {
        self.0.fd.load()
    }

    // Get the session linked to this connection, if any.
    pub fn session(&self) -> Option<Session> {
        self.0.session.lock().clone()
    }

    pub fn set_session(&self, value: Option<Session>) {
        *self.0.session.lock() = value;
    }

    pub fn width(&self) -> i32 {
        self.0.width.load()
    }

    pub fn height(&self) -> i32 {
        self.0.height.load()
    }

    pub fn naws_width(&self) -> i32 {
        self.0.naws_width.load()
    }

    pub fn set_naws_width(&self, value: i32) {
        self.0.naws_width.store(value);
    }

    pub fn naws_height(&self) -> i32 {
        self.0.naws_height.load()
    }

    pub fn set_naws_height(&self, value: i32) {
        self.0.naws_height.store(value);
    }

    // Get the input data.
    pub fn data(&self) -> MutexGuard<'_, Vec<char>> {
        self.0.data.lock()
    }

    pub fn free(&self) -> usize {
        self.0.free.load()
    }

    pub fn set_free(&self, value: usize) {
        self.0.free.store(value);
    }

    pub fn set_point(&self, value: usize) {
        self.0.point.store(value);
    }

    pub fn set_mark(&self, value: Option<usize>) {
        self.0.mark.store(value);
    }

    // Get the history lines.
    pub fn history(&self) -> MutexGuard<'_, VecDeque<String>> {
        self.0.history.lock()
    }

    pub fn history_position(&self) -> Option<usize> {
        self.0.history_position.load()
    }

    pub fn set_history_position(&self, value: Option<usize>) {
        self.0.history_position.store(value);
    }

    // Get the kill-ring.
    pub fn kill_ring(&self) -> MutexGuard<'_, VecDeque<String>> {
        self.0.kill_ring.lock()
    }

    pub fn reply_to(&self) -> Option<Name> {
        self.0.reply_to.lock().clone()
    }

    pub fn set_reply_to(&self, value: Option<Name>) {
        *self.0.reply_to.lock() = value;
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
        self.0.outstanding.load()
    }

    pub fn set_outstanding(&self, value: i32) {
        self.0.outstanding.store(value);
    }

    pub fn state(&self) -> char {
        self.0.state.load()
    }

    pub fn set_state(&self, value: char) {
        self.0.state.store(value);
    }

    // Resume the input state which a telnet command interrupted, if any.
    pub fn resume_state(&self) {
        self.set_state(self.0.resume_state.swap(Null));
    }

    pub fn undrawn(&self) -> bool {
        self.0.undrawn.load()
    }

    pub fn set_undrawn(&self, value: bool) {
        self.0.undrawn.store(value);
    }

    pub fn closing(&self) -> bool {
        self.0.closing.load()
    }

    pub fn set_closing(&self, value: bool) {
        self.0.closing.store(value);
    }

    pub fn close_on_eof(&self) -> bool {
        self.0.close_on_eof.load()
    }

    pub fn set_close_on_eof(&self, value: bool) {
        self.0.close_on_eof.store(value);
    }

    pub fn acknowledge(&self) -> bool {
        self.0.acknowledge.load()
    }

    pub fn set_acknowledge(&self, value: bool) {
        self.0.acknowledge.store(value);
    }

    pub fn do_echo(&self) -> bool {
        self.0.do_echo.load()
    }

    pub fn set_do_echo(&self, value: bool) {
        self.0.do_echo.store(value);
    }

    // Get the state of the ECHO option. (local)
    pub fn echo_option(&self) -> u8 {
        self.0.echo.load()
    }

    // Get the state of the SUPPRESS-GO-AHEAD option. (local)
    pub fn lsga(&self) -> u8 {
        self.0.lsga.load()
    }

    // Get the state of the SUPPRESS-GO-AHEAD option. (remote)
    pub fn rsga(&self) -> u8 {
        self.0.rsga.load()
    }

    // Get the state of the TRANSMIT-BINARY option. (local)
    pub fn lbin(&self) -> u8 {
        self.0.lbin.load()
    }

    // Get the state of the TRANSMIT-BINARY option. (remote)
    pub fn rbin(&self) -> u8 {
        self.0.rbin.load()
    }

    // Get the state of the NAWS option. (remote)
    pub fn naws(&self) -> u8 {
        self.0.naws.load()
    }

    pub fn sb_state(&self) -> TelnetSubnegotiationState {
        self.0.sb_state.load()
    }

    pub fn set_sb_state(&self, value: TelnetSubnegotiationState) {
        self.0.sb_state.store(value);
    }

    // Telnet constructor.
    pub fn new(server: &Server, stream: TcpStream) -> Self {
        let telnet = Telnet(Arc::new(TelnetInner {
            server: server.clone(),
            fd: AtomicCell::new(stream.as_raw_fd()), // Accepted TCP connection.
            select: Select::new(),
            stream: Mutex::new(Some(Arc::new(stream))),
            width: AtomicCell::new(Self::DEFAULT_WIDTH),   // Set default terminal width.
            height: AtomicCell::new(Self::DEFAULT_HEIGHT), // Set default terminal height.
            naws_width: AtomicCell::new(0),                // No NAWS subnegotiation yet.
            naws_height: AtomicCell::new(0),               // No NAWS subnegotiation yet.
            session: Mutex::new(None),
            login_timeout: Mutex::new(None),
            close_timeout: Mutex::new(None),
            data: Mutex::new(vec![Null; Self::INPUT_SIZE]), // Allocate input line buffer.
            free: AtomicCell::new(0),                       // Mark input line as empty.
            point: AtomicCell::new(0),
            mark: AtomicCell::new(None), // No mark set initially.
            prompt: Mutex::new(String::new()),
            history: Mutex::new(VecDeque::new()),
            history_position: AtomicCell::new(None), // Initialize history iterator.
            kill_ring: Mutex::new(VecDeque::new()),
            reply_to: Mutex::new(None), // No last sender.
            output_buffer: Mutex::new(OutputBuffer::new()),
            command_buffer: Mutex::new(OutputBuffer::new()),
            outstanding: AtomicCell::new(0),
            state: AtomicCell::new(Null),                               // telnet input state = 0 (data)
            resume_state: AtomicCell::new(Null),                        // no input state to resume
            undrawn: AtomicCell::new(false),                            // Input line not undrawn.
            closing: AtomicCell::new(false),                            // connection not closing
            close_on_eof: AtomicCell::new(true),                        // close on EOF
            acknowledge: AtomicCell::new(false),                        // Test TIMING-MARK option before use.
            do_echo: AtomicCell::new(true),                             // Do echoing, if ECHO option enabled.
            echo: AtomicCell::new(0),                                   // ECHO option off (local)
            lsga: AtomicCell::new(0),                                   // SUPPRESS-GO-AHEAD option off (local)
            rsga: AtomicCell::new(0),                                   // SUPPRESS-GO-AHEAD option off (remote)
            lbin: AtomicCell::new(0),                                   // TRANSMIT-BINARY option off (local)
            rbin: AtomicCell::new(0),                                   // TRANSMIT-BINARY option off (remote)
            naws: AtomicCell::new(0),                                   // NAWS option off (remote)
            echo_callback: AtomicCell::new(None),                       // no ECHO callback (local)
            lsga_callback: AtomicCell::new(None),                       // no SUPPRESS-GO-AHEAD callback (local)
            rsga_callback: AtomicCell::new(None),                       // no SUPPRESS-GO-AHEAD callback (remote)
            lbin_callback: AtomicCell::new(None),                       // no TRANSMIT-BINARY callback (local)
            rbin_callback: AtomicCell::new(None),                       // no TRANSMIT-BINARY callback (remote)
            naws_callback: AtomicCell::new(None),                       // no NAWS callback (remote)
            sb_state: AtomicCell::new(TelnetSubnegotiationState::Idle), // telnet subnegotiation state = idle
        }));

        COUNT.fetch_add(1); // Increment connection count.

        telnet.log_caller(); // Log calling host and port.

        *telnet.0.session.lock() = Some(Session::new(server, &telnet)); // Create a new Session for this connection.

        telnet.read_select(); // Select new connection for reading.

        telnet.reset_login_timeout(); // Reset login timeout.

        // Test TIMING-MARK option before sending initial option negotions.
        telnet.command(&[TelnetIAC, TelnetDo, TelnetTimingMark]);
        telnet.command(&[TelnetIAC, TelnetDo, TelnetTimingMark]);
        telnet.set_outstanding(2); // Two outstanding acknowledgements.

        // Start initial options negotiations.
        telnet.set_lsga(Some(Telnet::welcome), true);
        telnet.set_rsga(Some(Telnet::welcome), true);
        telnet.set_lbin(Some(Telnet::welcome), true);
        telnet.set_rbin(Some(Telnet::welcome), true);
        telnet.set_echo_option(Some(Telnet::welcome), true);
        telnet.set_naws(None, true);

        // Send welcome banner.
        telnet.output(&format!("\nWelcome to Phoenix! ({VERSION})\n\n"));

        telnet
    }

    // Count of telnet connections.
    pub fn count() -> i32 {
        COUNT.load()
    }

    // Print and set new prompt.
    pub fn prompt(&self, p: &str) {
        if let Some(session) = self.session() {
            session.enqueue_output();
        }
        *self.0.prompt.lock() = p.to_string();
        if !self.undrawn() {
            self.output(p);
        }
    }

    pub fn get_echo(&self) -> bool {
        self.echo_option() == TELNET_ENABLED
    }

    pub fn set_echo(&self, flag: bool) {
        self.0.echo.store(if flag { TELNET_ENABLED } else { 0 });
    }

    // at start of input?
    pub fn at_start(&self) -> bool {
        self.0.point.load() == 0
    }

    // at end of input?
    pub fn at_end(&self) -> bool {
        self.0.point.load() == self.free()
    }

    // start (after prompt)
    pub fn start(&self) -> i32 {
        length(&self.0.prompt.lock()) as i32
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
        self.0.point.load() as i32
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
        self.0.mark.load().unwrap_or(0) as i32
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

    // Get a character from the input line buffer.  (This may be past the end
    // of the input, as in the C++ code, but not past the end of the buffer.)
    fn data_at(&self, pos: usize) -> char {
        self.data().get(pos).copied().unwrap_or(Null)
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
                while let Some(session) = self.session() {
                    if !session.output_next(self) {
                        break;
                    }
                    session.acknowledge_output();
                }
            }
            self.write_select();

            // Detach associated session.
            if let Some(session) = self.session() {
                session.detach(self, self.closing());
            }
            let session = self.0.session.lock().take();
            drop(session);
        } else {
            // No output pending, close immediately.
            self.closed();
        }
    }

    // Connection is closed.
    pub fn closed(&self) {
        // Cancel login and close timeouts, if any.
        for timeout in [&self.0.login_timeout, &self.0.close_timeout] {
            let timeout = timeout.lock().take();
            if let Some(timeout) = timeout {
                timeout.abort();
            }
        }

        // Detach associated session.
        if let Some(session) = self.session() {
            session.detach(self, self.closing());
        }
        let session = self.0.session.lock().take();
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
        self.0.fd.store(-1); // Connection is closed.
    }

    // Reset login timeout.
    pub fn reset_login_timeout(&self) {
        // Cancel the existing login timeout, if any.
        let login_timeout = self.0.login_timeout.lock().take();
        if let Some(login_timeout) = login_timeout {
            login_timeout.abort();
        }

        // The telnet reference is weak, since the connection refers to its
        // login timeout task; if the connection is gone, there is nothing to do.
        let telnet = Arc::downgrade(&self.0);
        let server = self.server();
        let handle = tokio::spawn(async move {
            sleep(Self::LOGIN_TIMEOUT_TIME).await;

            let _server = SERVER.lock();
            let id = tokio::task::id();
            if let Some(telnet) = telnet.upgrade().map(Telnet)
                && telnet.0.login_timeout.lock().as_ref().is_some_and(|handle| handle.id() == id)
            {
                telnet.output("\nLogin timed out!\n");
                telnet.close(true);
            }
            server.notify();
        });

        *self.0.login_timeout.lock() = Some(handle.abort_handle());
    }

    // Login sequence is finished.
    pub fn login_sequence_finished(&self) {
        self.set_close_on_eof(false);
        let login_timeout = self.0.login_timeout.lock().take();
        if let Some(login_timeout) = login_timeout {
            login_timeout.abort();
        }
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
        // XXX ANSI!
        if lines != 0 {
            self.output(&format!("\r\x1b[{lines}A\x1b[J")); // Move cursor up and erase.
        } else {
            self.output("\r\x1b[J"); // Erase line.
        }
    }

    // Redraw input line on screen.
    pub fn redraw_input(&self) {
        if !self.undrawn() {
            return;
        }
        self.set_undrawn(false);
        let prompt = self.0.prompt.lock().clone();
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
                // XXX ANSI!
                if lines != 0 {
                    self.echo(&format!("\x1b[{lines}A"));
                }
                if columns > 0 {
                    self.echo(&format!("\x1b[{columns}D"));
                } else if columns < 0 {
                    let columns = -columns;
                    self.echo(&format!("\x1b[{columns}C"));
                }
            }
        }
    }

    // Set terminal width.
    pub fn set_width(&self, n: i32) -> i32 {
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
            self.0.width.store(new_width);
            self.redraw_input();
        }

        // Return new terminal width.
        self.width()
    }

    // Set terminal height.
    pub fn set_height(&self, n: i32) -> i32 {
        // XXX Keep this one simple; height isn't currently used.
        if n == 0 {
            self.0.height.store(Self::DEFAULT_HEIGHT);
        } else if n > 0 {
            self.0.height.store(n);
        }

        // Return new terminal height.
        self.height()
    }

    // Insert string at point.
    pub fn insert_string(&self, s: &str) {
        let s: Vec<char> = s.chars().collect();
        let slen = s.len();
        let (point, free) = (self.0.point.load(), self.free());

        if s.is_empty() {
            return;
        }
        {
            let mut data = self.data();
            if free + slen >= data.len() {
                let n = data.len();
                data.resize(n + slen, Null);
            }
            if let Some(mark) = self.0.mark.load()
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
            // XXX ANSI!
            if lines != 0 {
                self.echo(&format!("\x1b[{lines}A"));
            }
            if columns > 0 {
                self.echo(&format!("\x1b[{columns}D"));
            } else if columns < 0 {
                let columns = -columns;
                self.echo(&format!("\x1b[{columns}C"));
            }
        }
    }

    // Jump to beginning of line.
    pub fn beginning_of_line(&self) {
        if self.point() != 0 {
            let lines = self.point_line() - self.start_line();
            let columns = self.point_column() - self.start_column();
            if lines != 0 {
                self.echo(&format!("\x1b[{lines}A")); // XXX ANSI!
            }
            if columns > 0 {
                self.echo(&format!("\x1b[{columns}D")); // XXX ANSI!
            } else if columns < 0 {
                let columns = -columns;
                self.echo(&format!("\x1b[{columns}C")); // XXX ANSI!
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
                self.echo(&format!("\x1b[{lines}B")); // XXX ANSI!
            }
            if columns > 0 {
                self.echo(&format!("\x1b[{columns}C")); // XXX ANSI!
            } else if columns < 0 {
                let columns = -columns;
                self.echo(&format!("\x1b[{columns}D")); // XXX ANSI!
            }
        }
        self.set_point(self.free());
    }

    // Kill from point to end of line.
    pub fn kill_line(&self) {
        if !self.at_end() {
            let (point, free) = (self.0.point.load(), self.free());

            self.echo("\x1b[J"); // XXX ANSI!

            let kill: String = self.data()[point..free].iter().collect();
            let mut kill_ring = self.kill_ring();

            // Remove a previous kill if at maximum.
            if kill_ring.len() >= Self::KILL_RING_MAX {
                kill_ring.pop_front();
            }

            // Add new kill.
            kill_ring.push_back(kill);

            self.set_free(point); // Truncate input buffer.
            if self.0.mark.load().is_some_and(|mark| mark > point) {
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
            self.output_char(Bell);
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
            self.output_char(Bell);
        }
    }

    // Yank from kill-ring.
    pub fn yank(&self) {
        // Handle previous yanks.
        let kill = self.kill_ring().back().cloned();
        if let Some(kill) = kill {
            self.insert_string(&kill);
        } else {
            self.output_char(Bell);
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
        self.insert_char(Semicolon);
    }

    // Do colon processing.
    pub fn do_colon(&self) {
        if self.at_start()
            && let Some(session) = self.session()
        {
            let reply_sendlist = session.reply_sendlist();
            self.insert_string(&reply_sendlist);
        }
        self.insert_char(Colon);
    }

    // Accept input line.
    pub fn accept_input(&self) {
        let Some(session) = self.session() else { return };

        if self.0.login_timeout.lock().is_some() {
            self.reset_login_timeout();
        }

        let free = self.free();
        self.data()[free] = Null; // Make input line null-terminated.

        // Check if initial option negotiations are pending.
        if is_welcome(&self.0.echo_callback)
            && is_welcome(&self.0.lsga_callback)
            && is_welcome(&self.0.rsga_callback)
            && is_welcome(&self.0.lbin_callback)
            && is_welcome(&self.0.rbin_callback)
        {
            // Assume this is a raw TCP connection.
            self.0.lsga.store(TELNET_ENABLED);
            self.0.rsga.store(TELNET_ENABLED);
            self.0.lbin.store(TELNET_ENABLED);
            self.0.rbin.store(TELNET_ENABLED);
            self.0.echo.store(0);
            self.0.naws.store(0);
            self.0.echo_callback.store(None);
            self.0.lsga_callback.store(None);
            self.0.rsga_callback.store(None);
            self.0.lbin_callback.store(None);
            self.0.rbin_callback.store(None);
            self.0.naws_callback.store(None);
            self.output(concat!(
                "You don't appear to be running a telnet client.  Assuming raw ",
                "TCP connection.\n(Use C-x C-e to toggle remote echo if you ",
                "need it.)\n\n"
            ));
            self.welcome();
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
            while session.output_next(self) {
                session.acknowledge_output();
            }
        }

        if self.undrawn() {
            // Line undrawn, queue as text output.
            session.output(&line);
            session.output_char(Newline);
        } else {
            // Jump to end of line and echo newline.
            if !self.at_end() {
                self.end_of_line();
            }
            self.echo_char(Newline);
        }

        self.set_point(0); // Wipe input line. (data intact)
        self.set_free(0);
        self.set_mark(None); // Wipe mark.
        self.0.prompt.lock().clear(); // Wipe prompt.

        session.handle_input(&line); // Call state-specific input line processor.

        let mut data = self.data();
        if data.len() > Self::INPUT_SIZE {
            // Drop buffer back to normal size.
            *data = vec![Null; Self::INPUT_SIZE];
            self.set_point(0);
            self.set_free(0);
            self.set_mark(None);
        }
    }

    // Insert character at point.
    pub fn insert_char(&self, ch: char) {
        if (ch >= Space && ch < Delete) || (ch >= NBSpace && ch <= y_umlaut) {
            let (point, free) = (self.0.point.load(), self.free());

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
                self.echo("\x1b[@"); // Insert character. // XXX ANSI!
                while lines > 0 {
                    // Handle line wrapping.
                    lines -= 1;
                    // Go to the start of the next line and insert a character.
                    self.echo("\r\n\x1b[@"); // XXX ANSI!
                    wrap += self.width(); // Find wrapped character.
                    self.echo_char(if wrap < free as i32 { self.data_at(wrap as usize) } else { Space }); // Echo wrapped character.
                }
                if self.end_line() > self.point_line() {
                    // Move cursor back to point.
                    let columns = 1 - self.point_column();
                    // XXX ANSI!
                    let lines = self.end_line() - self.point_line();
                    self.echo(&format!("\x1b[{lines}A"));
                    if columns > 0 {
                        self.echo(&format!("\x1b[{columns}D"));
                    } else if columns < 0 {
                        let columns = -columns;
                        self.echo(&format!("\x1b[{columns}C"));
                    }
                }
                // Insert character at point, echo if necessary.
                self.data()[point] = ch;
                self.set_point(point + 1);
                self.echo_char(ch);
                if self.point_column() == 0 {
                    // Force line wrapping.
                    self.echo_char(self.data_at(point + 1));
                    self.echo_char(Backspace);
                }
            }
        } else {
            self.output_char(Bell);
        }
    }

    // Move point forward one character.
    pub fn forward_char(&self) {
        if !self.at_end() {
            self.set_point(self.0.point.load() + 1); // Change point in buffer.
            if self.point_column() != 0 {
                // Advance cursor on current line.
                self.echo("\x1b[C"); // XXX ANSI!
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
                self.echo_char(Backspace);
            } else {
                // Move to end of previous screen line.
                let columns = self.width() - 1;
                self.echo(&format!("\x1b[A\x1b[{columns}C")); // XXX ANSI!
            }
            self.set_point(self.0.point.load() - 1); // Change point in buffer.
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
            let (point, free) = (self.0.point.load(), self.free());

            self.echo("\x1b[P"); // Delete character. // XXX ANSI!
            // Make room for the new character if necessary.
            if !self.at_end() {
                let mut lines = self.end_line() - self.point_line();
                let mut wrap = point as i32 - self.point_column();
                while lines > 0 {
                    // Handle line wrapping.
                    lines -= 1;
                    // Go to the end of the current line.
                    let columns = self.width() - 1;
                    self.echo(&format!("\r\x1b[{columns}C")); // XXX ANSI!
                    wrap += self.width(); // Find wrapped character.
                    self.echo_char(if wrap < free as i32 { self.data_at(wrap as usize) } else { Space }); // Echo wrapped character.
                    // Force line wrap and delete a character.
                    self.echo(" \x08\x1b[P"); // XXX ANSI!
                }
                if self.end_line() > self.point_line() {
                    // Move cursor back to point.
                    let columns = -self.point_column();
                    // XXX ANSI!
                    let lines = self.end_line() - self.point_line();
                    self.echo(&format!("\x1b[{lines}A"));
                    if columns > 0 {
                        self.echo(&format!("\x1b[{columns}D"));
                    } else if columns < 0 {
                        let columns = -columns;
                        self.echo(&format!("\x1b[{columns}C"));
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
            self.output_char(Bell);
        } else {
            if self.at_end() {
                self.backward_char();
            }
            self.backward_char(); // Move back to the first character.
            let point = self.0.point.load();
            self.data().swap(point, point + 1);
            self.echo_char(self.data_at(point));
            self.echo_char(self.data_at(point + 1));
            self.set_point(point + 2);
            if self.point_column() == 0 {
                // Force line wrapping.
                self.echo_char(if self.at_end() { Space } else { self.data_at(point + 2) });
                self.echo_char(Backspace);
            }
        }
    }

    // Is point before the end of the input, at a character which is alphabetic (or not)?
    fn at_alpha(&self, alpha: bool) -> bool {
        self.0.point.load() < self.free() && isalpha(self.data_at(self.0.point.load())) == alpha
    }

    // Is point after the start of the input, after a character which is alphabetic (or not)?
    fn after_alpha(&self, alpha: bool) -> bool {
        self.0.point.load() > 0 && isalpha(self.data_at(self.0.point.load() - 1)) == alpha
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
    fn change_case(&self, upper: bool) {
        let point = self.0.point.load();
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
    fn wrap_word(&self) {
        if self.point_column() == 0 {
            // Force line wrapping.
            self.echo_char(if self.at_end() { Space } else { self.data_at(self.0.point.load()) });
            self.echo_char(Backspace);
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
        self.output_char(Bell);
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
                    data.resize(n + Self::INPUT_SIZE, Null);
                }
            }
            let n = char::from(buf[from]);
            from += 1;
            let state = self.state();

            // Telnet commands can appear anywhere in the input, even in the middle
            // of an editing sequence (such as an escape sequence or a compose
            // sequence), so save the editing state to resume after the command.
            // (Telnet command states all use values from 240 to 255.)
            if n == TelnetIAC && state != Null && state < TelnetSubnegotiationEnd {
                self.0.resume_state.store(state);
                self.set_state(TelnetIAC);
                continue;
            }

            match state {
                TelnetIAC => match n {
                    TelnetAbortOutput => {
                        // Abort all output data.
                        self.output_buffer().reset();
                        self.resume_state();
                    }
                    TelnetAreYouThere => {
                        // Are we here?  Yes!  Queue confirmation to command queue,
                        // to be output as soon as possible.
                        self.command_str("\r\n[Yes]\r\n");
                        self.resume_state();
                    }
                    TelnetEraseCharacter => {
                        // Erase last input character.
                        self.erase_char();
                        self.resume_state();
                    }
                    TelnetEraseLine => {
                        // Erase current input line.
                        self.erase_line();
                        self.resume_state();
                    }
                    TelnetWill | TelnetWont | TelnetDo | TelnetDont | TelnetSubnegotiationBegin => {
                        // Option negotiation/subnegotiation.  Remember which type.
                        self.set_state(n);
                    }
                    TelnetIAC => {
                        // Escaped (doubled) TelnetIAC is data.  (This abandons
                        // any interrupted editing sequence.)
                        self.insert_char(TelnetIAC);
                        self.set_state(Null);
                        self.0.resume_state.store(Null);
                    }
                    _ => {
                        // Ignore any other telnet command.
                        self.resume_state();
                    }
                },
                TelnetWill | TelnetWont => {
                    // Negotiate remote option.
                    match n {
                        TelnetTransmitBinary => {
                            if state == TelnetWill {
                                self.0.rbin.store(self.rbin() | TELNET_WILL_WONT);
                                if self.rbin() & TELNET_DO_DONT == 0 {
                                    // Turn on TRANSMIT-BINARY option.
                                    self.0.rbin.store(self.rbin() | TELNET_DO_DONT);
                                    self.command(&[TelnetIAC, TelnetDo, TelnetTransmitBinary]);

                                    // Me, too!
                                    if self.lbin() == 0 {
                                        self.set_lbin(self.0.lbin_callback.load(), true);
                                    }
                                }
                            } else {
                                self.0.rbin.store(self.rbin() & !TELNET_WILL_WONT);
                                if self.rbin() & TELNET_DO_DONT != 0 {
                                    // Turn off TRANSMIT-BINARY option.
                                    self.0.rbin.store(self.rbin() & !TELNET_DO_DONT);
                                    self.command(&[TelnetIAC, TelnetDont, TelnetTransmitBinary]);
                                }
                            }
                            if let Some(callback) = self.0.rbin_callback.load() {
                                callback(self);
                                self.0.rbin_callback.store(None);
                            }
                        }
                        TelnetSuppressGoAhead => {
                            if state == TelnetWill {
                                self.0.rsga.store(self.rsga() | TELNET_WILL_WONT);
                                if self.rsga() & TELNET_DO_DONT == 0 {
                                    // Turn on SUPPRESS-GO-AHEAD option.
                                    self.0.rsga.store(self.rsga() | TELNET_DO_DONT);
                                    self.command(&[TelnetIAC, TelnetDo, TelnetSuppressGoAhead]);

                                    // Me, too!
                                    if self.lsga() == 0 {
                                        self.set_lsga(self.0.lsga_callback.load(), true);
                                    }
                                }
                            } else {
                                self.0.rsga.store(self.rsga() & !TELNET_WILL_WONT);
                                if self.rsga() & TELNET_DO_DONT != 0 {
                                    // Turn off SUPPRESS-GO-AHEAD option.
                                    self.0.rsga.store(self.rsga() & !TELNET_DO_DONT);
                                    self.command(&[TelnetIAC, TelnetDont, TelnetSuppressGoAhead]);
                                }
                            }
                            if let Some(callback) = self.0.rsga_callback.load() {
                                callback(self);
                                self.0.rsga_callback.store(None);
                            }
                        }
                        TelnetNAWS => {
                            if state == TelnetWill {
                                self.0.naws.store(self.naws() | TELNET_WILL_WONT);
                                if self.naws() & TELNET_DO_DONT == 0 {
                                    // Turn on NAWS option.
                                    self.0.naws.store(self.naws() | TELNET_DO_DONT);
                                    self.command(&[TelnetIAC, TelnetDo, TelnetNAWS]);
                                }
                            } else {
                                self.0.naws.store(self.naws() & !TELNET_WILL_WONT);
                                if self.naws() & TELNET_DO_DONT != 0 {
                                    // Turn off NAWS option.
                                    self.0.naws.store(self.naws() & !TELNET_DO_DONT);
                                    self.command(&[TelnetIAC, TelnetDont, TelnetNAWS]);
                                }
                            }
                            if let Some(callback) = self.0.naws_callback.load() {
                                callback(self);
                                self.0.naws_callback.store(None);
                            }
                        }
                        TelnetTimingMark => {
                            if self.outstanding() != 0 {
                                self.set_outstanding(self.outstanding() - 1);
                            }
                            if self.acknowledge()
                                && let Some(session) = self.session()
                            {
                                session.acknowledge_output();
                            }
                            if self.outstanding() == 0 {
                                self.set_acknowledge(true);
                            }
                        }
                        _ => {
                            // Don't know this option, refuse it.
                            if state == TelnetWill {
                                self.command(&[TelnetIAC, TelnetDont, n]);
                            }
                        }
                    }
                    self.resume_state();
                }
                TelnetDo | TelnetDont => {
                    // Negotiate local option.
                    match n {
                        TelnetTransmitBinary => {
                            if state == TelnetDo {
                                self.0.lbin.store(self.lbin() | TELNET_DO_DONT);
                                if self.lbin() & TELNET_WILL_WONT == 0 {
                                    // Turn on TRANSMIT-BINARY option.
                                    self.0.lbin.store(self.lbin() | TELNET_WILL_WONT);
                                    self.command(&[TelnetIAC, TelnetWill, TelnetTransmitBinary]);

                                    // You can too.
                                    if self.rbin() == 0 {
                                        self.set_rbin(self.0.rbin_callback.load(), true);
                                    }
                                }
                            } else {
                                self.0.lbin.store(self.lbin() & !TELNET_DO_DONT);
                                if self.lbin() & TELNET_WILL_WONT != 0 {
                                    // Turn off TRANSMIT-BINARY option.
                                    self.0.lbin.store(self.lbin() & !TELNET_WILL_WONT);
                                    self.command(&[TelnetIAC, TelnetWont, TelnetTransmitBinary]);
                                }
                            }
                            if let Some(callback) = self.0.lbin_callback.load() {
                                callback(self);
                                self.0.lbin_callback.store(None);
                            }
                        }
                        TelnetEcho => {
                            if state == TelnetDo {
                                self.0.echo.store(self.echo_option() | TELNET_DO_DONT);
                                if self.echo_option() & TELNET_WILL_WONT == 0 {
                                    // Turn on ECHO option.
                                    self.0.echo.store(self.echo_option() | TELNET_WILL_WONT);
                                    self.command(&[TelnetIAC, TelnetWill, TelnetEcho]);
                                }
                            } else {
                                self.0.echo.store(self.echo_option() & !TELNET_DO_DONT);
                                if self.echo_option() & TELNET_WILL_WONT != 0 {
                                    // Turn off ECHO option.
                                    self.0.echo.store(self.echo_option() & !TELNET_WILL_WONT);
                                    self.command(&[TelnetIAC, TelnetWont, TelnetEcho]);
                                }
                            }
                            if let Some(callback) = self.0.echo_callback.load() {
                                callback(self);
                                self.0.echo_callback.store(None);
                            }
                        }
                        TelnetSuppressGoAhead => {
                            if state == TelnetDo {
                                self.0.lsga.store(self.lsga() | TELNET_DO_DONT);
                                if self.lsga() & TELNET_WILL_WONT == 0 {
                                    // Turn on SUPPRESS-GO-AHEAD option.
                                    self.0.lsga.store(self.lsga() | TELNET_WILL_WONT);
                                    self.command(&[TelnetIAC, TelnetWill, TelnetSuppressGoAhead]);

                                    // You can too.
                                    if self.rsga() == 0 {
                                        self.set_rsga(self.0.rsga_callback.load(), true);
                                    }
                                }
                            } else {
                                self.0.lsga.store(self.lsga() & !TELNET_DO_DONT);
                                if self.lsga() & TELNET_WILL_WONT != 0 {
                                    // Turn off SUPPRESS-GO-AHEAD option.
                                    self.0.lsga.store(self.lsga() & !TELNET_WILL_WONT);
                                    self.command(&[TelnetIAC, TelnetWont, TelnetSuppressGoAhead]);
                                }
                            }
                            if let Some(callback) = self.0.lsga_callback.load() {
                                callback(self);
                                self.0.lsga_callback.store(None);
                            }
                        }
                        _ => {
                            // Don't know this option, refuse it.
                            if state == TelnetDo {
                                self.command(&[TelnetIAC, TelnetWont, n]);
                            }
                        }
                    }
                    self.resume_state();
                }
                TelnetSubnegotiationBegin | TelnetSubnegotiationEnd => {
                    // Process option subnegotiation sequence.
                    if state == TelnetSubnegotiationBegin && n == TelnetIAC {
                        // Watch for IAC in subnegotiation sequence.
                        self.set_state(TelnetSubnegotiationEnd);
                        continue;
                    } else if state == TelnetSubnegotiationEnd {
                        // Received IAC during subnegotiation sequence, check for SE.
                        if n == TelnetSubnegotiationEnd {
                            // Subnegotiation sequence is complete.
                            match self.sb_state() {
                                TelnetSubnegotiationState::NawsDone => {
                                    // NAWS subnegotiation was successful; set the new size.
                                    self.set_width(self.naws_width());
                                    self.set_height(self.naws_height());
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
                            self.set_state(TelnetSubnegotiationBegin);
                        }

                        // Allow doubled IAC to fall through as data, ignore others.
                        if n != TelnetIAC {
                            continue;
                        }
                    }

                    // Process subnegotiation data.
                    match self.sb_state() {
                        TelnetSubnegotiationState::Idle => {
                            // Get subnegotiation option.
                            match n {
                                TelnetNAWS => {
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
                Return => {
                    // Throw away next character.
                    self.set_state(Null);
                    if n != Null && n != Newline {
                        from -= 1;
                    }
                }
                Escape => match n {
                    '[' | 'O' => self.set_state(CSI),
                    ControlL => {
                        self.undraw_input();
                        self.output("\x1b[H\x1b[J"); // XXX ANSI!
                        self.redraw_input();
                        self.set_state(Null);
                    }
                    'b' => {
                        self.backward_word();
                        self.set_state(Null);
                    }
                    'c' => {
                        self.capitalize_word();
                        self.set_state(Null);
                    }
                    'd' => {
                        self.delete_word();
                        self.set_state(Null);
                    }
                    'f' => {
                        self.forward_word();
                        self.set_state(Null);
                    }
                    'l' => {
                        self.downcase_word();
                        self.set_state(Null);
                    }
                    't' => {
                        self.transpose_words();
                        self.set_state(Null);
                    }
                    'u' => {
                        self.upcase_word();
                        self.set_state(Null);
                    }
                    Backspace | Delete => {
                        self.erase_word();
                        self.set_state(Null);
                    }
                    _ => {
                        self.output_char(Bell);
                        self.set_state(Null);
                    }
                },
                CSI => {
                    match n {
                        'A' => self.previous_line(),
                        'B' => self.next_line(),
                        'C' => self.forward_char(),
                        'D' => self.backward_char(),
                        _ => self.output_char(Bell),
                    }
                    self.set_state(Null);
                }
                ControlC => {
                    // Compose character.
                    self.set_state(Null);
                    match n {
                        // Extended compose sequences.
                        ControlI => self.set_state(ControlI),       // Compose Icelandic character.
                        ControlL => self.set_state(ControlL),       // Compose ligature.
                        ControlO => self.set_state(DegreeSign),     // Compose ring-accented character.
                        Quote => self.set_state(Umlaut),            // Compose umlaut-accented character.
                        Backquote => self.set_state(Backquote),     // Compose grave-accented character.
                        SingleQuote => self.set_state(AcuteAccent), // Compose acute-accented character.
                        Carat => self.set_state(Carat),             // Compose circumflex-accented character.
                        Tilde => self.set_state(Tilde),             // Compose tilde-accented character.
                        Slash => self.set_state(Slash),             // Compose slash-accented character.
                        Comma => self.set_state(Cedilla),           // Compose cedilla-accented character.

                        // Simple compose sequences.
                        ControlN => self.insert_char(NotSign),
                        ControlU => self.insert_char(MicroSign),
                        ControlY => self.insert_char(YenSign),
                        Space => self.insert_char(NBSpace),
                        Exclamation => self.insert_char(InvertedExclamation),
                        PoundSign => self.insert_char(PoundSterling),
                        DollarSign => self.insert_char(GeneralCurrencySign),
                        Period => self.insert_char(MiddleDot),
                        One => self.insert_char(SuperscriptOne),
                        Two => self.insert_char(SuperscriptTwo),
                        Three => self.insert_char(SuperscriptThree),
                        Plus => self.insert_char(PlusMinus),
                        Minus => self.insert_char(SoftHyphen),
                        LessThan => self.insert_char(LeftAngleQuote),
                        GreaterThan => self.insert_char(RightAngleQuote),
                        Question => self.insert_char(InvertedQuestion),
                        'A' => self.insert_char(A_acute),
                        'C' => self.insert_char(Copyright),
                        'E' => self.insert_char(E_acute),
                        'F' => self.insert_char(FeminineOrdinal),
                        'I' => self.insert_char(I_acute),
                        'M' => self.insert_char(MasculineOrdinal),
                        'N' => self.insert_char(N_tilde),
                        'O' => self.insert_char(O_acute),
                        'P' => self.insert_char(ParagraphSign),
                        'R' => self.insert_char(RegisteredTrademark),
                        'S' => self.insert_char(SectionSign),
                        'U' => self.insert_char(U_acute),
                        'Y' => self.insert_char(Y_acute),
                        'a' => self.insert_char(a_acute),
                        'c' => self.insert_char(CentSign),
                        'd' => self.insert_char(DegreeSign),
                        'e' => self.insert_char(e_acute),
                        'i' => self.insert_char(i_acute),
                        'n' => self.insert_char(n_tilde),
                        'o' => self.insert_char(o_acute),
                        'u' => self.insert_char(u_acute),
                        'x' => self.insert_char(MultiplySign),
                        'y' => self.insert_char(y_acute),
                        VerticalBar => self.insert_char(BrokenVerticalBar),
                        Underscore => self.insert_char(MacronAccent),
                        _ => self.output_char(Bell),
                    }
                }
                ControlX => {
                    // Command character.
                    self.set_state(Null);
                    match n {
                        ControlE => self.set_echo(!self.get_echo()), // Toggle remote echo.
                        _ => self.output_char(Bell),
                    }
                }
                Umlaut => {
                    // Compose umlaut-accented character.
                    match n {
                        Quote => self.insert_char(Umlaut),
                        'A' => self.insert_char(A_umlaut),
                        'E' => self.insert_char(E_umlaut),
                        'I' => self.insert_char(I_umlaut),
                        'O' => self.insert_char(O_umlaut),
                        'U' => self.insert_char(U_umlaut),
                        'a' => self.insert_char(a_umlaut),
                        'e' => self.insert_char(e_umlaut),
                        'i' => self.insert_char(i_umlaut),
                        'o' => self.insert_char(o_umlaut),
                        'u' => self.insert_char(u_umlaut),
                        'y' => self.insert_char(y_umlaut),
                        _ => self.output_char(Bell),
                    }
                    self.set_state(Null);
                }
                Backquote => {
                    // Compose grave-accented character.
                    match n {
                        Backquote => self.insert_char(Backquote),
                        'A' => self.insert_char(A_grave),
                        'E' => self.insert_char(E_grave),
                        'I' => self.insert_char(I_grave),
                        'O' => self.insert_char(O_grave),
                        'U' => self.insert_char(U_grave),
                        'a' => self.insert_char(a_grave),
                        'e' => self.insert_char(e_grave),
                        'i' => self.insert_char(i_grave),
                        'o' => self.insert_char(o_grave),
                        'u' => self.insert_char(u_grave),
                        _ => self.output_char(Bell),
                    }
                    self.set_state(Null);
                }
                AcuteAccent => {
                    // Compose acute-accented character.
                    match n {
                        SingleQuote => self.insert_char(AcuteAccent),
                        'A' => self.insert_char(A_acute),
                        'E' => self.insert_char(E_acute),
                        'I' => self.insert_char(I_acute),
                        'O' => self.insert_char(O_acute),
                        'U' => self.insert_char(U_acute),
                        'Y' => self.insert_char(Y_acute),
                        'a' => self.insert_char(a_acute),
                        'e' => self.insert_char(e_acute),
                        'i' => self.insert_char(i_acute),
                        'o' => self.insert_char(o_acute),
                        'u' => self.insert_char(u_acute),
                        'y' => self.insert_char(y_acute),
                        _ => self.output_char(Bell),
                    }
                    self.set_state(Null);
                }
                Carat => {
                    // Compose circumflex-accented character.
                    match n {
                        Carat => self.insert_char(Carat),
                        'A' => self.insert_char(A_circumflex),
                        'E' => self.insert_char(E_circumflex),
                        'I' => self.insert_char(I_circumflex),
                        'O' => self.insert_char(O_circumflex),
                        'U' => self.insert_char(U_circumflex),
                        'a' => self.insert_char(a_circumflex),
                        'e' => self.insert_char(e_circumflex),
                        'i' => self.insert_char(i_circumflex),
                        'o' => self.insert_char(o_circumflex),
                        'u' => self.insert_char(u_circumflex),
                        _ => self.output_char(Bell),
                    }
                    self.set_state(Null);
                }
                Tilde => {
                    // Compose tilde-accented character.
                    match n {
                        Tilde => self.insert_char(Tilde),
                        'A' => self.insert_char(A_tilde),
                        'N' => self.insert_char(N_tilde),
                        'O' => self.insert_char(O_tilde),
                        'a' => self.insert_char(a_tilde),
                        'n' => self.insert_char(n_tilde),
                        'o' => self.insert_char(o_tilde),
                        _ => self.output_char(Bell),
                    }
                    self.set_state(Null);
                }
                DegreeSign => {
                    // Compose ring-accented character.
                    match n {
                        ControlO | 'o' => self.insert_char(DegreeSign),
                        'A' => self.insert_char(A_ring),
                        'a' => self.insert_char(a_ring),
                        _ => self.output_char(Bell),
                    }
                    self.set_state(Null);
                }
                Slash => {
                    // Compose slash-accented character.
                    match n {
                        Slash => self.insert_char(DivisionSign),
                        Two => self.insert_char(OneHalf),
                        Three => self.insert_char(ThreeFourths),
                        Four => self.insert_char(OneFourth),
                        'O' => self.insert_char(O_slash),
                        'o' => self.insert_char(o_slash),
                        _ => self.output_char(Bell),
                    }
                    self.set_state(Null);
                }
                Cedilla => {
                    // Compose cedilla-accented character.
                    match n {
                        Comma => self.insert_char(Cedilla),
                        'C' => self.insert_char(C_cedilla),
                        'c' => self.insert_char(c_cedilla),
                        _ => self.output_char(Bell),
                    }
                    self.set_state(Null);
                }
                ControlI => {
                    // Compose Icelandic character.
                    match n {
                        'E' => self.insert_char(ETH_Icelandic),
                        'T' => self.insert_char(THORN_Icelandic),
                        'e' => self.insert_char(eth_Icelandic),
                        't' => self.insert_char(thorn_Icelandic),
                        _ => self.output_char(Bell),
                    }
                    self.set_state(Null);
                }
                ControlL => {
                    // Compose ligature.
                    match n {
                        'A' => self.insert_char(AE_ligature),
                        'a' => self.insert_char(ae_ligature),
                        's' => self.insert_char(sz_ligature),
                        _ => self.output_char(Bell),
                    }
                    self.set_state(Null);
                }
                _ => {
                    // Normal data.
                    self.set_state(Null);
                    from -= 1; // Backup to current input character.
                    while self.state() == Null && from < from_end && self.free() < self.data().len() && self.fd() != -1 {
                        let n = char::from(buf[from]);
                        from += 1;
                        match n {
                            TelnetIAC => self.set_state(TelnetIAC),
                            ControlA => self.beginning_of_line(),
                            ControlB => self.backward_char(),
                            ControlC => self.set_state(ControlC), // Compose character.
                            ControlD => {
                                if self.close_on_eof() && self.0.point.load() == self.free() && self.free() == 0 {
                                    self.close(true);
                                } else {
                                    self.delete_char();
                                }
                            }
                            ControlE => self.end_of_line(),
                            ControlF => self.forward_char(),
                            ControlK => self.kill_line(),
                            ControlL => {
                                self.undraw_input();
                                self.redraw_input();
                            }
                            ControlN => self.next_line(),
                            ControlP => self.previous_line(),
                            ControlT => self.transpose_chars(),
                            ControlU => self.erase_line(),
                            ControlY => self.yank(),
                            ControlX => self.set_state(ControlX), // Command character.
                            Backspace | Delete => self.erase_char(),
                            Semicolon => self.do_semicolon(),
                            Colon => self.do_colon(),
                            Return => {
                                self.set_state(Return);
                                self.accept_input();
                            }
                            Newline => self.accept_input(),
                            Escape => self.set_state(Escape),
                            CSI => self.set_state(CSI),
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
    fn write_block(stream: &TcpStream, buffer: &Mutex<OutputBuffer>) -> Option<io::Result<usize>> {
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

            // If the telnet TIMING-MARK option doesn't get a response from the
            // remote end, then generate a fake acknowledge locally when the
            // output is fully buffered by the kernel.  Some output might well
            // get lost, but at least the data has passed from the output
            // buffers into the kernel.  That will have to do when end-to-end
            // synchronization can't be done.  Any telnet implementation which
            // follows the telnet specifications is supposed to reject any and
            // all unknown option requests that come in, so the only reason for
            // the TIMING-MARK option to be disabled is if the remote end is
            // really straight TCP or a very broken telnet implementation.
            // If acknowledgements are enabled, all output is dumped to the
            // Telnet buffers as it is queued.

            if !self.acknowledge()
                && let Some(session) = self.session()
            {
                session.acknowledge_output();
                session.output_next(self);
            }
        }

        // Done sending all queued output.
        self.no_write_select();

        // Close connection if ready to.
        if self.closing() && self.outstanding() == 0 {
            self.closed();
            return;
        }

        // If closing, only TIMING-MARK replies are still awaited.  Don't wait
        // for them forever, since raw TCP clients never reply.
        if self.closing() && self.0.close_timeout.lock().is_none() {
            // (The telnet reference is weak here too.)
            let telnet = Arc::downgrade(&self.0);
            let handle = tokio::spawn(async move {
                sleep(Self::CLOSE_TIMEOUT_TIME).await;

                let _server = SERVER.lock();
                let id = tokio::task::id();
                if let Some(telnet) = telnet.upgrade().map(Telnet)
                    && telnet.0.close_timeout.lock().as_ref().is_some_and(|handle| handle.id() == id)
                {
                    *telnet.0.close_timeout.lock() = None;
                    telnet.closed(); // Stop waiting for TIMING-MARK replies.
                    telnet.server().notify();
                }
            });
            *self.0.close_timeout.lock() = Some(handle.abort_handle());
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
    // TCP may wait a while (40 ms on Linux) before it acknowledges data, in
    // case there is output to send the acknowledgment with.  A client which
    // doesn't set TCP_NODELAY holds back what is typed next until the last
    // piece is acknowledged, so when nothing is echoed (a password, or a
    // client which echoes for itself) each piece typed would wait that long.
    //
    // TCP_QUICKACK is a Linux option, and it doesn't stay set: the kernel
    // leaves this mode again by itself.  So this is called after every read.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    pub fn quick_ack(stream: &TcpStream) {
        let _ = stream.set_quickack(true);
    }

    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    pub fn quick_ack(_stream: &TcpStream) {}

    // Spawn a task to handle the selected I/O events as they occur, until the
    // connection is closed.  (This replaces the select() loop.)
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

// Check if an option callback is still pending for the initial option negotiations.
fn is_welcome(callback: &AtomicCell<Option<CallbackFuncPtr>>) -> bool {
    callback.load().is_some_and(|callback| std::ptr::fn_addr_eq(callback, Telnet::welcome as CallbackFuncPtr))
}

const fn assert_send_sync_static<T: Send + Sync + 'static>() {}
const _: () = {
    assert_send_sync_static::<CallbackFuncPtr>();
    assert_send_sync_static::<TelnetSubnegotiationState>();
    assert_send_sync_static::<Select>();
    assert_send_sync_static::<Telnet>();
    assert_send_sync_static::<TelnetInner>();
};
