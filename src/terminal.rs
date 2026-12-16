// -*- Rust -*-
//
// Terminal class interface and implementation.
//
// Copyright 1992-2026 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

use std::fmt::Write;
use std::sync::atomic::{AtomicUsize, Ordering};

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

// Terminal of a connection: what type of terminal it is, and the size of its screen.
#[derive(Debug)]
pub struct Terminal {
    id: usize,                  // terminal ID, unique while the server runs
    kind: Option<TerminalType>, // terminal type, or None for a dumb terminal
    width: i32,                 // current screen width
    height: i32,                // current screen height
}

impl Terminal {
    // constructor
    pub fn new(kind: Option<TerminalType>, width: i32, height: i32) -> Self {
        let id = TERMINAL_COUNTER.fetch_add(1, Ordering::Relaxed);
        Terminal { id, kind, width, height }
    }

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
        let mut terminal = Terminal::new(Some(TerminalType::Ansi), 80, 24);
        let other = Terminal::new(None, 80, 24);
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
}
