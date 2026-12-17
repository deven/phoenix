// -*- Rust -*-
//
// Test that nothing is lost when a client hangs up: everything typed before that is processed, and the output is sent.
//
// Copyright 1992-2026 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

use phoenix_cmc::Config;
use phoenix_cmc::server::Server;
use std::io::{ErrorKind, Read, Write};
use std::net::{Ipv4Addr, Shutdown, TcpListener, TcpStream};
use std::thread;
use std::time::{Duration, Instant};

fn connect(port: u16) -> TcpStream {
    let stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    stream.set_read_timeout(Some(Duration::from_millis(100))).unwrap();
    stream
}

// Read until something has been received.
fn read_until(stream: &mut TcpStream, text: &str) -> String {
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut data = Vec::new();
    let mut buf = [0; 4096];
    loop {
        match stream.read(&mut buf) {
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

// Read until the server closes the connection.
fn read_all(mut stream: TcpStream) -> String {
    stream.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    let mut data = Vec::new();
    stream.read_to_end(&mut data).unwrap();
    String::from_utf8_lossy(&data).into_owned()
}

#[test]
fn nothing_is_lost() {
    const LINES: usize = 50;

    let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap().local_addr().unwrap().port();
    let server = Server::new(Config { telnet_port: port, ..Config::default() }).unwrap();
    thread::spawn(move || phoenix_cmc::run(&server));

    let mut bob = connect(port);
    bob.write_all(b"guest\nBob\n\n").unwrap();
    read_until(&mut bob, "Welcome to Phoenix.");

    // Bob gets every line, in order, and then hears that the sender has gone.
    let lines = |prefix: &str| (0..LINES).map(|i| format!("bob;{prefix}{i}\n")).collect::<String>();
    let check = |output: &str, prefix: &str| {
        let received: Vec<&str> = output.lines().filter_map(|line| line.strip_prefix(" - ")).collect();
        assert_eq!(received, (0..LINES).map(|i| format!("{prefix}{i}")).collect::<Vec<_>>(), "{output}");
        assert!(output.rfind(" - ") < output.find("has left Phoenix"), "{output}");
    };

    // The client closes its side, and reads on: it gets the response to every line, and then the server closes the connection.  All
    // of it is sent at once, with the login.
    let mut alice = connect(port);
    alice.write_all(format!("guest\nAlice\n\n{}", lines("half")).as_bytes()).unwrap();
    alice.shutdown(Shutdown::Write).unwrap();
    let output = read_all(alice);
    assert_eq!(output.matches("(message sent to Bob.)").count(), LINES, "{output}");
    check(&read_until(&mut bob, "Alice has left Phoenix"), "half");

    // The same when the last line is to sign off.
    let mut dave = connect(port);
    dave.write_all(format!("guest\nDave\n\n{}/bye\n", lines("bye")).as_bytes()).unwrap();
    dave.shutdown(Shutdown::Write).unwrap();
    let start = Instant::now();
    let output = read_all(dave);
    assert_eq!(output.matches("(message sent to Bob.)").count(), LINES, "{output}");
    assert!(start.elapsed() < Duration::from_secs(8), "{:?}", start.elapsed()); // (It doesn't wait for acknowledgements.)
    check(&read_until(&mut bob, "Dave has left Phoenix"), "bye");

    // The client closes the connection, with output it hasn't read, so writing more of it fails.
    let mut carol = connect(port);
    carol.write_all(b"guest\nCarol\n\n").unwrap();
    read_until(&mut carol, "Welcome to Phoenix.");
    carol.write_all(format!("/help\n{}", lines("close")).as_bytes()).unwrap();
    drop(carol);
    check(&read_until(&mut bob, "Carol has left Phoenix"), "close");

    // More output than the system holds is sent as the client reads it, however long after it has closed its side.
    const HELP: usize = 3000;
    let mut erin = connect(port);
    erin.write_all(format!("guest\nErin\n\n{}", "/help\n".repeat(HELP)).as_bytes()).unwrap();
    erin.shutdown(Shutdown::Write).unwrap();
    read_until(&mut bob, "Erin has left Phoenix"); // (Everything has been processed.)
    thread::sleep(Duration::from_millis(500));
    let output = read_all(erin);
    assert!(output.len() > 1_000_000, "{}", output.len());
    assert_eq!(output.matches("Known commands:").count(), HELP);

    // The same if a TELNET client hangs up in the middle of the initial option negotiations.  (This is the reply to the first one.)
    let mut grace = connect(port);
    grace.write_all(b"\xff\xfd\x03guest\r\nGrace\r\n\r\nbob;negotiating\r\n").unwrap();
    grace.shutdown(Shutdown::Write).unwrap();
    let output = read_all(grace);
    assert!(output.contains("(message sent to Bob.)") && !output.contains("raw TCP"), "{output}");
    assert!(read_until(&mut bob, "Grace has left Phoenix").contains(" - negotiating"));

    // A client which hangs up without signing on isn't waited for.
    for input in ["", "gue", "guest\n", "guest\nFrank\n"] {
        let mut stream = connect(port);
        stream.write_all(input.as_bytes()).unwrap();
        stream.shutdown(Shutdown::Write).unwrap();
        let start = Instant::now();
        let output = read_all(stream);
        assert!(output.contains("login: "), "{input:?}: {output}");
        assert!(start.elapsed() < Duration::from_secs(5), "{input:?}: {:?}", start.elapsed());
    }
}
