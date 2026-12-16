// -*- Rust -*-
//
// Test that the data of a running server can be formatted for debugging.
//
// Copyright 1992-2026 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

#![recursion_limit = "256"]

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
    let server = Server::new(i32::from(port), true);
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

    let sessions = Session::sessions();
    assert_eq!(sessions.len(), 2);
    for session in &sessions {
        let id = session.id();
        assert_eq!(format!("{session:?}"), format!("Session(#{id})"));

        // The data of the session refers to its connection, its user, its sendlists and its last message.
        let data = format!("{:?}", session.0);
        assert!(data.contains("Telnet(fd "), "{data}");
        assert!(data.contains("Session(#"), "{data}");

        let telnet = session.telnet().unwrap();
        let data = format!("{:?}", telnet.0);
        assert!(data.contains(&format!("Session(#{id})")), "{data}");

        let user = session.user().unwrap();
        let data = format!("{user:?}");
        assert!(data.contains("Session(#"), "{data}");
    }
    for discussion in Session::discussions() {
        let data = format!("{discussion:?}");
        assert!(data.contains("DiscussionInner"), "{data}");
    }
    let data = format!("{server:?}");
    assert!(data.contains("Telnet(fd "), "{data}");
}
