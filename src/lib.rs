// -*- Rust -*-
//
// Phoenix CMC library.
//
// Copyright 1992-2026 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

//! Phoenix CMC - Conferencing system server
//!
//! This is a port of the original C++ implementation of the Phoenix server.  The modules correspond to the original
//! source files, except that the C++ utility classes (String, Pointer, List, Set, Hash) are replaced by types from the
//! standard library, and the select()-based event loop is replaced by Tokio tasks.  That includes the queue of timed
//! events (Event and EventQueue): a timed event is a task which sleeps until it is due.
//!
//! The server is configured with options on the command line, environment variables, and a file, `config.toml` in the
//! library directory (see `config.example.toml`).  `phoenixd --help` lists them.  Some defaults can be set when it is built,
//! like those of the C++ server:
//!
//! * `PHOENIX_PORT` - default TCP port to listen on (default 9999)
//! * `PHOENIX_LIBDIR` - default library directory, which the server runs in, and which contains the "passwd" file and the
//!   logs (default "/usr/local/lib/phoenix")
//! * `PHOENIX_SERVER_PATH` - path of the installed server executable, used to restart the server (default
//!   "/usr/local/sbin/phoenixd")
//! * the "guest-access" feature enables the guest account (on by default)

#![deny(rust_2018_idioms, nonstandard_style, unused_must_use, clippy::all)]
// The handle types refer to each other (a connection to its editor and its session, a session to its user and its
// discussions, and so on), so proving that they are all Send + Sync takes the compiler deeper than its default limit.
// (This only affects compilation.)
#![recursion_limit = "256"]

#[macro_use]
pub mod atomic;
pub mod block;
pub mod config;
pub mod connection;
pub mod constants;
pub mod discussion;
pub mod editor;
pub mod error;
pub mod logging;
pub mod login;
pub mod makepw;
pub mod name;
pub mod outbuf;
pub mod output;
pub mod outstr;
pub mod phoenix;
pub mod sendlist;
pub mod server;
pub mod session;
pub mod set;
pub mod string;
pub mod telnet;
pub mod terminal;
pub mod text;
pub mod timestamp;
pub mod user;

pub use config::Config;
pub use error::PhoenixError;
pub use phoenix::{main, run};

/// Phoenix server version.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
