// -*- Rust -*-
//
// Test that the log says who did what on which connection, but nothing that was typed, even when everything is logged.
//
// Copyright 1992-2026 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

#![recursion_limit = "256"]

use phoenix_cmc::logging::open_log;
use phoenix_cmc::server::Server;
use std::fs;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::thread;
use std::time::Duration;

fn connect(port: u16) -> TcpStream {
    let stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    stream.set_read_timeout(Some(Duration::from_millis(500))).unwrap();
    stream
}

// Send a line, and read whatever the server sends until it has been quiet for a while.
fn send(stream: &mut TcpStream, line: &str) -> String {
    stream.write_all(format!("{line}\n").as_bytes()).unwrap();
    let mut data = Vec::new();
    let mut buf = [0; 4096];
    while let Ok(n @ 1..) = stream.read(&mut buf) {
        data.extend_from_slice(&buf[..n]);
    }
    data.iter().map(|&byte| char::from(byte)).collect()
}

#[test]
fn nothing_typed_is_logged() {
    let dir = std::env::temp_dir().join(format!("phoenix-logging-test-{}", std::process::id()));
    fs::create_dir_all(dir.join("logs")).unwrap();
    std::env::set_current_dir(&dir).unwrap();
    let hash = phoenix_cmc::user::hash_password("OpenSesame").unwrap();
    fs::write("passwd", format!("alice:{hash}:Alice:50\n")).unwrap();

    // SAFETY: No other threads use the environment; there is only this test, and the server hasn't started yet.
    unsafe { std::env::set_var("PHOENIX_LOG", "trace") };
    open_log().unwrap();

    // The log file is named after the time, and "log" is a link to it.
    let filename = fs::read_link("log").unwrap();
    let digits: String = filename.to_str().unwrap().chars().map(|c| if c.is_ascii_digit() { '9' } else { c }).collect();
    assert_eq!(digits, "logs/phoenix-99999999-999999.log");

    let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap().local_addr().unwrap().port();
    let server = Server::new(i32::from(port), true).unwrap();
    thread::spawn(move || phoenix_cmc::run(&server));

    let mut alice = connect(port);
    send(&mut alice, "alice");
    send(&mut alice, "WrongGuess");
    send(&mut alice, "alice");
    send(&mut alice, "OpenSesame");
    send(&mut alice, "");
    let output = send(&mut alice, "SecretBlurb");
    assert!(output.contains("Discussions in use"), "{output}");
    let output = send(&mut alice, "/create chat SecretTitle");
    assert!(output.contains("chat"), "{output}");
    let mut bob = connect(port);
    send(&mut bob, "guest");
    send(&mut bob, "Bob");
    send(&mut bob, "");
    send(&mut bob, "/join chat");
    let output = send(&mut alice, "chat: SecretMessage");
    assert!(output.contains("(message sent to discussion chat.)"), "{output}");
    send(&mut alice, "/away SecretReason");
    send(&mut alice, "/permit chat SecretPerson");
    send(&mut alice, "/SecretCommand");

    let log = fs::read_to_string("log").unwrap();
    for secret in ["WrongGuess", "OpenSesame", &hash, "Secret"] {
        assert!(!log.contains(secret), "{secret} is in the log:\n{log}");
    }

    // Functions are logged with the numbers of the connection and the session, and the fields chosen for them.
    for line in [
        " INFO conn=1 Accepted connection from 127.0.0.1 port ",
        "DEBUG conn=1 handle_password_input()",
        " INFO conn=1 session=1 Enter: Alice (alice).",
        "DEBUG conn=1 session=1 do_create()",
        "DEBUG conn=1 session=1 public=true create_discussion()",
        "DEBUG conn=1 session=1 do_away()",
        "DEBUG conn=2 session=2 do_join()",
        "DEBUG session=2 discussion=chat join()",
        "DEBUG session=1 discussion=chat permit()",
    ] {
        assert!(log.contains(line), "{line:?} isn't in the log:\n{log}");
    }

    fs::remove_dir_all(&dir).unwrap();
}
