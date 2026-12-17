// -*- Rust -*-
//
// Test that a user whose account is removed goes on as a guest.
//
// Copyright 1992-2026 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

use phoenix_cmc::Config;
use phoenix_cmc::server::Server;
use std::fs;
use std::io::{ErrorKind, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::thread;
use std::time::{Duration, Instant};

struct Client(TcpStream);

impl Client {
    // Sign on.
    fn new(port: u16, login: &str, name: &str) -> Self {
        let stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        stream.set_read_timeout(Some(Duration::from_millis(100))).unwrap();
        let mut client = Client(stream);
        client.0.write_all(format!("{login}\n{name}\n\n").as_bytes()).unwrap();
        client.expect("You are now sending to");
        client
    }

    // Read until something has been received.
    fn expect(&mut self, text: &str) -> String {
        let deadline = Instant::now() + Duration::from_secs(30);
        let mut data = Vec::new();
        let mut buf = [0; 4096];
        loop {
            match self.0.read(&mut buf) {
                Ok(0) => panic!("closed: {}", String::from_utf8_lossy(&data)),
                Ok(n) => data.extend_from_slice(&buf[..n]),
                Err(e) => assert!(matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut), "{e}"),
            }
            let output = String::from_utf8_lossy(&data);
            if output.contains(text) {
                return output.into_owned();
            }
            assert!(Instant::now() < deadline, "no \"{text}\": {output}");
        }
    }

    fn send(&mut self, line: &str, text: &str) -> String {
        self.0.write_all(format!("{line}\n").as_bytes()).unwrap();
        self.expect(text)
    }
}

#[test]
fn removed_user_is_a_guest() {
    // The server reads the password file from the directory it runs in.  (None of these accounts has a password.)
    let dir = std::env::temp_dir().join(format!("phoenix-removed-test-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    std::env::set_current_dir(&dir).unwrap();
    fs::write("passwd", "admin::Admin:100\nann::Ann:10\ndan::Dan:10\n").unwrap();

    let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap().local_addr().unwrap().port();
    let server = Server::new(Config { telnet_port: port, ..Config::default() }).unwrap();
    thread::spawn(move || phoenix_cmc::run(&server));

    let mut bob = Client::new(port, "guest", "Bob");
    let mut admin = Client::new(port, "admin", "");
    let mut dan = Client::new(port, "dan", "");
    let ann = Client::new(port, "ann", "");
    drop(ann);
    bob.expect("Ann has accidentally detached");
    admin.send("!display log", "log ");

    // The session of someone who isn't there is closed.  Others are told, and lose their privileges.
    const REMOVED: &str = "\x07>>> Your account has been removed; you are now connected as a guest. <<<\r\n\x07";
    fs::write("passwd", "dan::Dan:10\n# The others are gone.\n").unwrap();
    admin.expect(REMOVED);
    bob.expect("Ann has left Phoenix");
    admin.send("!display log", "Sorry, all !commands are privileged.");
    admin.send("/detach", "Guest users are not allowed to detach from the system.");
    let guests = bob.send("/who guests", "Bob ");
    assert!(guests.contains("Admin ") && !guests.contains("Dan "), "{guests}");

    // Nobody else is, and they can still talk.
    admin.send("bob;still here", "(message sent to Bob.)");
    bob.expect(" - still here");
    let output = dan.send("/detach", "You have been detached.");
    assert!(!output.contains(REMOVED), "{output}");

    // The session ends with the connection, like that of a guest.
    drop(admin);
    let output = bob.expect("Admin has left Phoenix");
    assert!(!output.contains("Admin has accidentally detached"), "{output}");

    let _ = fs::remove_dir_all(&dir);
}
