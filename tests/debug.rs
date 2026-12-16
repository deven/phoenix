// -*- Rust -*-
//
// Test that the data of a running server can be formatted for debugging.
//
// Copyright 1992-2026 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

// (Proving that the server can be run on another thread takes the compiler deeper than its default limit.)
#![recursion_limit = "256"]

use phoenix_cmc::Config;
use phoenix_cmc::connection::Protocol;
use phoenix_cmc::login::{Login, LoginState};
use phoenix_cmc::server::Server;
use phoenix_cmc::session::Session;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::thread;
use std::time::Duration;

// Sign on as a guest and return the connection.
fn sign_on(port: u16, name: &str) -> TcpStream {
    let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    stream.set_read_timeout(Some(Duration::from_millis(300))).unwrap();
    stream.write_all(format!("guest\n{name}\n\n").as_bytes()).unwrap();
    drain(&mut stream);
    stream
}

// Read whatever the server has sent.
fn drain(stream: &mut TcpStream) {
    let mut buf = [0; 4096];
    while matches!(stream.read(&mut buf), Ok(n) if n > 0) {}
}

// Sessions, connections, users, discussions and queued messages all refer to each other.  Formatting any of them used
// to recurse until the stack overflowed; a session or connection handle is now formatted as a one-line summary.
#[test]
fn debug_formatting_terminates() {
    // Find an unused port and start the server on it.
    let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap().local_addr().unwrap().port();
    let server = Server::new(Config { telnet_port: port, debug: true, ..Config::default() }).unwrap();
    {
        let server = server.clone();
        thread::spawn(move || phoenix_cmc::run(&server));
    }

    // Two users who have sent each other messages, one of them detached from nothing but still holding output.
    let mut alice = sign_on(port, "Alice");
    let mut bob = sign_on(port, "Bob");
    alice.write_all(b"bob: hello\n/create Den lair\nden: anyone?\n").unwrap();
    bob.write_all(b"alice: hi\n/join den\nden,alice: both\n").unwrap();
    drain(&mut alice);
    drain(&mut bob);

    // Someone who has connected and entered a login, but hasn't signed on yet.
    let mut carol = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    carol.set_read_timeout(Some(Duration::from_millis(300))).unwrap();
    carol.write_all(b"guest\n").unwrap();
    drain(&mut carol);

    // A connection has a login until it signs on, and a session after that.
    let logins = Login::logins();
    assert_eq!(logins.len(), 1);
    for login in logins.iter() {
        assert_eq!(login.login_state(), LoginState::AwaitingName);
        let editor = login.editor().unwrap();
        assert!(editor.login().is_some_and(|l| l == *login));
        assert!(editor.session().is_none());

        let summary = format!("{login:?}");
        assert!(summary.starts_with("Login(AwaitingName, fd "), "{summary}");

        // The data of the login refers to the editor of its connection, which refers back to it.
        let data = format!("{:?}", login.0);
        assert!(data.contains("Editor(fd "), "{data}");
        let data = format!("{:?}", editor.0);
        assert!(data.contains("Login(AwaitingName, fd "), "{data}");

        // The editor belongs to a connection, which refers to it.
        let connection = editor.connection().unwrap();
        let Protocol::Telnet(telnet) = &connection.0.protocol;
        assert_eq!(format!("{editor:?}"), format!("Editor(fd {})", telnet.fd()));
        assert!(*telnet.editor() == editor);
        let data = format!("{:?}", telnet.0);
        assert!(data.contains("Editor(fd "), "{data}");
    }

    let sessions = Session::sessions();
    assert_eq!(sessions.len(), 2);
    for session in sessions.iter() {
        let id = session.id();
        assert_eq!(format!("{session:?}"), format!("Session(#{id})"));

        // The data of the session refers to the editor of its connection, its user, its sendlists and its last message.
        let data = format!("{:?}", session.0);
        assert!(data.contains("Editor(fd "), "{data}");
        assert!(data.contains("Session(#"), "{data}");

        let editor = session.editor().unwrap();
        assert!(editor.login().is_none());
        let data = format!("{:?}", editor.0);
        assert!(data.contains(&format!("Session(#{id})")), "{data}");

        let user = session.user().unwrap();
        let data = format!("{user:?}");
        assert!(data.contains("Session(#"), "{data}");
    }
    for discussion in Session::discussions().iter() {
        let data = format!("{discussion:?}");
        assert!(data.contains("DiscussionInner"), "{data}");
    }
    let data = format!("{server:?}");
    assert!(data.contains("Connection(1, Telnet(fd "), "{data}");
}
