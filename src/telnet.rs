// -*- Rust -*-
//
// The TELNET protocol: the connection to a client, with its options and commands.
//
// Copyright 1992-2026 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

// The telnet command and option codes keep their original names, to match
// the character constants they are used with.
use crate::VERSION;
use crate::atomic::AtomicAbortHandleOption;
use crate::connection::{Connection, ConnectionMsg};
use crate::constants::*;
use crate::editor::{EchoControl, Editor, EditorMsg};
use crate::login::Login;
use crate::server::Server;
use crate::terminal::{Terminal, TerminalType};
use async_backtrace::frame;
use crossbeam_utils::atomic::AtomicCell;
use parking_lot::{Mutex, MutexGuard};
use socket2::SockRef;
use std::collections::VecDeque;
use std::fmt;
use std::io::{self, ErrorKind, IoSlice};
use std::net::Shutdown;
use std::os::fd::{AsRawFd, RawFd};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU8, AtomicUsize, Ordering};
use std::time::Duration;
use tokio::io::Interest;
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio::time::sleep;
use tracing::{Instrument, warn};

// Define an enum of TELNET codes.  A code converts to a byte, and a byte to a code if it is one of those known here.
macro_rules! telnet_codes {
    (
        $(#[$meta:meta])*
        pub enum $name:ident {
            $($variant:ident = $code:literal,)*
        }
    ) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        #[repr(u8)]
        pub enum $name {
            $($variant = $code,)*
        }

        impl From<$name> for u8 {
            fn from(code: $name) -> u8 {
                code as u8
            }
        }

        impl TryFrom<u8> for $name {
            type Error = u8; // the byte, which is no code known here

            fn try_from(byte: u8) -> Result<Self, u8> {
                match byte {
                    $($code => Ok($name::$variant),)*
                    _ => Err(byte),
                }
            }
        }
    };
}

telnet_codes! {
    // Telnet commands.
    pub enum TelnetCommand {
        SubnegotiationEnd = 240,
        NOP = 241,
        DataMark = 242,
        Break = 243,
        InterruptProcess = 244,
        AbortOutput = 245,
        AreYouThere = 246,
        EraseCharacter = 247,
        EraseLine = 248,
        GoAhead = 249,
        SubnegotiationBegin = 250,
        Will = 251,
        Wont = 252,
        Do = 253,
        Dont = 254,
        IAC = 255,
    }
}

telnet_codes! {
    // Telnet options.
    pub enum TelnetOption {
        TransmitBinary = 0,
        Echo = 1,
        SuppressGoAhead = 3,
        TimingMark = 6,
        NAWS = 31,
    }
}

// Telnet options are stored in a single byte each, with bit 0 representing WILL or WON'T state and bit 1 representing
// DO or DON'T state.  The option is only enabled when both bits are set.

// Telnet option bits.
pub const TELNET_WILL_WONT: u8 = 1;
pub const TELNET_DO_DONT: u8 = 2;
pub const TELNET_ENABLED: u8 = TELNET_DO_DONT | TELNET_WILL_WONT;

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

// I/O events selected for a connection.  (This replaces the fd_set bits used for select() by the C++ FDTable class.)
#[derive(Debug)]
pub struct Select {
    pub read: AtomicCell<bool>,  // selected for reading?
    pub write: AtomicCell<bool>, // selected for writing?
}

impl Select {
    pub const fn new() -> Self {
        Select { read: AtomicCell::new(false), write: AtomicCell::new(false) }
    }

    pub fn set(&self, flag: &AtomicCell<bool>, value: bool) {
        flag.store(value);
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
}

impl Default for Select {
    fn default() -> Self {
        Self::new()
    }
}

// Output to a connection which hasn't been written yet.
//
// Commands are written before the data, except when part of a sequence of the data has been written, which is then finished
// first.  (The system decides how much it takes at a time, so it can stop anywhere.)  A Synch comes before the commands.
#[derive(Debug, Default)]
pub struct TelnetOutput {
    pub commands: VecDeque<u8>, // pending command output
    pub data: VecDeque<u8>,     // pending data output
    pub unfinished: usize,      // bytes at the start of the data which finish a sequence
    pub synch: usize,           // bytes of a Synch which are still to be written
}

impl TelnetOutput {
    pub const KEEP_SIZE: usize = 4096; // size of an empty buffer to keep

    const IAC: u8 = TelnetCommand::IAC as u8;

    // The Synch signal makes the client skip what it hasn't displayed yet, up to the Data Mark.  It is written as urgent data, so
    // the client hears about it before it gets there.
    const SYNCH: [u8; 2] = [Self::IAC, TelnetCommand::DataMark as u8];

    // Is there nothing to write?
    pub fn is_empty(&self) -> bool {
        self.commands.is_empty() && self.data.is_empty() && self.synch == 0
    }

    // Queue a character of data, as it is sent.
    pub fn push(&mut self, byte: char) {
        const IAC: char = TelnetCommand::IAC as u8 as char;
        match byte {
            IAC => self.data.extend([Self::IAC, Self::IAC]),            // command escape: double it
            RETURN => self.data.extend([RETURN as u8, NULL as u8]),     // carriage return: send "\r\0"
            NEWLINE => self.data.extend([RETURN as u8, NEWLINE as u8]), // newline: send "\r\n"
            _ => self.data.push_back(byte as u8),                       // normal character: send it
        }
    }

    // Queue a TIMING-MARK option, among the data.
    pub fn timing_mark(&mut self) {
        self.data.extend([Self::IAC, TelnetCommand::Do as u8, TelnetOption::TimingMark as u8]);
    }

    // Destroy all output.
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    // Abort the data: destroy it, except for the rest of a sequence which has been started, and send a Synch.  Returns how many
    // timing marks were destroyed.
    pub fn abort(&mut self) -> usize {
        let mut timing_marks = 0;
        let mut pos = self.unfinished;
        while pos < self.data.len() {
            let len = Self::sequence_len(&self.data, pos);
            timing_marks += usize::from(len == 3);
            pos += len;
        }
        self.data.truncate(self.unfinished);
        self.synch = if self.synch == 1 { 1 } else { Self::SYNCH.len() };
        timing_marks
    }

    // Write what comes next, as much of it as is taken.  (This is told whether it is urgent.)  Returns None if there is nothing to
    // write.
    pub fn write(&mut self, write: impl FnOnce(&[IoSlice<'_>], bool) -> io::Result<usize>) -> Option<io::Result<usize>> {
        if self.synch > 0 && self.unfinished == 0 {
            let result = write(&[IoSlice::new(&Self::SYNCH[Self::SYNCH.len() - self.synch..])], true);
            if let Ok(written) = result {
                self.synch -= written;
            }
            return Some(result);
        }

        let commands = self.unfinished == 0 && !self.commands.is_empty();
        let output = if commands { &mut self.commands } else { &mut self.data };
        let len = if self.unfinished > 0 { self.unfinished } else { output.len() };
        if len == 0 {
            return None;
        }

        let (front, back) = output.as_slices();
        let front = &front[..len.min(front.len())];
        let back = &back[..len - front.len()];
        let result = write(&[IoSlice::new(front), IoSlice::new(back)], false);
        if let Ok(written) = result {
            if self.unfinished > 0 {
                self.unfinished -= written;
            } else if !commands {
                self.unfinished = Self::missing(output, written);
            }
            output.drain(..written);
            if output.is_empty() {
                output.shrink_to(Self::KEEP_SIZE); // (Don't keep the memory of a long output.)
            }
        }
        Some(result)
    }

    // How many bytes are missing from the last sequence of the data, if this many have been written?
    fn missing(data: &VecDeque<u8>, written: usize) -> usize {
        let mut pos = 0;
        while pos < written {
            pos += Self::sequence_len(data, pos);
        }
        pos - written
    }

    // Get the length of the sequence of the data which starts here.
    fn sequence_len(data: &VecDeque<u8>, pos: usize) -> usize {
        match data[pos] {
            Self::IAC if data[pos + 1] == Self::IAC => 2,
            Self::IAC => 3, // (TIMING-MARK is the only option which is sent among the data.)
            byte if byte == RETURN as u8 => 2,
            _ => 1,
        }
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
    pub server: Server,                           // server this connection belongs to
    pub editor: Editor,                           // line editor for this connection
    pub tx: mpsc::UnboundedSender<ConnectionMsg>, // mailbox of this connection
    pub input: Mutex<Vec<u8>>,                    // input for the editor, collected while reading
    pub any_input: AtomicBool,                    // any input for the editor so far?
    pub unechoed: AtomicBool,                     // did input which the server didn't echo leave the cursor within a line?
    pub skip_newline: AtomicBool,                 // skip the character after a carriage return which wasn't passed on?
    pub terminal: Mutex<Option<Terminal>>,        // terminal, until the connection is ready for a login
    pub fd: AtomicI32,                            // file descriptor
    pub select: Select,                           // I/O events selected
    pub stream: Mutex<Option<Arc<TcpStream>>>,    // TCP connection
    pub naws_width: AtomicI32,                    // NAWS negotiated screen width
    pub naws_height: AtomicI32,                   // NAWS negotiated screen height
    pub output: Mutex<TelnetOutput>,              // pending output
    pub aborting: AtomicUsize,                    // how many times output from the editor has been aborted, of which more could come
    pub outstanding: AtomicI32,                   // outstanding acknowledgement count
    pub state: AtomicU8,                          // input state (0/\r/IAC/WILL/WONT/DO/DONT/SB)
    pub unwritten: AtomicUsize,                   // entries to acknowledge when the output has been written
    pub input_ended: AtomicBool,                  // has the client hung up?  (It could still be reading.)
    pub broken: AtomicBool,                       // can nothing more be written?
    pub closing: AtomicBool,                      // connection closing?
    pub intentional: AtomicBool,                  // was the connection closed by the server, or by a command?
    pub detaching: AtomicBool,                    // login or session to be detached?
    pub finished: AtomicBool,                     // connection finished with, and to be closed now?
    pub close_timeout: AtomicAbortHandleOption,   // close timeout task
    pub acknowledge: AtomicBool,                  // use telnet TIMING-MARK option?
    pub echo: AtomicU8,                           // ECHO option (local)
    pub lsga: AtomicU8,                           // SUPPRESS-GO-AHEAD option (local)
    pub rsga: AtomicU8,                           // SUPPRESS-GO-AHEAD option (remote)
    pub lbin: AtomicU8,                           // TRANSMIT-BINARY option (local)
    pub rbin: AtomicU8,                           // TRANSMIT-BINARY option (remote)
    pub naws: AtomicU8,                           // NAWS option (remote)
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

    // queue output byte
    pub fn output_char(&self, byte: char) {
        self.pending().push(byte);
        self.write_select();
    }

    // queue output data
    pub fn output(&self, buf: &str) {
        if buf.is_empty() {
            return; // return if no data
        }
        {
            let mut output = self.pending();
            for byte in buf.chars() {
                output.push(byte);
            }
        }
        self.write_select();
    }

    // queue output data (with length)
    pub fn output_chars(&self, buf: &[char]) {
        if buf.is_empty() {
            return; // return if no data
        }
        {
            let mut output = self.pending();
            for &byte in buf {
                output.push(byte);
            }
        }
        self.write_select();
    }

    // Queue command bytes.
    pub fn command(&self, bytes: &[u8]) {
        self.pending().commands.extend(bytes);
        self.write_select(); // Always write for command output.
    }

    // Send the command WILL, WON'T, DO or DON'T for an option.  (The option can be one which isn't known here, to refuse
    // it.)
    pub fn negotiate(&self, command: TelnetCommand, option: impl Into<u8>) {
        self.command(&[TelnetCommand::IAC.into(), command.into(), option.into()]);
    }

    // queue command data
    pub fn command_str(&self, buf: &str) {
        if buf.is_empty() {
            return; // return if no data
        }
        self.pending().commands.extend(buf.chars().map(|c| c as u8));
        self.write_select(); // Always write for command output.
    }

    // Queue Telnet TIMING-MARK option.
    pub fn timing_mark(&self) {
        if self.acknowledge() {
            self.increment_outstanding();
            self.pending().timing_mark();
            self.write_select();
        }
    }

    // Send welcome banner.
    pub fn welcome(&self) {
        if !self.welcome_sent() {
            self.output(&format!("\nWelcome to Phoenix! ({VERSION})\n\n"));
            self.set_welcome_sent(true);
        }
    }

    // Stop waiting for the initial option negotiations, and set the options as they are assumed to be.
    fn assume_options(&self) {
        self.0.lsga.store(TELNET_ENABLED, Ordering::Relaxed);
        self.0.rsga.store(TELNET_ENABLED, Ordering::Relaxed);
        self.0.lbin.store(TELNET_ENABLED, Ordering::Relaxed);
        self.0.rbin.store(TELNET_ENABLED, Ordering::Relaxed);
        self.0.echo.store(0, Ordering::Relaxed);
        self.echo_changed();
        self.0.naws.store(0, Ordering::Relaxed);
    }

    // Check the initial option negotiations and send the login prompt.  (This is the C++ Welcome() function; with
    // "force", the options are first set as they are assumed to be for a raw TCP connection.)
    pub fn check_options(&self, force: bool) {
        if force {
            // Assume this is a raw TCP connection.
            self.assume_options();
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

        // Until the server is to echo input, the client does, wherever the cursor is.  So if something has been typed by now, start on
        // a new line.  (A raw TCP connection has sent a whole line.)
        if !force && self.0.unechoed.load(Ordering::Relaxed) {
            self.output("\n");
        }

        // Announce guest account.
        if self.server().config().enable_guests {
            self.output("A \"guest\" account is available.\n\n");
        }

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
        // (The connection has held its terminal until now; it goes to the editor with the login prompt, and what was
        // typed before this is then processed.)
        self.flush_input();
        let terminal = self.0.terminal.lock().take();
        if let Some(terminal) = terminal {
            Login::start(self.editor(), terminal);
        }
    }

    // Send IAC WILL ECHO option sequence.
    pub fn will_echo(&self) {
        self.negotiate(TelnetCommand::Will, TelnetOption::Echo);
        self.0.echo.store(self.echo_option() | TELNET_WILL_WONT, Ordering::Relaxed);
        self.echo_changed();
    }

    // Send IAC WONT ECHO option sequence.
    pub fn wont_echo(&self) {
        self.negotiate(TelnetCommand::Wont, TelnetOption::Echo);
        self.0.echo.store(self.echo_option() & !TELNET_WILL_WONT, Ordering::Relaxed);
        self.echo_changed();
    }

    // Send IAC WILL SUPPRESS-GO-AHEAD option sequence. (local)
    pub fn will_lsga(&self) {
        self.negotiate(TelnetCommand::Will, TelnetOption::SuppressGoAhead);
        self.0.lsga.store(self.lsga() | TELNET_WILL_WONT, Ordering::Relaxed);
    }

    // Send IAC WONT SUPPRESS-GO-AHEAD option sequence. (local)
    pub fn wont_lsga(&self) {
        self.negotiate(TelnetCommand::Wont, TelnetOption::SuppressGoAhead);
        self.0.lsga.store(self.lsga() & !TELNET_WILL_WONT, Ordering::Relaxed);
    }

    // Send IAC DO SUPPRESS-GO-AHEAD option sequence. (remote)
    pub fn do_rsga(&self) {
        self.negotiate(TelnetCommand::Do, TelnetOption::SuppressGoAhead);
        self.0.rsga.store(self.rsga() | TELNET_DO_DONT, Ordering::Relaxed);
    }

    // Send IAC DONT SUPPRESS-GO-AHEAD option sequence. (remote)
    pub fn dont_rsga(&self) {
        self.negotiate(TelnetCommand::Dont, TelnetOption::SuppressGoAhead);
        self.0.rsga.store(self.rsga() & !TELNET_DO_DONT, Ordering::Relaxed);
    }

    // Send IAC WILL TRANSMIT-BINARY option sequence. (local)
    pub fn will_lbin(&self) {
        self.negotiate(TelnetCommand::Will, TelnetOption::TransmitBinary);
        self.0.lbin.store(self.lbin() | TELNET_WILL_WONT, Ordering::Relaxed);
    }

    // Send IAC WONT TRANSMIT-BINARY option sequence. (local)
    pub fn wont_lbin(&self) {
        self.negotiate(TelnetCommand::Wont, TelnetOption::TransmitBinary);
        self.0.lbin.store(self.lbin() & !TELNET_WILL_WONT, Ordering::Relaxed);
    }

    // Send IAC DO TRANSMIT-BINARY option sequence. (remote)
    pub fn do_rbin(&self) {
        self.negotiate(TelnetCommand::Do, TelnetOption::TransmitBinary);
        self.0.rbin.store(self.rbin() | TELNET_DO_DONT, Ordering::Relaxed);
    }

    // Send IAC DONT TRANSMIT-BINARY option sequence. (remote)
    pub fn dont_rbin(&self) {
        self.negotiate(TelnetCommand::Dont, TelnetOption::TransmitBinary);
        self.0.rbin.store(self.rbin() & !TELNET_DO_DONT, Ordering::Relaxed);
    }

    // Send IAC DO NAWS option sequence.
    pub fn do_naws(&self) {
        self.negotiate(TelnetCommand::Do, TelnetOption::NAWS);
        self.0.naws.store(self.naws() | TELNET_DO_DONT, Ordering::Relaxed);
    }

    // Send IAC DONT NAWS option sequence.
    pub fn dont_naws(&self) {
        self.negotiate(TelnetCommand::Dont, TelnetOption::NAWS);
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
    pub fn line_entered(&self) -> bool {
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
            true
        } else {
            false
        }
    }

    // file descriptor
    pub fn fd(&self) -> RawFd {
        self.0.fd.load(Ordering::Relaxed)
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

    // Get the output which hasn't been written yet.
    pub fn pending(&self) -> MutexGuard<'_, TelnetOutput> {
        self.0.output.lock()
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
    pub fn new(server: &Server, editor: &Editor, tx: mpsc::UnboundedSender<ConnectionMsg>, stream: TcpStream) -> Self {
        Telnet(Arc::new(TelnetInner {
            server: server.clone(),
            editor: editor.clone(),
            tx,
            input: Mutex::new(Vec::new()),
            any_input: AtomicBool::new(false),
            unechoed: AtomicBool::new(false),
            skip_newline: AtomicBool::new(false),
            // Assume an ANSI terminal of the configured size.
            terminal: Mutex::new(Some(Terminal::new(Some(TerminalType::Ansi), server.config().terminal))),
            fd: AtomicI32::new(stream.as_raw_fd()), // Accepted TCP connection.
            select: Select::new(),
            stream: Mutex::new(Some(Arc::new(stream))),
            naws_width: AtomicI32::new(0),  // No NAWS subnegotiation yet.
            naws_height: AtomicI32::new(0), // No NAWS subnegotiation yet.
            output: Mutex::new(TelnetOutput::default()),
            aborting: AtomicUsize::new(0),
            outstanding: AtomicI32::new(0),
            state: AtomicU8::new(TelnetState::Data as u8), // telnet input state = 0 (data)
            unwritten: AtomicUsize::new(0),
            input_ended: AtomicBool::new(false),
            broken: AtomicBool::new(false),
            closing: AtomicBool::new(false), // connection not closing
            intentional: AtomicBool::new(false),
            detaching: AtomicBool::new(false),
            finished: AtomicBool::new(false),
            close_timeout: AtomicAbortHandleOption::new(None),              // no close timeout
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
        }))
    }

    // Initiate TELNET protocol option negotiations.
    pub fn init_telnet_options(&self) {
        // Test TIMING-MARK option before sending initial option negotions.
        self.negotiate(TelnetCommand::Do, TelnetOption::TimingMark);
        self.negotiate(TelnetCommand::Do, TelnetOption::TimingMark);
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

    // How far does the server control echoing of the user's input?
    pub fn echo_control(&self) -> EchoControl {
        match self.echo_option() {
            TELNET_ENABLED => EchoControl::Full,
            0 => EchoControl::None,
            _ => EchoControl::Partial,
        }
    }

    // The state of the ECHO option has changed: tell the editor, after the input which came before that.
    fn echo_changed(&self) {
        self.flush_input();
        self.editor().send(EditorMsg::Echo(self.echo_control()));
    }

    // Send a message to this connection.  (If the connection has gone, the message means nothing.)
    pub fn send(&self, msg: ConnectionMsg) {
        let _ = self.0.tx.send(msg);
    }

    // Act on a message.
    pub fn handle(&self, msg: ConnectionMsg) {
        match msg {
            ConnectionMsg::Output { .. } if self.0.broken.load(Ordering::Relaxed) => {} // (It isn't acknowledged.)
            ConnectionMsg::Output { acknowledge, .. } if self.0.aborting.load(Ordering::Relaxed) > 0 => {
                // (There is nothing for the client to acknowledge.)
                if acknowledge {
                    self.editor().send(EditorMsg::Delivered(1));
                }
            }
            ConnectionMsg::OutputAborted => {
                self.0.aborting.fetch_sub(1, Ordering::Relaxed);
            }
            ConnectionMsg::Output { text, acknowledge } => {
                self.output(&text);
                if acknowledge {
                    if self.acknowledge() {
                        self.timing_mark();
                    } else {
                        // (This is acknowledged when it has been written.)
                        self.0.unwritten.fetch_add(1, Ordering::Relaxed);
                        self.write_select();
                    }
                }
            }
            ConnectionMsg::InputDone => self.input_done(),
            ConnectionMsg::Close { drain } => self.start_closing(drain),
            ConnectionMsg::TimedOut => self.finish(),
        }
    }

    // Start closing the connection, after draining the output if there is any to drain.  (No more input is passed on.)
    pub fn start_closing(&self, drain: bool) {
        self.set_closing(true); // Closing intentionally.
        self.0.intentional.store(true, Ordering::Relaxed);

        // A client which has hung up doesn't acknowledge anything.
        let acknowledge = self.acknowledge() && !self.input_ended();

        // A client which acknowledges output is always asked to acknowledge the last of it, even if it has all been
        // written by now, since whether it has is only a matter of timing.
        if drain && (acknowledge || !self.pending().is_empty()) {
            if acknowledge {
                self.timing_mark(); // Send final acknowledgement.
            }
            self.write_select();
            self.0.detaching.store(true, Ordering::Relaxed);
        } else {
            self.finish(); // No output pending (or none wanted), close immediately.
        }
    }

    // Has the client hung up?
    pub fn input_ended(&self) -> bool {
        self.0.input_ended.load(Ordering::Relaxed)
    }

    // The client has hung up.  The connection isn't closed before everything which was typed has been processed, and the output
    // has been sent: the client may only have closed its side, and still be reading.
    fn end_input(&self) {
        self.0.input_ended.store(true, Ordering::Relaxed);
        self.no_read_select();
        self.flush_input();
        if self.closing() {
            if self.pending().is_empty() {
                self.finish(); // (The rest of the acknowledgements won't come.)
            }
        } else {
            // If the client has hung up in the middle of the initial option negotiations, there are no more replies to wait for.
            if self.0.terminal.lock().is_some() && !self.line_entered() {
                self.assume_options();
                self.check_options(false);
            }
            self.editor().send(EditorMsg::EndOfInput);
        }
    }

    // The client has hung up, and everything which was typed has been processed.
    fn input_done(&self) {
        self.set_closing(true); // (But not intentionally.)
        if self.pending().is_empty() {
            self.finish();
        } else {
            self.write_select();
            self.0.detaching.store(true, Ordering::Relaxed);
        }
    }

    // Nothing more can be written.  Drop the output, but process what the client has sent before that.
    fn write_failed(&self, stream: &TcpStream) {
        self.0.broken.store(true, Ordering::Relaxed);
        self.pending().clear();
        self.no_write_select();
        if self.closing() {
            self.finish();
        } else if !self.input_ended() {
            let _ = SockRef::from(stream).shutdown(Shutdown::Both); // (The input ends after what has arrived already.)
        }
    }

    // The connection is finished with.  (Its task closes it as soon as it gets to it.)
    pub fn finish(&self) {
        self.0.finished.store(true, Ordering::Relaxed);
    }

    // Connection is closed.
    pub fn closed(&self) {
        // Cancel close timeout, if any.  (The login timeout is cancelled when the login is closed.)
        if let Some(handle) = self.0.close_timeout.swap(None) {
            handle.abort();
        }

        self.editor().detach(self.0.intentional.load(Ordering::Relaxed)); // Detach associated login or session.

        if self.fd() == -1 {
            return; // Skip the rest if there's no connection.
        }

        self.editor().closed(); // The editor has nothing more to do.

        let stream = self.0.stream.lock().take(); // Close connection.
        drop(stream);
        self.no_read_select(); // Don't select closed connections!
        self.no_write_select();
        self.pending().clear(); // Destroy pending output.
        self.0.fd.store(-1, Ordering::Relaxed); // Connection is closed.
        self.server().closed(self.editor().conn()); // Remove from the server's connections.
    }

    // Telnet stream can input data.
    pub fn input_ready(&self) {
        let mut buf = [0u8; Self::BUF_SIZE];

        let Some(stream) = self.0.stream.lock().clone() else { return };
        let from_end = match stream.try_read(&mut buf) {
            Err(e) => {
                match e.kind() {
                    ErrorKind::WouldBlock | ErrorKind::Interrupted => {}
                    ErrorKind::ConnectionReset | ErrorKind::TimedOut => {
                        self.write_failed(&stream);
                        self.end_input();
                    }
                    _ => {
                        warn!("Can't read from the connection: {e}");
                        self.write_failed(&stream);
                        self.end_input();
                    }
                }
                return;
            }
            Ok(0) => {
                self.end_input();
                return;
            }
            Ok(n) => {
                Self::quick_ack(&stream); // Acknowledge this input at once.
                n
            }
        };

        let mut from = 0;
        while from < from_end {
            // Stop if the connection was finished with while processing the input.
            if self.0.finished.load(Ordering::Relaxed) {
                return;
            }

            let byte = buf[from];
            let n = char::from(byte);
            from += 1;
            let state = self.state();

            match state {
                TelnetState::IAC => match TelnetCommand::try_from(byte) {
                    Ok(TelnetCommand::AbortOutput) => {
                        self.abort_output();
                        self.set_state(TelnetState::Data);
                    }
                    Ok(TelnetCommand::AreYouThere) => {
                        // Are we here?  Yes!  Queue confirmation to command queue, to be output as soon as possible.
                        self.command_str("\r\n[Yes]\r\n");
                        self.set_state(TelnetState::Data);
                    }
                    Ok(TelnetCommand::EraseCharacter) => {
                        // Erase last input character.  (This takes its place in the input.)
                        self.flush_input();
                        self.editor().send(EditorMsg::EraseChar);
                        self.set_state(TelnetState::Data);
                    }
                    Ok(TelnetCommand::EraseLine) => {
                        // Erase current input line.  (This takes its place in the input.)
                        self.flush_input();
                        self.editor().send(EditorMsg::EraseLine);
                        self.set_state(TelnetState::Data);
                    }
                    Ok(TelnetCommand::InterruptProcess) => {
                        // Interrupt what is being done.  (This takes its place in the input.)
                        self.flush_input();
                        self.editor().send(EditorMsg::Interrupt);
                        self.set_state(TelnetState::Data);
                    }
                    // Option negotiation/subnegotiation.  Remember which type.
                    Ok(TelnetCommand::Will) => self.set_state(TelnetState::Will),
                    Ok(TelnetCommand::Wont) => self.set_state(TelnetState::Wont),
                    Ok(TelnetCommand::Do) => self.set_state(TelnetState::Do),
                    Ok(TelnetCommand::Dont) => self.set_state(TelnetState::Dont),
                    Ok(TelnetCommand::SubnegotiationBegin) => self.set_state(TelnetState::SubnegotiationBegin),
                    Ok(TelnetCommand::IAC) => {
                        // Escaped (doubled) TelnetIAC is data.
                        self.0.input.lock().push(TelnetCommand::IAC as u8);
                        self.set_state(TelnetState::Data);
                    }
                    _ => {
                        // Ignore any other telnet command.
                        self.set_state(TelnetState::Data);
                    }
                },
                TelnetState::Will | TelnetState::Wont => {
                    // Negotiate remote option.
                    match TelnetOption::try_from(byte) {
                        Ok(TelnetOption::TransmitBinary) => {
                            if state == TelnetState::Will {
                                self.0.rbin.store(self.rbin() | TELNET_WILL_WONT, Ordering::Relaxed);
                                if self.rbin() & TELNET_DO_DONT == 0 {
                                    // Turn on TRANSMIT-BINARY option.
                                    self.0.rbin.store(self.rbin() | TELNET_DO_DONT, Ordering::Relaxed);
                                    self.negotiate(TelnetCommand::Do, TelnetOption::TransmitBinary);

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
                                    self.negotiate(TelnetCommand::Dont, TelnetOption::TransmitBinary);
                                }
                            }
                            // Invoke this option's one-shot callback, if still armed.
                            if self.0.rbin_callback.swap(false, Ordering::Relaxed) {
                                self.check_options(false);
                            }
                        }
                        Ok(TelnetOption::SuppressGoAhead) => {
                            if state == TelnetState::Will {
                                self.0.rsga.store(self.rsga() | TELNET_WILL_WONT, Ordering::Relaxed);
                                if self.rsga() & TELNET_DO_DONT == 0 {
                                    // Turn on SUPPRESS-GO-AHEAD option.
                                    self.0.rsga.store(self.rsga() | TELNET_DO_DONT, Ordering::Relaxed);
                                    self.negotiate(TelnetCommand::Do, TelnetOption::SuppressGoAhead);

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
                                    self.negotiate(TelnetCommand::Dont, TelnetOption::SuppressGoAhead);
                                }
                            }
                            // Invoke this option's one-shot callback, if still armed.
                            if self.0.rsga_callback.swap(false, Ordering::Relaxed) {
                                self.check_options(false);
                            }
                        }
                        Ok(TelnetOption::NAWS) => {
                            if state == TelnetState::Will {
                                self.0.naws.store(self.naws() | TELNET_WILL_WONT, Ordering::Relaxed);
                                if self.naws() & TELNET_DO_DONT == 0 {
                                    // Turn on NAWS option.
                                    self.0.naws.store(self.naws() | TELNET_DO_DONT, Ordering::Relaxed);
                                    self.negotiate(TelnetCommand::Do, TelnetOption::NAWS);
                                }
                            } else {
                                self.0.naws.store(self.naws() & !TELNET_WILL_WONT, Ordering::Relaxed);
                                if self.naws() & TELNET_DO_DONT != 0 {
                                    // Turn off NAWS option.
                                    self.0.naws.store(self.naws() & !TELNET_DO_DONT, Ordering::Relaxed);
                                    self.negotiate(TelnetCommand::Dont, TelnetOption::NAWS);
                                }
                            }
                            // Invoke this option's one-shot callback, if still armed.
                            if self.0.naws_callback.swap(false, Ordering::Relaxed) {
                                self.check_options(false);
                            }
                        }
                        Ok(TelnetOption::TimingMark) => {
                            self.decrement_outstanding();
                            if self.acknowledge() {
                                self.editor().send(EditorMsg::Delivered(1));
                            }
                            if self.outstanding() == 0 {
                                self.set_acknowledge(true);
                            }
                        }
                        _ => {
                            // Don't know this option, refuse it.
                            if state == TelnetState::Will {
                                self.negotiate(TelnetCommand::Dont, byte);
                            }
                        }
                    }
                    self.set_state(TelnetState::Data);
                }
                TelnetState::Do | TelnetState::Dont => {
                    // Negotiate local option.
                    match TelnetOption::try_from(byte) {
                        Ok(TelnetOption::TransmitBinary) => {
                            if state == TelnetState::Do {
                                self.0.lbin.store(self.lbin() | TELNET_DO_DONT, Ordering::Relaxed);
                                if self.lbin() & TELNET_WILL_WONT == 0 {
                                    // Turn on TRANSMIT-BINARY option.
                                    self.0.lbin.store(self.lbin() | TELNET_WILL_WONT, Ordering::Relaxed);
                                    self.negotiate(TelnetCommand::Will, TelnetOption::TransmitBinary);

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
                                    self.negotiate(TelnetCommand::Wont, TelnetOption::TransmitBinary);
                                }
                            }
                            // Invoke this option's one-shot callback, if still armed.
                            if self.0.lbin_callback.swap(false, Ordering::Relaxed) {
                                self.check_options(false);
                            }
                        }
                        Ok(TelnetOption::Echo) => {
                            if state == TelnetState::Do {
                                self.0.echo.store(self.echo_option() | TELNET_DO_DONT, Ordering::Relaxed);
                                if self.echo_option() & TELNET_WILL_WONT == 0 {
                                    // Turn on ECHO option.
                                    self.0.echo.store(self.echo_option() | TELNET_WILL_WONT, Ordering::Relaxed);
                                    self.negotiate(TelnetCommand::Will, TelnetOption::Echo);
                                }
                            } else {
                                self.0.echo.store(self.echo_option() & !TELNET_DO_DONT, Ordering::Relaxed);
                                if self.echo_option() & TELNET_WILL_WONT != 0 {
                                    // Turn off ECHO option.
                                    self.0.echo.store(self.echo_option() & !TELNET_WILL_WONT, Ordering::Relaxed);
                                    self.negotiate(TelnetCommand::Wont, TelnetOption::Echo);
                                }
                            }
                            self.echo_changed();
                            // Invoke this option's one-shot callback, if still armed.
                            if self.0.echo_callback.swap(false, Ordering::Relaxed) {
                                self.check_options(false);
                            }
                        }
                        Ok(TelnetOption::SuppressGoAhead) => {
                            if state == TelnetState::Do {
                                self.0.lsga.store(self.lsga() | TELNET_DO_DONT, Ordering::Relaxed);
                                if self.lsga() & TELNET_WILL_WONT == 0 {
                                    // Turn on SUPPRESS-GO-AHEAD option.
                                    self.0.lsga.store(self.lsga() | TELNET_WILL_WONT, Ordering::Relaxed);
                                    self.negotiate(TelnetCommand::Will, TelnetOption::SuppressGoAhead);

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
                                    self.negotiate(TelnetCommand::Wont, TelnetOption::SuppressGoAhead);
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
                                self.negotiate(TelnetCommand::Wont, byte);
                            }
                        }
                    }
                    self.set_state(TelnetState::Data);
                }
                TelnetState::SubnegotiationBegin | TelnetState::SubnegotiationEnd => {
                    // Process option subnegotiation sequence.
                    if state == TelnetState::SubnegotiationBegin && byte == TelnetCommand::IAC as u8 {
                        // Watch for IAC in subnegotiation sequence.
                        self.set_state(TelnetState::SubnegotiationEnd);
                        continue;
                    } else if state == TelnetState::SubnegotiationEnd {
                        // Received IAC during subnegotiation sequence, check for SE.
                        if byte == TelnetCommand::SubnegotiationEnd as u8 {
                            // Subnegotiation sequence is complete.
                            match self.sb_state() {
                                TelnetSubnegotiationState::NawsDone => {
                                    // NAWS subnegotiation was successful; set the new size.
                                    // (The connection still holds the terminal before the login prompt.)
                                    let mut terminal = self.0.terminal.lock();
                                    if let Some(terminal) = terminal.as_mut() {
                                        terminal.set_new_width(self.naws_width());
                                        terminal.set_new_height(self.naws_height());
                                    } else {
                                        drop(terminal);
                                        self.flush_input();
                                        self.editor().resize(self.naws_width(), self.naws_height());
                                    }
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
                        if byte != TelnetCommand::IAC as u8 {
                            continue;
                        }
                    }

                    // Process subnegotiation data.
                    match self.sb_state() {
                        TelnetSubnegotiationState::Idle => {
                            // Get subnegotiation option.
                            match TelnetOption::try_from(byte) {
                                Ok(TelnetOption::NAWS) => {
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
                    if byte == TelnetCommand::IAC as u8 {
                        // Telnet commands can appear anywhere in the input, even in the middle of an editing sequence
                        // (such as an escape sequence or a compose sequence).  The editor keeps its own state, so the
                        // sequence resumes after the command.
                        self.set_state(TelnetState::IAC);
                    } else if self.0.skip_newline.swap(false, Ordering::Relaxed) && (n == NEWLINE || n == NULL) {
                        // (This is the character after a carriage return which wasn't passed on, so it isn't either.)
                    } else if (n == RETURN || n == NEWLINE) && self.line_entered() && !self.0.any_input.load(Ordering::Relaxed) {
                        // Don't pass on a blank line which showed that this is a raw TCP connection.
                        if n == RETURN {
                            self.0.skip_newline.store(true, Ordering::Relaxed);
                        }
                    } else if !self.closing() {
                        // Anything else is input for the editor, which gets the whole of it in one piece.
                        self.0.any_input.store(true, Ordering::Relaxed);
                        if self.echo_option() != TELNET_ENABLED {
                            self.0.unechoed.store(n != RETURN && n != NEWLINE && n != NULL, Ordering::Relaxed);
                        }
                        self.0.input.lock().push(n as u8);
                    }
                }
            }
        }
        self.flush_input();
        if self.closing() && self.outstanding() == 0 && self.pending().is_empty() {
            self.finish();
        }
    }

    // Pass the input collected so far on to the editor.  (This is done before anything else is sent to the editor, so
    // that the editor gets everything in the order it happened.)
    pub fn flush_input(&self) {
        let input = std::mem::take(&mut *self.0.input.lock());
        self.editor().input(input);
    }

    // Abort all output up to now, as far as it hasn't been displayed.  What the editor has sent already is dropped as well, until it
    // says that there is no more of it.  It then displays the input line again.
    fn abort_output(&self) {
        let timing_marks = self.pending().abort();
        for _ in 0..timing_marks {
            self.decrement_outstanding(); // (The client won't see it, so it won't answer.)
        }
        if self.acknowledge() && timing_marks > 0 {
            self.editor().send(EditorMsg::Delivered(timing_marks));
        }
        self.0.aborting.fetch_add(1, Ordering::Relaxed);
        self.flush_input();
        self.editor().send(EditorMsg::AbortOutput);
        self.write_select();
    }

    // Write some of the output to the connection, if there is any.
    fn write_pending(&self, stream: &TcpStream) -> Option<io::Result<usize>> {
        self.pending().write(|output, urgent| {
            if urgent { stream.try_io(Interest::WRITABLE, || SockRef::from(stream).send_out_of_band(&output[0])) } else { stream.try_write_vectored(output) }
        })
    }

    // Telnet stream can output data.
    pub fn output_ready(&self) {
        let Some(stream) = self.0.stream.lock().clone() else { return };

        // Send command data and user data, if any.
        while let Some(result) = self.write_pending(&stream) {
            if let Err(e) = result {
                match e.kind() {
                    ErrorKind::WouldBlock | ErrorKind::Interrupted => {}
                    ErrorKind::ConnectionReset | ErrorKind::BrokenPipe | ErrorKind::TimedOut => self.write_failed(&stream),
                    _ => {
                        warn!("Can't write to the connection: {e}");
                        self.write_failed(&stream);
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
        // telnet implementation.  All output is dumped to the Telnet buffers as it is queued, so everything which
        // was waiting for this is acknowledged at once.
        let written = self.0.unwritten.swap(0, Ordering::Relaxed);
        if written != 0 {
            self.editor().send(EditorMsg::Delivered(written));
        }

        // Done sending all queued output.
        self.no_write_select();

        // Close connection if ready to.
        if self.closing() && (self.outstanding() == 0 || self.input_ended()) {
            self.finish();
            return;
        }

        // If closing, only TIMING-MARK replies are still awaited.  Don't wait for them forever, since raw TCP clients
        // never reply.
        if self.closing() && self.0.close_timeout.snapshot().is_none() {
            // The connection reference is weak, since the connection refers to its close timeout task.
            let telnet = Arc::downgrade(&self.0);
            let handle = tokio::spawn(
                frame!(async move {
                    sleep(Self::CLOSE_TIMEOUT_TIME).await;

                    if let Some(telnet) = telnet.upgrade().map(Telnet) {
                        telnet.send(ConnectionMsg::TimedOut);
                    }
                })
                .instrument(self.editor().span()),
            );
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
    //
    // (The task keeps the connection, which nothing else may refer to, for as long as it lasts.)
    pub fn spawn(&self, connection: Connection, mut rx: mpsc::UnboundedReceiver<ConnectionMsg>) {
        let Some(stream) = self.0.stream.lock().clone() else { return };
        self.read_select(); // Select new connection for reading.
        self.init_telnet_options(); // Initiate TELNET protocol option negotiations.
        let telnet = self.clone();
        tokio::spawn(
            frame!(async move {
                let _connection = connection;
                let mut msgs = Vec::new();

                // Handle messages and I/O until the connection is closed.
                while telnet.fd() != -1 {
                    let interest = telnet.0.select.interest(); // (None while only waiting for the last input to be processed.)
                    tokio::select! {
                        ready = stream.ready(interest.unwrap_or(Interest::READABLE)), if interest.is_some() => match ready {
                            Ok(ready) => {
                                if ready.is_readable() && telnet.0.select.reading() {
                                    telnet.input_ready();
                                }
                                if ready.is_writable() && telnet.0.select.writing() {
                                    telnet.output_ready();
                                }
                            }
                            Err(_) => telnet.finish(),
                        },
                        _ = rx.recv_many(&mut msgs, usize::MAX) => {
                            for msg in msgs.drain(..) {
                                telnet.handle(msg);
                            }
                        }
                    }

                    // Detaching the login or session, and closing the connection, are events of their own.
                    let detaching = telnet.0.detaching.swap(false, Ordering::Relaxed);
                    let finished = telnet.0.finished.load(Ordering::Relaxed);
                    if detaching || finished {
                        if finished {
                            telnet.closed();
                        } else {
                            telnet.editor().detach(telnet.0.intentional.load(Ordering::Relaxed));
                        }
                        telnet.server().notify();
                    }
                }
            })
            .instrument(self.editor().span()),
        );
    }
}

const fn assert_send_sync_static<T: Send + Sync + 'static>() {}
const _: () = {
    assert_send_sync_static::<TelnetCommand>();
    assert_send_sync_static::<TelnetOption>();
    assert_send_sync_static::<TelnetState>();
    assert_send_sync_static::<TelnetSubnegotiationState>();
    assert_send_sync_static::<Select>();
    assert_send_sync_static::<Telnet>();
    assert_send_sync_static::<TelnetOutput>();
    assert_send_sync_static::<TelnetInner>();
};

#[cfg(test)]
mod tests {
    use super::*;

    // Write output in pieces of these sizes.  Returns what was written.
    fn write_pieces(output: &mut TelnetOutput, sizes: impl IntoIterator<Item = usize>) -> Vec<u8> {
        let mut written = Vec::new();
        for size in sizes {
            let result = output.write(|slices, _urgent| {
                let bytes: Vec<u8> = slices.iter().flat_map(|slice| slice.iter().copied()).take(size).collect();
                written.extend(&bytes);
                Ok(bytes.len())
            });
            if result.is_none() {
                break;
            }
        }
        written
    }

    // Commands are written as soon as possible, but never in the middle of a sequence of the data, wherever it was cut.
    #[test]
    fn test_commands_among_data() {
        const COMMAND: &[u8] = &[255, 251, 1];
        let fill = |output: &mut TelnetOutput| {
            "a\u{ff}b\nc\rd".chars().for_each(|c| output.push(c));
            output.timing_mark();
            output.push('e');
        };
        let sequences: [&[u8]; 9] = [b"a", &[255, 255], b"b", b"\r\n", b"c", b"\r\0", b"d", &[255, 253, 6], b"e"];
        let data = sequences.concat();

        for start in 0..8 {
            for cut in 1..=data.len() {
                for size in 1..4 {
                    // (The start of the buffer is moved, so that its contents wrap around at different places.)
                    let mut output = TelnetOutput { data: VecDeque::with_capacity(16), ..TelnetOutput::default() };
                    output.data.extend(vec![b'x'; start]);
                    write_pieces(&mut output, [start]);

                    fill(&mut output);
                    let mut written = write_pieces(&mut output, [cut]);
                    output.commands.extend(COMMAND);
                    written.extend(write_pieces(&mut output, std::iter::repeat_n(size, 100)));
                    assert!(output.is_empty());

                    // The command comes after the sequence which was cut.
                    let mut expected = Vec::new();
                    let mut pos = 0;
                    for sequence in sequences {
                        if pos < cut && pos + sequence.len() >= cut {
                            expected.extend(sequence);
                            expected.extend(COMMAND);
                        } else {
                            expected.extend(sequence);
                        }
                        pos += sequence.len();
                    }
                    assert_eq!(written, expected, "start {start}, cut {cut}, size {size}");
                }
            }
        }
    }

    // When the data is aborted, the rest of a sequence which was cut is still written, followed by a Synch, which is urgent.
    #[test]
    fn test_abort() {
        for (cut, expected) in [(0, &b""[..]), (1, b"a"), (2, b"a\r\n"), (3, b"a\r\n"), (5, b"a\r\n\xff\xfd\x06"), (8, b"a\r\n\xff\xfd\x06\xff\xff")] {
            for size in 1..4 {
                let mut output = TelnetOutput::default();
                "a\n".chars().for_each(|c| output.push(c));
                output.timing_mark();
                "\u{ff}b".chars().for_each(|c| output.push(c));
                output.timing_mark();

                let mut written = if cut > 0 { write_pieces(&mut output, [cut]) } else { Vec::new() };
                assert_eq!(output.abort(), if cut < 4 { 2 } else { 1 });
                output.commands.push_back(b'!');
                output.push('c');
                written.extend(write_pieces(&mut output, std::iter::repeat_n(size, 100)));
                assert_eq!(written, [expected, b"\xff\xf2!c"].concat(), "cut {cut}, size {size}");
                assert!(output.is_empty());
            }
        }

        // Only the Synch is urgent.
        let mut output = TelnetOutput::default();
        output.abort();
        output.push('a');
        let mut urgent = Vec::new();
        while let Some(Ok(_)) = output.write(|slices, synch| {
            urgent.push(synch);
            Ok(slices.iter().map(|slice| slice.len()).sum())
        }) {}
        assert_eq!(urgent, [true, false]);
    }

    // The codes are those of the protocol (RFC 854, 856, 857, 858, 860 and 1073).  All others are left as bytes.
    #[test]
    fn test_telnet_codes() {
        let commands: Vec<u8> = (0..=255).filter(|&byte| TelnetCommand::try_from(byte).is_ok()).collect();
        assert_eq!(commands, (240..=255).collect::<Vec<u8>>());
        let options: Vec<u8> = (0..=255).filter(|&byte| TelnetOption::try_from(byte).is_ok()).collect();
        assert_eq!(options, [0, 1, 3, 6, 31]);

        assert_eq!(TelnetCommand::try_from(251), Ok(TelnetCommand::Will));
        assert_eq!(TelnetCommand::try_from(252), Ok(TelnetCommand::Wont));
        assert_eq!(TelnetCommand::try_from(253), Ok(TelnetCommand::Do));
        assert_eq!(TelnetCommand::try_from(254), Ok(TelnetCommand::Dont));
        assert_eq!(TelnetOption::try_from(24), Err(24));
        for byte in commands {
            assert_eq!(TelnetCommand::try_from(byte).map(u8::from), Ok(byte));
        }
        for byte in options {
            assert_eq!(TelnetOption::try_from(byte).map(u8::from), Ok(byte));
        }
    }
}
