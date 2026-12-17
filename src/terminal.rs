// -*- Rust -*-
//
// Terminal of a connection: it carries each input line to be processed, and the response back.
//
// Copyright 1992-2026 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

use crate::config::TerminalConfig;
use crate::editor::EditorMsg;
use crate::output::Output;
use crate::text::Text;
use std::fmt::Write;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::sync::mpsc;

pub static TERMINAL_COUNTER: AtomicUsize = AtomicUsize::new(1); // Next terminal ID.

// Type of a terminal which can edit in place.
//
// Every terminal type is assumed to be able to move the cursor, erase, and insert and delete characters.  A terminal
// which can't do those things has no terminal type: it is a dumb terminal.  The codes for a terminal can therefore only
// be produced with its type in hand.
//
// The codes are appended to a string, so that several of them (and the text around them) can be sent to the connection
// as one piece of output.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TerminalType {
    Ansi,
}

impl TerminalType {
    // Move cursor up.
    pub fn cursor_up(self, lines: i32, out: &mut String) {
        match self {
            TerminalType::Ansi => write!(out, "\x1b[{lines}A").unwrap(),
        }
    }

    // Move cursor down.
    pub fn cursor_down(self, lines: i32, out: &mut String) {
        match self {
            TerminalType::Ansi => write!(out, "\x1b[{lines}B").unwrap(),
        }
    }

    // Move cursor right.
    pub fn cursor_right(self, columns: i32, out: &mut String) {
        match self {
            TerminalType::Ansi => write!(out, "\x1b[{columns}C").unwrap(),
        }
    }

    // Move cursor left.
    pub fn cursor_left(self, columns: i32, out: &mut String) {
        match self {
            TerminalType::Ansi => write!(out, "\x1b[{columns}D").unwrap(),
        }
    }

    // Move cursor up one line.  (This is the short form of the code, which the C++ code used for a single line.)
    pub fn cursor_up_one(self, out: &mut String) {
        match self {
            TerminalType::Ansi => out.push_str("\x1b[A"),
        }
    }

    // Move cursor right one column.  (This is the short form of the code, which the C++ code used for a single column.)
    pub fn cursor_right_one(self, out: &mut String) {
        match self {
            TerminalType::Ansi => out.push_str("\x1b[C"),
        }
    }

    // Erase from the cursor to the end of the screen.
    pub fn erase_to_end(self, out: &mut String) {
        match self {
            TerminalType::Ansi => out.push_str("\x1b[J"),
        }
    }

    // Insert a blank character at the cursor.
    pub fn insert_char(self, out: &mut String) {
        match self {
            TerminalType::Ansi => out.push_str("\x1b[@"),
        }
    }

    // Delete the character at the cursor.
    pub fn delete_char(self, out: &mut String) {
        match self {
            TerminalType::Ansi => out.push_str("\x1b[P"),
        }
    }

    // Clear the screen and move the cursor to the top.
    pub fn clear_screen(self, out: &mut String) {
        match self {
            TerminalType::Ansi => out.push_str("\x1b[H\x1b[J"),
        }
    }
}

// Terminal of a connection: what type of terminal it is, the size of its screen, and the state of the conversation
// which is taking place on it.
//
// There is one Terminal for each connection, and it is never copied.  Whoever holds it has the turn: the editor holds
// it while a line is typed, and sends it (with the line) to the login or session which processes the line.  The
// response to the line is collected in the Terminal, with the prompt for the next line and whether that line is to be
// echoed, and the Terminal then goes home to the editor, which displays the response and starts the next line.
#[derive(Debug)]
pub struct Terminal {
    id: usize,                                      // terminal ID, unique while the server runs
    kind: Option<TerminalType>,                     // terminal type, or None for a dumb terminal
    width: i32,                                     // current screen width
    height: i32,                                    // current screen height
    config: TerminalConfig,                         // sizes configured
    prompt: Text,                                   // prompt for the next input line
    echo: bool,                                     // is the next input line to be echoed?  (not a password)
    line: String,                                   // input line submitted
    line_echoed: bool,                              // was the input line submitted echoed?
    line_aborted: bool,                             // was the input line aborted, so that an empty one was submitted?
    response: String,                               // response to the input line submitted
    entry: Option<Arc<Output>>,                     // response as recorded in the session history, if it was
    recorded: bool,                                 // is the input line and its response to be recorded in the session history?
    close: Option<bool>,                            // close the connection after the response?  (the value is whether to drain it)
    home: Option<mpsc::UnboundedSender<EditorMsg>>, // the way home: the mailbox of the editor
}

// A terminal which is dropped goes home.  Whatever happens to whoever holds it (an early return, a panic, a message
// which is never received), the editor gets its terminal back and carries on.
impl Drop for Terminal {
    fn drop(&mut self) {
        let Some(home) = self.home.take() else { return };

        // This terminal is going away, so send home a new one with everything this one has.
        let terminal = Terminal {
            id: self.id,
            kind: self.kind,
            width: self.width,
            height: self.height,
            config: self.config,
            prompt: std::mem::take(&mut self.prompt),
            echo: self.echo,
            line: std::mem::take(&mut self.line),
            line_echoed: self.line_echoed,
            line_aborted: self.line_aborted,
            response: std::mem::take(&mut self.response),
            entry: self.entry.take(),
            recorded: self.recorded,
            close: self.close.take(),
            home: Some(home.clone()),
        };

        // If the editor has gone, the terminal comes back; clear its way home so that dropping it doesn't try again.
        if let Err(mpsc::error::SendError(EditorMsg::Terminal(mut terminal))) = home.send(EditorMsg::Terminal(terminal)) {
            terminal.home = None;
        }
    }
}

impl Terminal {
    // constructor, for a terminal of the configured size
    pub fn new(kind: Option<TerminalType>, config: TerminalConfig) -> Self {
        let id = TERMINAL_COUNTER.fetch_add(1, Ordering::Relaxed);
        Terminal {
            id,
            kind,
            width: i32::from(config.width),
            height: i32::from(config.height),
            config,
            prompt: Text::default(), // No prompt.
            echo: true,              // Echo input.
            line: String::new(),
            line_echoed: true,
            line_aborted: false,
            response: String::new(),
            entry: None,
            recorded: true,
            close: None,
            home: None, // (The editor sets the way home when it first receives the terminal.)
        }
    }

    // Set the way home: the mailbox of the editor.
    pub fn set_home(&mut self, home: mpsc::UnboundedSender<EditorMsg>) {
        self.home = Some(home);
    }

    // Lend the terminal to another task, which adds its part of the response and gives the terminal back.  What is left
    // here meanwhile is an empty stand-in, with no way home.  (If the terminal is never given back, it goes home from
    // wherever it was dropped.)
    pub fn lend(&mut self) -> Terminal {
        let stand_in = Terminal {
            id: self.id,
            kind: self.kind,
            width: self.width,
            height: self.height,
            config: self.config,
            prompt: Text::default(),
            echo: true,
            line: String::new(),
            line_echoed: true,
            line_aborted: false,
            response: String::new(),
            entry: None,
            recorded: false,
            close: None,
            home: None,
        };
        std::mem::replace(self, stand_in)
    }

    // Send the terminal home.  (Dropping it does this; calling this says so.)
    pub fn release(self) {}

    // Get the terminal ID.
    pub fn id(&self) -> usize {
        self.id
    }

    // Get the terminal type, or None for a dumb terminal.
    pub fn kind(&self) -> Option<TerminalType> {
        self.kind
    }

    pub fn set_kind(&mut self, value: Option<TerminalType>) {
        self.kind = value;
    }

    pub fn width(&self) -> i32 {
        self.width
    }

    pub fn set_width(&mut self, value: i32) {
        self.width = value;
    }

    pub fn height(&self) -> i32 {
        self.height
    }

    pub fn set_height(&mut self, value: i32) {
        self.height = value;
    }

    // Determine a new terminal width: zero is the default, a width which is too small is the minimum, and a negative
    // width is no change.
    pub fn new_width(&self, n: i32) -> i32 {
        match n {
            ..0 => self.width,
            0 => i32::from(self.config.width),
            _ => n.max(i32::from(self.config.min_width)),
        }
    }

    // Set terminal width.
    pub fn set_new_width(&mut self, n: i32) -> i32 {
        self.width = self.new_width(n);

        // Return new terminal width.
        self.width
    }

    // Set terminal height.
    pub fn set_new_height(&mut self, n: i32) -> i32 {
        // XXX Keep this one simple; height isn't currently used.
        if n == 0 {
            self.height = i32::from(self.config.height);
        } else if n > 0 {
            self.height = n;
        }

        // Return new terminal height.
        self.height
    }

    // Get the prompt for the next input line.
    pub fn prompt(&self) -> &Text {
        &self.prompt
    }

    // Set the prompt for the next input line.
    pub fn set_prompt(&mut self, value: impl Into<Text>) {
        self.prompt = value.into();
    }

    // Is the next input line to be echoed?
    pub fn echo(&self) -> bool {
        self.echo
    }

    // Set whether the next input line is to be echoed.  (A password isn't.)
    pub fn set_echo(&mut self, value: bool) {
        self.echo = value;
    }

    // Get the input line submitted.
    pub fn line(&self) -> &str {
        &self.line
    }

    // Was the input line submitted echoed?
    pub fn line_echoed(&self) -> bool {
        self.line_echoed
    }

    // Was the input line aborted?  (It is empty then.)
    pub fn line_aborted(&self) -> bool {
        self.line_aborted
    }

    // Submit an input line.  (This starts a new response.)
    pub fn set_line(&mut self, line: String, echoed: bool, aborted: bool) {
        self.line = line;
        self.line_echoed = echoed;
        self.line_aborted = aborted;
        self.response.clear();
        self.entry = None;
        self.recorded = true;
    }

    // Take the input line submitted, leaving it empty.
    pub fn take_line(&mut self) -> String {
        std::mem::take(&mut self.line)
    }

    // Add a character to the response.
    pub fn output_char(&mut self, byte: char) {
        self.response.push(byte);
    }

    // Add text to the response.
    pub fn output(&mut self, buf: &str) {
        self.response.push_str(buf);
    }

    // Take the response, leaving it empty.
    pub fn take_response(&mut self) -> String {
        std::mem::take(&mut self.response)
    }

    // Take the response as recorded in the session history, if it was recorded.
    pub fn take_entry(&mut self) -> Option<Arc<Output>> {
        self.entry.take()
    }

    // Save the response as recorded in the session history.
    pub fn set_entry(&mut self, entry: Arc<Output>) {
        self.entry = Some(entry);
    }

    // Is the input line and its response to be recorded in the session history?
    pub fn recorded(&self) -> bool {
        self.recorded
    }

    // Don't record the input line and its response in the session history.  (A command about the terminal itself is
    // of no use to another terminal, or to this one later.)
    pub fn skip_history(&mut self) {
        self.recorded = false;
    }

    // Close the connection after the response has been displayed.
    pub fn close(&mut self, drain: bool) {
        self.close = Some(drain);
    }

    // Take the request to close the connection, if any.
    pub fn take_close(&mut self) -> Option<bool> {
        self.close.take()
    }
}

const fn assert_send_sync_static<T: Send + Sync + 'static>() {}
const _: () = {
    assert_send_sync_static::<TerminalType>();
    assert_send_sync_static::<Terminal>();
};

#[cfg(test)]
mod tests {
    use super::*;

    // The codes for an ANSI terminal are the ones the C++ code sent.
    #[test]
    fn test_ansi_codes() {
        let ansi = TerminalType::Ansi;
        let codes = |f: &dyn Fn(&mut String)| {
            let mut out = String::new();
            f(&mut out);
            out
        };
        assert_eq!(codes(&|out| ansi.cursor_up(3, out)), "\x1b[3A");
        assert_eq!(codes(&|out| ansi.cursor_down(2, out)), "\x1b[2B");
        assert_eq!(codes(&|out| ansi.cursor_right(79, out)), "\x1b[79C");
        assert_eq!(codes(&|out| ansi.cursor_left(1, out)), "\x1b[1D");
        assert_eq!(codes(&|out| ansi.cursor_up_one(out)), "\x1b[A");
        assert_eq!(codes(&|out| ansi.cursor_right_one(out)), "\x1b[C");
        assert_eq!(codes(&|out| ansi.erase_to_end(out)), "\x1b[J");
        assert_eq!(codes(&|out| ansi.insert_char(out)), "\x1b[@");
        assert_eq!(codes(&|out| ansi.delete_char(out)), "\x1b[P");
        assert_eq!(codes(&|out| ansi.clear_screen(out)), "\x1b[H\x1b[J");
    }

    // Codes are appended, so that an operation made of several is sent as one piece.
    #[test]
    fn test_codes_append() {
        let ansi = TerminalType::Ansi;
        let mut out = String::from("\r");
        ansi.cursor_up(2, &mut out);
        ansi.erase_to_end(&mut out);
        assert_eq!(out, "\r\x1b[2A\x1b[J");
    }

    #[test]
    fn test_terminal() {
        let mut terminal = Terminal::new(Some(TerminalType::Ansi), TerminalConfig::default());
        let other = Terminal::new(None, TerminalConfig::default());
        assert_ne!(terminal.id(), other.id());
        assert_eq!(terminal.kind(), Some(TerminalType::Ansi));
        assert_eq!(other.kind(), None); // a dumb terminal
        assert_eq!((terminal.width(), terminal.height()), (80, 24));

        terminal.set_width(132);
        terminal.set_height(50);
        terminal.set_kind(None);
        assert_eq!((terminal.width(), terminal.height()), (132, 50));
        assert_eq!(terminal.kind(), None);
    }

    // Zero is the default size, a width which is too small is the minimum, and a negative size changes nothing.
    #[test]
    fn test_new_size() {
        let mut terminal = Terminal::new(Some(TerminalType::Ansi), TerminalConfig { width: 100, height: 40, min_width: 20 });
        assert_eq!(terminal.set_new_width(-1), 100);
        assert_eq!(terminal.set_new_width(3), 20);
        assert_eq!(terminal.set_new_width(132), 132);
        assert_eq!(terminal.set_new_width(0), 100);
        assert_eq!(terminal.set_new_height(-1), 40);
        assert_eq!(terminal.set_new_height(50), 50);
        assert_eq!(terminal.set_new_height(0), 40);
    }

    // The terminal carries an input line to whatever processes it, and the response back.
    #[test]
    fn test_line_and_response() {
        let mut terminal = Terminal::new(Some(TerminalType::Ansi), TerminalConfig::default());
        assert!(terminal.echo());
        assert!(terminal.prompt().is_empty());

        terminal.set_line(String::from("/who"), true, false);
        assert_eq!(terminal.line(), "/who");
        assert!(terminal.line_echoed());
        assert_eq!(terminal.take_line(), "/who");
        assert_eq!(terminal.line(), "");

        terminal.output("Nobody is here");
        terminal.output_char('.');
        terminal.output_char('\n');
        assert_eq!(terminal.take_response(), "Nobody is here.\n");
        assert_eq!(terminal.take_response(), "");

        // The prompt and the echo setting are for the next line, and stay as they are until they are changed.
        terminal.set_prompt("Password: ");
        terminal.set_echo(false);
        terminal.set_line(String::from("secret"), false, false);
        assert!(!terminal.line_echoed());
        assert_eq!(terminal.prompt(), "Password: ");
        assert!(!terminal.echo());
    }

    // A line and its response are recorded in the session history unless the handler says otherwise, and each line
    // starts afresh.
    #[test]
    fn test_skip_history_and_close() {
        let mut terminal = Terminal::new(Some(TerminalType::Ansi), TerminalConfig::default());
        terminal.set_line(String::from("/clear"), true, false);
        assert!(terminal.recorded());
        terminal.skip_history();
        terminal.output("left over");
        assert!(!terminal.recorded());

        terminal.set_line(String::from("hello"), true, false);
        assert!(terminal.recorded());
        assert_eq!(terminal.take_response(), "");
        assert!(terminal.take_entry().is_none());

        // A request to close the connection is taken once.
        assert_eq!(terminal.take_close(), None);
        terminal.close(true);
        assert_eq!(terminal.take_close(), Some(true));
        assert_eq!(terminal.take_close(), None);
    }

    // A terminal which is lent takes everything with it, and brings it back with what was added.
    #[test]
    fn test_lend() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut terminal = Terminal::new(Some(TerminalType::Ansi), TerminalConfig::default());
        terminal.set_home(tx);
        terminal.set_line(String::from("/join den"), true, false);
        terminal.output("one\n");

        let mut lent = terminal.lend();
        assert_eq!(lent.id(), terminal.id());
        lent.output("two\n");
        terminal = lent;
        assert_eq!(terminal.take_response(), "one\ntwo\n");
        assert!(terminal.recorded());
        assert!(rx.try_recv().is_err());

        // If it isn't given back, it goes home by itself, once; the stand-in doesn't.
        drop(terminal.lend());
        let received = rx.try_recv();
        assert!(matches!(received, Ok(EditorMsg::Terminal(_))));
        terminal.release();
        assert!(rx.try_recv().is_err());
    }
}
