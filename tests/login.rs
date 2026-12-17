// -*- Rust -*-
//
// Test what happens around the moment when a login becomes a session, or is attached to one.
//
// Copyright 1992-2026 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

use phoenix_cmc::Config;
use phoenix_cmc::login::Login;
use phoenix_cmc::server::Server;
use phoenix_cmc::session::{Session, SessionMsg};
use std::fs;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, Shutdown, TcpListener, TcpStream};
use std::thread;
use std::time::{Duration, Instant};

struct Client(TcpStream);

impl Client {
    fn new(port: u16) -> Self {
        let stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        stream.set_read_timeout(Some(Duration::from_millis(300))).unwrap();
        Client(stream)
    }

    // Read whatever the server sends until it has been quiet for a while.
    fn read(&mut self) -> String {
        let mut data = Vec::new();
        let mut buf = [0; 4096];
        while let Ok(n @ 1..) = self.0.read(&mut buf) {
            data.extend_from_slice(&buf[..n]);
        }
        data.iter().map(|&byte| char::from(byte)).collect()
    }

    fn send(&mut self, text: &str) -> String {
        self.0.write_all(text.as_bytes()).unwrap();
        self.read()
    }
}

// Wait until something is true, for a limited time.
fn wait(what: &str, done: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(Instant::now() < deadline, "{what}");
        thread::sleep(Duration::from_millis(10));
    }
}

fn names() -> Vec<String> {
    Session::sessions().iter().map(|session| session.name_only().to_string()).collect()
}

#[test]
fn login_becomes_session() {
    let dir = std::env::temp_dir().join(format!("phoenix-login-test-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    std::env::set_current_dir(&dir).unwrap();
    fs::write("passwd", "alice::Alice:50\nadmin::Admin:100\n").unwrap();

    let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap().local_addr().unwrap().port();
    let server = Server::new(Config { telnet_port: port, debug: true, ..Config::default() }).unwrap();
    thread::spawn(move || phoenix_cmc::run(&server));

    // Connections which close at any moment while signing on leave nothing behind.  (Sessions of guests can't be detached.)
    for round in 0..40 {
        let clients: Vec<TcpStream> = (0..10)
            .map(|i| {
                let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
                stream.write_all(format!("guest\nGuest {i}\nblurb\n").as_bytes()).unwrap();
                thread::sleep(Duration::from_micros(150 * round));
                if i % 2 == 0 {
                    stream.shutdown(Shutdown::Both).unwrap();
                }
                stream
            })
            .collect();
        drop(clients);
    }
    wait("logins or sessions left", || Login::logins().is_empty() && Session::sessions().is_empty());

    // A session which can be detached is, however soon its connection closes, and can be attached again.
    for round in 0..40 {
        let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        stream.write_all(b"alice\nAlice\nblurb\n").unwrap();
        wait("Alice isn't signed on", || names() == ["Alice"]);
        thread::sleep(Duration::from_micros(100 * round));
        drop(stream);
        wait("Alice is still attached", || Session::sessions().iter().all(|session| session.editor().is_none()));
        assert_eq!(names(), ["Alice"]);
        wait("the login is still there", || Login::logins().is_empty());
    }
    let mut alice = Client::new(port);
    let output = alice.send("alice\nAlice\n");
    assert!(output.contains("Attaching to detached session...") && output.contains("*** End of reviewed output. ***"), "{output}");
    let output = alice.send("/who\n");
    assert!(output.contains("Alice [blurb]"), "{output}");

    // Lines typed ahead of the prompts are processed in order, by the login and then by the session which it attaches to.
    let mut other = Client::new(port);
    let output = other.send("alice\nAlice\nyes\n/blurb typed ahead\n/blurb\n");
    assert!(output.contains("Transferring active session..."), "{output}");
    assert!(output.contains("Your blurb is currently set to [typed ahead]."), "{output}");
    assert!(alice.read().contains("This session has been transferred to a new connection."));

    // An announcement during a login is displayed at once.  One after that is in the history of the session, until the next
    // input line.
    other.send("/signoff\n");
    other.send("/bye\n");
    wait("Alice is still there", || Session::sessions().is_empty());
    let mut admin = Client::new(port);
    admin.send("admin\nAdmin\n\n");
    let mut alice = Client::new(port);
    alice.send("alice\nAlice\n");
    admin.send("!down 600\n");
    let output = alice.read();
    assert!(output.contains("This server will shutdown in 10 minutes..."), "{output}");
    alice.send("\n");
    admin.send("!down cancel\n");
    let output = alice.read();
    assert!(output.contains("has cancelled the server shutdown."), "{output}");
    let detached = || Session::sessions().iter().filter(|session| session.editor().is_none()).count() == 1;
    drop(alice);
    wait("Alice is still attached", detached);
    let mut alice = Client::new(port);
    let output = alice.send("alice\nAlice\n");
    let (reviewed, _) = output.split_once("*** End of reviewed output. ***").unwrap();
    assert!(reviewed.contains("Welcome to Phoenix.") && reviewed.contains("has cancelled the server shutdown."), "{output}");
    alice.send("/who\n");
    drop(alice);
    wait("Alice is still attached", detached);
    let output = Client::new(port).send("alice\nAlice\n");
    let (reviewed, _) = output.split_once("*** End of reviewed output. ***").unwrap();
    assert!(!reviewed.contains("has cancelled the server shutdown."), "{output}");

    // A session can close at the moment when a login attaches to it.  Either way, the connection isn't left without a prompt.
    let (mut attached, mut gone) = (0, 0);
    for round in 0..12 {
        let mut alice = Client::new(port);
        if !names().contains(&String::from("Alice")) {
            alice.send("alice\nAlice\n\n");
            drop(alice);
            wait("Alice is still attached", detached);
            alice = Client::new(port);
        }
        alice.0.write_all(b"alice\n").unwrap();
        thread::sleep(Duration::from_millis(20));
        alice.0.write_all(b"Alice\n").unwrap();
        thread::sleep(Duration::from_millis(round));
        admin.0.write_all(b"!nuke alice\n").unwrap();
        let output = alice.read();
        if output.contains("*** End of reviewed output. ***") {
            attached += 1;
        } else {
            gone += 1;
            assert!(output.ends_with("Enter blurb: ") || output.ends_with("login: "), "{output}");
        }
        drop(alice);
        wait("the login is still there", || Login::logins().is_empty());
        admin.read();
    }
    assert!(attached > 0 && gone > 0, "{attached} attached, {gone} gone");

    // The same, at the two exact moments: an attachment which is waiting when the task of the session ends, and one which
    // comes after that.
    let mut alice = Client::new(port);
    if !names().contains(&String::from("Alice")) {
        alice.send("alice\nAlice\n\n");
    }
    drop(alice);
    wait("Alice is still attached", detached);
    let mut guest = Client::new(port);
    guest.send("guest\nBob\n\n");
    let session = |name: &str| Session::sessions().iter().find(|session| session.name_only() == name).cloned().unwrap();
    let editor = session("Bob").editor().unwrap();
    let terminal = editor.0.terminal.lock().take().unwrap();
    session("Alice").send(SessionMsg::Closed);
    session("Alice").send(SessionMsg::Attach(terminal, editor));
    let output = guest.read();
    assert!(output.contains("(That session is now gone.)") && output.ends_with("login: "), "{output}");
    let mut alice = Client::new(port);
    let output = alice.send("alice\nAlice\n");
    assert!(output.contains("(That session is now gone.)") && output.ends_with("Enter blurb: "), "{output}");
    let output = alice.send("/bye\n");
    assert!(output.ends_with("Enter blurb: ") || output.contains("Choose another"), "{output}");
    drop(alice);
    drop(guest);
    wait("the login is still there", || Login::logins().is_empty());

    // A login which leaves, or fails, is gone.
    let mut guest = Client::new(port);
    guest.send("/bye\n");
    wait("the login is still there", || Login::logins().is_empty());

    fs::remove_dir_all(&dir).unwrap();
}
