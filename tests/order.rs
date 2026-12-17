// -*- Rust -*-
//
// Test that what one user sends arrives in the order it was sent, whether it goes to a discussion or to a user.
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

fn read(stream: &mut TcpStream) -> String {
    let mut data = Vec::new();
    let mut buf = [0; 65536];
    while let Ok(n @ 1..) = stream.read(&mut buf) {
        data.extend_from_slice(&buf[..n]);
    }
    data.iter().map(|&byte| char::from(byte)).collect()
}

fn sign_on(port: u16, name: &str) -> TcpStream {
    let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    stream.set_read_timeout(Some(Duration::from_millis(100))).unwrap();
    stream.write_all(format!("guest\n{name}\n\n").as_bytes()).unwrap();
    read(&mut stream);
    stream
}

#[test]
fn messages_arrive_in_order() {
    let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap().local_addr().unwrap().port();
    let server = Server::new(Config { telnet_port: port, debug: true, ..Config::default() }).unwrap();
    thread::spawn(move || phoenix_cmc::run(&server));

    // (Bob comes last in the discussion, after others who get each message before him.)
    let mut alice = sign_on(port, "Alice");
    alice.write_all(b"/create Den talk\n/create Fen more talk\n").unwrap();
    let mut others: Vec<TcpStream> = (0..12).map(|i| sign_on(port, &format!("Other {i}"))).collect();
    let mut bob = sign_on(port, "Bob");
    for stream in others.iter_mut().chain([&mut bob]) {
        stream.write_all(b"/join Den,Fen\n").unwrap();
    }
    for stream in others.iter_mut().chain([&mut bob, &mut alice]) {
        read(stream);
    }

    // Each message to a discussion is followed by a private one, by one to another discussion, and by one which turns out to be
    // for Bob only.
    const ROUNDS: usize = 200;
    for i in 0..ROUNDS {
        alice.write_all(format!("den: {i} public\nbob: {i} private\nfen: {i} other\nden: {i} wrong\n/oops bob\n").as_bytes()).unwrap();
    }
    let mut output = String::new();
    while output.matches(" - ").count() < 6 * ROUNDS {
        let more = read(&mut bob);
        assert!(!more.is_empty(), "{output}");
        output += &more;
    }
    let lines: Vec<&str> = output.lines().filter_map(|line| line.strip_prefix(" - ")).collect();
    let expected: Vec<String> = (0..ROUNDS)
        .flat_map(|i| {
            let oops = String::from("Oops!  Sorry, that last message was intended for someone else...");
            [format!("{i} public"), format!("{i} private"), format!("{i} other"), format!("{i} wrong"), oops, format!("{i} wrong")]
        })
        .collect();
    let wrong = lines.iter().zip(&expected).filter(|(line, expected)| line != expected).count();
    assert_eq!(lines.len(), expected.len());
    assert_eq!(wrong, 0, "{wrong} of {} lines are out of order", lines.len());
}
