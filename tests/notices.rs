// -*- Rust -*-
//
// Test that everyone hears of things in the order they happen: who enters, leaves and has which name, and announcements.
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

struct Client {
    stream: TcpStream,
    output: String, // everything received so far
}

impl Client {
    fn new(port: u16, input: &str) -> Self {
        let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        stream.set_read_timeout(Some(Duration::from_millis(50))).unwrap();
        stream.write_all(input.as_bytes()).unwrap();
        Client { stream, output: String::new() }
    }

    fn send(&mut self, input: &str) {
        self.stream.write_all(input.as_bytes()).unwrap();
    }

    // Read once.
    fn read(&mut self) {
        let mut buf = [0; 65536];
        match self.stream.read(&mut buf) {
            Ok(0) => panic!("closed: {}", self.output),
            Ok(n) => self.output.extend(buf[..n].iter().map(|&byte| char::from(byte))),
            Err(e) => assert!(matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut), "{e}"),
        }
    }

    // Read until something has been received so many times altogether.
    fn expect(&mut self, text: &str, count: usize) {
        let deadline = Instant::now() + Duration::from_secs(30);
        while self.output.matches(text).count() < count {
            assert!(Instant::now() < deadline, "no \"{text}\": {}", self.output);
            self.read();
        }
    }

    // Get the lines received so far which contain something, from there on.  (There can be a prompt before it.)
    fn lines(&self, text: &str) -> Vec<&str> {
        self.output.lines().filter_map(|line| line.find(text).map(|i| &line[i..])).collect()
    }
}

#[test]
fn notices_are_in_order() {
    // The server reads the password file from the directory it runs in.  (The administrator has no password.)
    let dir = std::env::temp_dir().join(format!("phoenix-notices-test-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    std::env::set_current_dir(&dir).unwrap();
    fs::write("passwd", "admin::Admin:100\n").unwrap();

    let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap().local_addr().unwrap().port();
    let server = Server::new(Config { telnet_port: port, ..Config::default() }).unwrap();
    thread::spawn(move || phoenix_cmc::run(&server));

    const SIGNED_ON: &str = "You are now sending to";
    let mut bob = Client::new(port, "guest\nBob\n\n");
    bob.expect(SIGNED_ON, 1);

    // Someone waits for a name, and takes it as soon as it is given up, by leaving or with /rename.
    const ROUNDS: usize = 40;
    let mut owner = Client::new(port, "guest\nPrize\n\n");
    owner.expect(SIGNED_ON, 1);
    for round in 0..ROUNDS {
        let mut next = Client::new(port, "guest\n");
        next.expect("Enter name: ", 1);
        let command = if round % 2 == 0 { String::from("/bye\n") } else { format!("/rename Former {round}\n") };
        owner.send(&command);
        next.send(&"Prize\n".repeat(60)); // (The first of these which comes after that gets the name, and the next one is the blurb.)
        next.expect(SIGNED_ON, 1);
        owner = next;
    }
    bob.expect("*** Prize [Prize] has entered Phoenix!", ROUNDS);
    let mut taken = false;
    for line in bob.output.lines().filter(|line| line.starts_with("*** Prize ")) {
        if line.contains("has entered Phoenix!") {
            assert!(!taken, "{line}: {:?}", bob.lines("Prize"));
            taken = true;
        } else if line.contains("has left Phoenix!") || line.contains("has renamed to") {
            assert!(taken, "{line}: {:?}", bob.lines("Prize"));
            taken = false;
        }
    }

    // While one announcement follows the other, others connect and sign on.  Each of them hears every one from some point on, once.
    const WARNING: &str = ">>> This server will shutdown in ";
    let mut admin = Client::new(port, "admin\n\n\n");
    admin.expect(SIGNED_ON, 1);
    let mut users: Vec<Client> = Vec::new();
    let mut announced = 0;
    for i in 0..60 {
        users.push(Client::new(port, &format!("guest\nUser {i}\n\n")));
        for _ in 0..10 {
            admin.send(&format!("!down {}\n", 100_000 + announced));
            announced += 1;
        }
    }
    for user in &mut users {
        user.expect(SIGNED_ON, 1);
    }
    admin.send("!down 200000\n");
    const LAST: &str = "in 2 days, 7 hours, 33 minutes and 20 seconds...";
    bob.expect(LAST, 1);
    let all = bob.lines(WARNING);
    assert_eq!(all.len(), announced + 1);
    let mut while_signing_on = 0;
    for user in &mut users {
        user.expect(LAST, 1);
        let heard = user.lines(WARNING);
        let expected = &all[all.len().saturating_sub(heard.len())..];
        let missed: Vec<_> = expected.iter().filter(|line| !heard.contains(line)).collect();
        assert!(heard == expected, "heard {}, missed {missed:?}", heard.len());
        let signed_on = user.output.find("Welcome to Phoenix.").unwrap();
        while_signing_on += usize::from(user.output.find(WARNING).is_some_and(|first| first < signed_on));
    }
    assert!(while_signing_on > 0);

    // Nothing more is heard of it once it is cancelled.
    admin.send("!down 2\n");
    bob.expect("in 2 seconds...", 1);
    admin.send("!down cancel\n!down cancel\n");
    bob.expect("*** Admin has cancelled the server shutdown. ***", 1);
    admin.expect("The server was not about to shut down or restart.", 1);
    let end = bob.output.find("has cancelled the server shutdown").unwrap();
    for _ in 0..60 {
        bob.read();
    }
    assert!(!bob.output[end..].contains(">>>"), "{}", &bob.output[end..]);

    let _ = fs::remove_dir_all(&dir);
}
