// -*- Rust -*-
//
// Test which output is reviewed when a session is attached again: everything since the last input line, and what the client
// hadn't acknowledged before that.
//
// Copyright 1992-2026 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

use phoenix_cmc::Config;
use phoenix_cmc::server::Server;
use phoenix_cmc::session::Session;
use std::fs;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::thread;
use std::time::{Duration, Instant};

const IAC: u8 = 255;
const DONT: u8 = 254;
const DO: u8 = 253;
const WONT: u8 = 252;
const WILL: u8 = 251;
const TIMING_MARK: u8 = 6;

// A TELNET client which acknowledges output only when it is told to.
struct Client {
    stream: TcpStream,
    waiting: usize, // how many timing marks haven't been answered
}

impl Client {
    fn new(port: u16) -> Self {
        let stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        stream.set_read_timeout(Some(Duration::from_millis(300))).unwrap();
        Client { stream, waiting: 0 }
    }

    // Read until the server has been quiet for a while, answering its options.  Returns the text.
    fn read(&mut self) -> String {
        let mut text = String::new();
        let mut buf = [0; 4096];
        while let Ok(n @ 1..) = self.stream.read(&mut buf) {
            let mut bytes = buf[..n].iter().copied();
            while let Some(byte) = bytes.next() {
                if byte != IAC {
                    text.push(char::from(byte));
                    continue;
                }
                let (command, option) = (bytes.next().unwrap(), bytes.next().unwrap());
                match (command, option) {
                    (DO, TIMING_MARK) => self.waiting += 1,
                    (DO, _) => self.stream.write_all(&[IAC, WILL, option]).unwrap(),
                    (WILL, _) => self.stream.write_all(&[IAC, DO, option]).unwrap(),
                    (DONT | WONT, _) => {}
                    _ => panic!("unexpected command {command}"),
                }
            }
        }
        text
    }

    fn send(&mut self, text: &str) -> String {
        self.stream.write_all(text.as_bytes()).unwrap();
        self.read()
    }

    // Acknowledge some of the output, from the first which hasn't been.
    fn acknowledge(&mut self, count: usize) {
        self.waiting -= count;
        for _ in 0..count {
            self.stream.write_all(&[IAC, WONT, TIMING_MARK]).unwrap();
        }
    }

    // Read, and acknowledge all of it.
    fn acknowledge_all(&mut self) -> String {
        let mut text = self.read();
        while self.waiting > 0 {
            self.acknowledge(self.waiting);
            text += &self.read();
        }
        text
    }

    // Sign on, or attach to the session which is signed on already.  Returns the output which was reviewed.
    fn sign_on(&mut self, login: &str) -> String {
        self.acknowledge_all();
        for line in [login, login] {
            self.stream.write_all(format!("{line}\r\n").as_bytes()).unwrap();
        }
        let text = self.read();
        match text.split_once("*** End of reviewed output. ***") {
            Some((reviewed, _)) => reviewed.to_string(),
            None => {
                self.send("\r\n");
                String::new()
            }
        }
    }
}

fn wait_detached() {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Session::sessions().iter().all(|session| session.editor().is_some()) {
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(10));
    }
}

// Which of these are in the text?
fn found(text: &str) -> Vec<&'static str> {
    ["first", "second", "third", "fourth", "fifth"].into_iter().filter(|word| text.contains(&format!(" - {word}"))).collect()
}

#[test]
fn unacknowledged_output_is_reviewed() {
    let dir = std::env::temp_dir().join(format!("phoenix-history-test-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    std::env::set_current_dir(&dir).unwrap();
    fs::write("passwd", "alice::Alice:50\nbob::Bob:50\n").unwrap();

    let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap().local_addr().unwrap().port();
    let server = Server::new(Config { telnet_port: port, debug: true, ..Config::default() }).unwrap();
    thread::spawn(move || phoenix_cmc::run(&server));

    let mut bob = Client::new(port);
    bob.sign_on("bob");
    let mut alice = Client::new(port);
    alice.sign_on("alice");
    alice.acknowledge_all();
    alice.send("/date\r\n");
    alice.acknowledge_all();

    // Only the first of three messages is acknowledged before the next line, so the other two are still in the history.
    for word in ["first", "second", "third"] {
        bob.send(&format!("alice: {word}\r\n"));
    }
    assert_eq!(found(&alice.read()), ["first", "second", "third"]);
    assert_eq!(alice.waiting, 3);
    alice.acknowledge(1);
    alice.send("/date\r\n");
    bob.send("alice: fourth\r\n");
    assert_eq!(found(&alice.read()), ["fourth"]);
    drop(alice);
    wait_detached();
    bob.send("alice: fifth\r\n");

    // What this connection acknowledges counts from the start of what is reviewed.  It stays in the history until the next line,
    // even though it has been acknowledged.
    let mut alice = Client::new(port);
    assert_eq!(found(&alice.sign_on("alice")), ["second", "third", "fourth", "fifth"]);
    alice.acknowledge_all();
    drop(alice);
    wait_detached();
    let mut alice = Client::new(port);
    assert_eq!(found(&alice.sign_on("alice")), ["second", "third", "fourth", "fifth"]);
    alice.acknowledge_all();
    alice.send("/date\r\n");
    drop(alice);
    wait_detached();
    let mut alice = Client::new(port);
    assert_eq!(found(&alice.sign_on("alice")), [""; 0]);

    fs::remove_dir_all(&dir).unwrap();
}
