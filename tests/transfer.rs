// -*- Rust -*-
//
// Test transferring a session to a new connection while lines are typed ahead on the old one.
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
    fn new(port: u16, input: &str, expected: &str) -> Self {
        let stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        stream.set_read_timeout(Some(Duration::from_millis(100))).unwrap();
        let mut client = Client(stream);
        client.send(input, expected);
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

    fn send(&mut self, input: &str, text: &str) -> String {
        self.0.write_all(input.as_bytes()).unwrap();
        self.expect(text)
    }
}

#[test]
fn typeahead_is_processed_before_transfer() {
    // The server reads the password file from the directory it runs in.
    let dir = std::env::temp_dir().join(format!("phoenix-transfer-test-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    std::env::set_current_dir(&dir).unwrap();
    let hash = phoenix_cmc::user::hash_password("old password").unwrap();
    fs::write("passwd", format!("ann:{hash}:Ann:10\n")).unwrap();

    let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap().local_addr().unwrap().port();
    let server = Server::new(Config { telnet_port: port, ..Config::default() }).unwrap();
    thread::spawn(move || phoenix_cmc::run(&server));

    let mut bob = Client::new(port, "guest\nBob\n\n", "You are now sending to");
    let mut first = Client::new(port, "ann\nold password\n\n\n", "You are now sending to");
    let mut second = Client::new(port, "ann\nold password\n\n", "Transfer active session?");

    // The lines which were typed before the transfer are all processed, however many, and the transfer comes after them.
    const LINES: usize = 300;
    let lines: String = (0..LINES).map(|i| format!("bob;line{i}\n")).collect();
    first.0.write_all(lines.as_bytes()).unwrap();
    let mut output = bob.expect(" - line0\r\n");
    second.0.write_all(b"yes\n").unwrap();
    output += &bob.expect("has transferred");
    let received: Vec<&str> = output.lines().filter_map(|line| line.strip_prefix(" - ")).collect();
    assert_eq!(received, (0..LINES).map(|i| format!("line{i}")).collect::<Vec<_>>());
    first.expect("*** This session has been transferred to a new connection. ***");
    second.expect("*** End of reviewed output. ***");

    // So a password which was typed ahead is still a password, and not a message to everyone.
    for _ in 0..3 {
        let mut third = Client::new(port, "ann\nold password\n\n", "Transfer active session?");
        second.0.write_all(b"/passwd\nold password\nnew password\nother password\nto everyone\n").unwrap();
        third.0.write_all(b"yes\n").unwrap();
        let output = bob.expect("has transferred");
        assert!(!output.contains("password"), "{output}");
        second = third;
        second.expect("*** End of reviewed output. ***");
    }

    let _ = fs::remove_dir_all(&dir);
}
