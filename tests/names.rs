// -*- Rust -*-
//
// Test that a name is only ever used once, when many ask for it at the same time.
//
// Copyright 1992-2026 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

// (Proving that the server can be run on another thread takes the compiler deeper than its default limit.)
#![recursion_limit = "256"]

use phoenix_cmc::Config;
use phoenix_cmc::server::Server;
use phoenix_cmc::session::Session;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::thread;
use std::time::Duration;

const USERS: usize = 16; // Connections which ask for the same name.

// Send some input, and read whatever the server sends until it has been quiet for a while.
fn send(stream: &mut TcpStream, input: &str) -> String {
    stream.write_all(input.as_bytes()).unwrap();
    let mut data = Vec::new();
    let mut buf = [0; 4096];
    while let Ok(n) = stream.read(&mut buf) {
        if n == 0 {
            break;
        }
        data.extend_from_slice(&buf[..n]);
    }
    data.iter().map(|&byte| char::from(byte)).collect()
}

// Send the same input from all of the connections at the same time, and get what each of them was sent.
fn send_all(streams: &mut [TcpStream], input: &str) -> Vec<String> {
    thread::scope(|scope| {
        let threads: Vec<_> = streams.iter_mut().map(|stream| scope.spawn(|| send(stream, input))).collect();
        threads.into_iter().map(|thread| thread.join().unwrap()).collect()
    })
}

fn count(outputs: &[String], text: &str) -> usize {
    outputs.iter().filter(|output| output.contains(text)).count()
}

#[test]
fn names_are_unique() {
    // Find an unused port and start the server on it.
    let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap().local_addr().unwrap().port();
    let server = Server::new(Config { telnet_port: port, debug: true, ..Config::default() }).unwrap();
    thread::spawn(move || phoenix_cmc::run(&server));

    let mut streams: Vec<TcpStream> = (0..USERS)
        .map(|_| {
            let stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
            stream.set_read_timeout(Some(Duration::from_millis(500))).unwrap();
            stream
        })
        .collect();

    // Everyone enters the same name, which is free, and then signs on at the same time.  One of them gets the name.  The
    // others are told that it is now in use.
    let outputs = send_all(&mut streams, "guest\nAlice\n");
    assert_eq!(count(&outputs, "Enter blurb: "), USERS, "{outputs:?}");
    let outputs = send_all(&mut streams, "\n");
    assert_eq!(count(&outputs, "Type \"/help\" for a list of commands."), 1, "{outputs:?}");
    assert_eq!(count(&outputs, "The name \"Alice\" is now in use.  Choose another."), USERS - 1, "{outputs:?}");
    assert_eq!(Session::sessions().len(), 1);

    // The rest sign on with names of their own, and all create the same discussion at the same time.
    for (i, (stream, output)) in streams.iter_mut().zip(&outputs).enumerate() {
        if !output.contains("Type \"/help\"") {
            let output = send(stream, &format!("User{i}\n\n"));
            assert!(output.contains("Type \"/help\""), "{output}");
        }
    }
    assert_eq!(Session::sessions().len(), USERS);
    let outputs = send_all(&mut streams, "/create Den lair\n");
    assert_eq!(count(&outputs, "You have created discussion Den"), 1, "{outputs:?}");
    assert_eq!(count(&outputs, "There is already a discussion named \"Den\"."), USERS - 1, "{outputs:?}");

    // Everyone changes to the same name at the same time.
    let outputs = send_all(&mut streams, "/rename BOB\n");
    assert_eq!(count(&outputs, "You have changed your name to \"BOB\"."), 1, "{outputs:?}");
    assert_eq!(count(&outputs, "The name \"BOB\" is already in use."), USERS - 1, "{outputs:?}");
    let outputs = send_all(&mut streams, "/rename den\n");
    assert_eq!(count(&outputs, "There is already a discussion named \"Den\". (name unchanged)"), USERS, "{outputs:?}");

    let mut names: Vec<String> = Session::sessions().iter().map(|session| session.name_only().to_lowercase()).collect();
    names.sort();
    names.dedup();
    assert_eq!(names.len(), USERS, "{names:?}");
}
