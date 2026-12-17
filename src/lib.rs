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
//! This began as a port of the C++ implementation of the Phoenix server, and still has most of its names.  But it isn't one
//! loop which handles one event at a time.  Each of these has a task of its own, which acts on the messages it is sent:
//!
//! * the server as a whole ([`server`]), and the user accounts ([`user`])
//! * each connection ([`connection`], with the protocol in [`telnet`]), and its line editor ([`editor`])
//! * each login ([`login`]), until it is handed over to a session
//! * each session ([`session`], with the commands in [`commands`]), as long as the user is signed on
//! * each discussion ([`discussion`])
//!
//! Almost all data is only changed by the task it belongs to.  What others need to know is in shared objects, which they can
//! read at any time.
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

#![deny(rust_2018_idioms, nonstandard_style, unused_must_use, clippy::all)]
// The handle types refer to each other (a connection to its editor and its session, a session to its user and its
// discussions, and so on), so proving that they are all Send + Sync takes the compiler deeper than its default limit.
// (This only affects compilation.)
#![recursion_limit = "256"]

#[macro_use]
pub mod atomic;
pub mod commands;
pub mod config;
pub mod connection;
pub mod constants;
pub mod directory;
pub mod discussion;
pub mod editor;
pub mod error;
pub mod inherit;
pub mod logging;
pub mod login;
pub mod name;
pub mod output;
pub mod phoenix;
pub mod sendlist;
pub mod server;
pub mod session;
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
