// -*- Rust -*-
//
// Test that the server uses the settings for guests, logins and terminals.
//
// Copyright 1992-2026 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

#![recursion_limit = "256"]

use phoenix_cmc::Config;
use phoenix_cmc::config::{TerminalConfig, TimeFormat};
use phoenix_cmc::server::Server;
use phoenix_cmc::user::hash_password;
use std::fs;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::thread;
use std::time::Duration;

fn connect(port: u16) -> TcpStream {
    let stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    stream.set_read_timeout(Some(Duration::from_millis(400))).unwrap();
    stream
}

// Send a line, and read what the server sends until it has been quiet for a while.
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
fn settings_are_used() {
    let dir = std::env::temp_dir().join(format!("phoenix-settings-test-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    std::env::set_current_dir(&dir).unwrap();
    let hash = hash_password("secret").unwrap();
    fs::write("passwd", format!("alice:{hash}:Alice:50\n")).unwrap();

    let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap().local_addr().unwrap().port();
    let server = Server::new(Config {
        telnet_port: port,
        debug: true,
        terminal: TerminalConfig { width: 50, height: 30, min_width: 20 },
        time_format: TimeFormat::Terse,
        enable_guests: false,
        login_attempts: 2,
        login_timeout: Duration::from_secs(3),
        ..Config::default()
    })
    .unwrap();
    thread::spawn(move || phoenix_cmc::run(&server));

    // There is no guest account, and none is announced.  After the second failed attempt, there is no other.
    let mut guest = connect(port);
    let output = send(&mut guest, "guest");
    assert!(!output.contains("account is available"), "{output}");
    let output = send(&mut guest, "x");
    assert!(output.contains("Login incorrect.") && output.ends_with("login: "), "{output}");
    send(&mut guest, "guest");
    let output = send(&mut guest, "x");
    assert!(output.contains("Login incorrect.") && !output.contains("login: "), "{output}");

    // The terminal has the configured size, and system variables have the configured defaults.
    let mut alice = connect(port);
    for line in ["alice", "secret", ""] {
        send(&mut alice, line);
    }
    let output = send(&mut alice, "");
    assert!(output.contains("Discussions in use"), "{output}");
    for (line, expected) in [
        ("/display width", "Terminal width is currently set to 50."),
        ("/display height", "Terminal height is currently set to 30."),
        ("/display time_format", "Your time format is the default: terse."),
        ("/set time_format both\n/display time_format", "Your time format is both verbose and terse."),
        ("/set time_format default\n/display time_format", "Your time format is the default: terse."),
        ("/set width 5", "Terminal width is now set to 20."),
        ("/set width 60", "Terminal width is now set to 60."),
    ] {
        let output = send(&mut alice, line);
        assert!(output.contains(expected), "{line}: {output}");
    }

    // A login which takes too long ends, and a session which signed on in time doesn't.
    let mut slow = connect(port);
    let output = send(&mut slow, "alice");
    assert!(output.ends_with("Password: "), "{output}");
    thread::sleep(Duration::from_secs(3));
    let output = send(&mut slow, "");
    assert!(output.contains("Login timed out!") && !output.contains("login: "), "{output}");
    let output = send(&mut alice, "/who");
    assert!(output.contains("Alice"), "{output}");

    // An administrator can change some of the settings.
    for (line, expected) in [
        ("!display", "enable_guests      = false\r\n"),
        ("!display", &*format!("telnet_port        = {port}  (can't be changed with !set)")),
        ("!display login_timeout, Login-Attempts", "login_timeout = 3\r\nlogin_attempts = 2\r\n"),
        ("!display nosuch", "Unknown setting: \"nosuch\""),
        ("!set", "Usage: !set <setting>=<value>"),
        ("!set login_timeout", "Usage: !set <setting>=<value>"),
        ("!set nosuch=1", "Unknown setting: \"nosuch\""),
        ("!set telnet_port=1234", "telnet_port can't be changed while the server runs.  (not changed)"),
        ("!set login_timeout=soon", "login timeout: \"soon\" isn't a number which can be used here.  (not changed)"),
        ("!set login_attempts=0", "login attempts: must be at least 1.  (not changed)"),
        ("!set terminal_width=5", "terminal width: 5 is less than the smallest width, 20.  (not changed)"),
        ("!set log=loud", "log: \"loud\" isn't a level.  (not changed)"),
        ("!display login_timeout,login_attempts", "login_timeout = 3\r\nlogin_attempts = 2\r\n"),
        ("!set login_timeout = 60", "login_timeout is now 60, until the server is restarted.  (It was 3.)"),
        ("!set time_format=both\n/display time_format", "Your time format is the default: both verbose and terse."),
        ("!set enable_guests=on", "enable_guests is now true, until the server is restarted.  (It was false.)"),
        ("!tasks", "`- "),
    ] {
        let output = send(&mut alice, line);
        assert!(output.contains(expected), "{line}: {output}");
    }

    // They apply at once: there is a guest account now, and more time to sign on.
    let mut guest = connect(port);
    let output = send(&mut guest, "guest");
    assert!(output.contains("account is available") && output.contains("Enter name: "), "{output}");
    thread::sleep(Duration::from_secs(4));
    for line in ["Visitor", ""] {
        send(&mut guest, line);
    }
    for line in ["!set login_timeout=1", "!display", "!tasks"] {
        let output = send(&mut guest, line);
        assert!(output.contains("Sorry, all !commands are privileged."), "{line}: {output}");
    }

    // Without a guest account, nobody else can use it, but this guest stays.
    let output = send(&mut alice, "!set enable-guests=off");
    assert!(output.contains("enable_guests is now false"), "{output}");
    let mut other = connect(port);
    let output = send(&mut other, "guest");
    assert!(output.ends_with("Password: "), "{output}");
    let output = send(&mut guest, "/who");
    assert!(output.contains("Visitor"), "{output}");

    fs::remove_dir_all(&dir).unwrap();
}
