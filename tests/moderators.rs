// -*- Rust -*-
//
// Test appointing and unappointing the moderators of a discussion.
//
// Copyright 1992-2026 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

use phoenix_cmc::Config;
use phoenix_cmc::server::Server;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::thread;
use std::time::Duration;

struct Client(TcpStream);

impl Client {
    // Sign on as a guest.
    fn new(port: u16, name: &str) -> Self {
        let stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        stream.set_read_timeout(Some(Duration::from_millis(500))).unwrap();
        let mut client = Client(stream);
        client.send(&format!("guest\n{name}\n\n/join den\n"));
        client
    }

    // Read until the server has been quiet for a while.
    fn read(&mut self) -> String {
        let mut data = Vec::new();
        let mut buf = [0; 4096];
        while let Ok(n @ 1..) = self.0.read(&mut buf) {
            data.extend_from_slice(&buf[..n]);
        }
        data.iter().map(|&byte| char::from(byte)).collect()
    }

    fn send(&mut self, line: &str) -> String {
        self.0.write_all(format!("{line}\n").as_bytes()).unwrap();
        self.read()
    }
}

#[test]
fn creator_stays_moderator() {
    let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap().local_addr().unwrap().port();
    let server = Server::new(Config { telnet_port: port, debug: true, ..Config::default() }).unwrap();
    thread::spawn(move || phoenix_cmc::run(&server));

    let mut alice = Client::new(port, "Alice");
    alice.send("/create Den talk");
    let mut bob = Client::new(port, "Bob");
    let mut carol = Client::new(port, "Carol");
    alice.read();
    bob.read();

    // Only moderators can appoint and unappoint others.
    assert_eq!(bob.send("/unappoint den alice"), "You are not a moderator of discussion Den.\r\n");
    assert_eq!(alice.send("/appoint den bob"), "You have appointed Bob as a moderator of discussion Den.\r\n");
    assert!(bob.read().contains("Alice has appointed you as a moderator of discussion Den."));
    assert!(carol.read().contains("Alice has appointed Bob as a moderator of discussion Den."));

    // Nobody can unappoint the creator, who always has the rights of a moderator.  The others in the list are still unappointed, and
    // nobody is told anything about the creator.
    const CREATOR: &str = "Alice is the creator of discussion Den and may not be unappointed.\r\n";
    assert_eq!(bob.send("/unappoint den alice"), CREATOR);
    assert_eq!(alice.send("/unappoint den alice"), CREATOR);
    assert_eq!(carol.read(), "");
    alice.send("/appoint den carol");
    carol.read();
    bob.read();
    let output = bob.send("/unappoint den alice,carol");
    assert_eq!(output, format!("{CREATOR}You have unappointed Carol as a moderator of discussion Den.\r\n"));
    assert!(carol.read().contains("Bob has unappointed you as a moderator of discussion Den."));
    let output = alice.read();
    assert!(output.contains("Bob has unappointed Carol") && !output.contains("Alice"), "{output}");
    assert_eq!(alice.send("/unappoint den carol"), "Carol is not a moderator of discussion Den.\r\n");
    assert_eq!(alice.send("/unappoint den bob"), "You have unappointed Bob as a moderator of discussion Den.\r\n");
}
