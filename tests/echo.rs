// -*- Rust -*-
//
// Test that switching echo on and off happens in the order of the input, whether a key or a TELNET option does it.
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

const IAC: u8 = 255;
const DONT: u8 = 254;
const DO: u8 = 253;
const WONT: u8 = 252;
const WILL: u8 = 251;
const ECHO: u8 = 1;
const SUPPRESS_GO_AHEAD: u8 = 3;
const TIMING_MARK: u8 = 6;

// Read until the server has been quiet for a while, answering its requests.  Returns the text, and the server's answers about ECHO.
fn read(stream: &mut TcpStream) -> (String, Vec<u8>) {
    let (mut text, mut answers) = (String::new(), Vec::new());
    let mut buf = [0; 4096];
    while let Ok(n @ 1..) = stream.read(&mut buf) {
        let mut bytes = buf[..n].iter().copied();
        while let Some(byte) = bytes.next() {
            if byte != IAC {
                text.push(char::from(byte));
                continue;
            }
            let (command, option) = (bytes.next().unwrap(), bytes.next().unwrap());
            match (command, option) {
                (WILL | WONT, ECHO) => answers.push(command),
                (DO, TIMING_MARK) => stream.write_all(&[IAC, WONT, option]).unwrap(),
                (DO, _) => stream.write_all(&[IAC, WILL, option]).unwrap(),
                (WILL, _) => stream.write_all(&[IAC, DO, option]).unwrap(),
                _ => {}
            }
        }
    }
    (text, answers)
}

#[test]
fn echo_changes_in_order() {
    let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap().local_addr().unwrap().port();
    let server = Server::new(Config { telnet_port: port, debug: true, ..Config::default() }).unwrap();
    thread::spawn(move || phoenix_cmc::run(&server));

    // Everything is echoed once.  Until the client has agreed that the server does it, the client does, so the server doesn't echo a
    // line which was typed before that.  It only displays one which isn't finished, at the prompt.
    //
    // (The client answers an option first, or the first line would show that this isn't a TELNET client.)
    let early = |input: &[&[u8]]| {
        let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        stream.set_read_timeout(Some(Duration::from_millis(150))).unwrap();
        stream.write_all(&[&[IAC, DO, SUPPRESS_GO_AHEAD], &input.concat()[..]].concat()).unwrap();
        let (text, _) = read(&mut stream);
        let (_, text) = text.split_once(")\r\n\r\n").unwrap(); // (the version)
        (stream, text.to_string())
    };
    let guest = "A \"guest\" account is available.\r\n\r\n";
    let echo = &[IAC, DO, ECHO];
    assert_eq!(early(&[b"guest\r\nBo", echo, b"b\r\nbl"]).1, format!("\r\n{guest}login: \r\nEnter name: Bob\r\nEnter blurb: bl"));

    // The server starts on a new line only if the cursor isn't at the start of one, after what the client has echoed.
    assert_eq!(early(&[b"guest\r\n", echo]).1, format!("{guest}login: \r\nEnter name: "));
    assert_eq!(early(&[b"gue", echo, b"st"]).1, format!("\r\n{guest}login: guest"));
    assert_eq!(early(&[echo, b"guest"]).1, format!("{guest}login: guest"));

    // The line can be longer than the screen.  The editor knows where it is: Control-A goes back to its start, one line up.
    let long = "0123456789".repeat(10);
    let (mut stream, text) = early(&[long.as_bytes(), echo, b"x"]);
    assert_eq!(text, format!("\r\n{guest}login: {long}x"));
    stream.write_all(b"\x01").unwrap();
    assert_eq!(read(&mut stream).0, "\x1b[1A\x1b[21D"); // (From column 28 of the second line to column 7 of the first.)
    drop(stream);

    let mut client = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    client.set_read_timeout(Some(Duration::from_millis(150))).unwrap();
    assert_eq!(read(&mut client).1, [WILL]); // The server offers to echo.
    client.write_all(&[IAC, DO, ECHO]).unwrap();
    assert_eq!(read(&mut client).0, "A \"guest\" account is available.\r\n\r\nlogin: ");
    for line in ["guest", "Alice", ""] {
        client.write_all(format!("{line}\r\n").as_bytes()).unwrap();
        read(&mut client);
    }

    let toggle = b"\x18\x05"; // Control-X Control-E
    let erase = b"\x15"; // Control-U
    for _ in 0..10 {
        // Echo is on.  The key turns it off, and the option changes nothing.
        client.write_all(&[erase, &b"abc"[..], toggle, b"def", &[IAC, DONT, ECHO], b"ghi"].concat()).unwrap();
        let (text, answers) = read(&mut client);
        assert!(text.ends_with("abc"), "{text:?}");
        assert_eq!(answers, [WONT]);

        // The option turns it on, and the key turns it off and on.
        client.write_all(&[&b"jkl"[..], &[IAC, DO, ECHO], b"mno", toggle, b"pqr", toggle, b"stu"].concat()).unwrap();
        let (text, answers) = read(&mut client);
        assert_eq!(text, "mnostu");
        assert_eq!(answers, [WILL]);

        // The option turns it off, and the key turns it on.  The option then turns it on, which it is already.
        client.write_all(&[&[IAC, DONT, ECHO], &b"a"[..], toggle, b"b", &[IAC, DO, ECHO], b"c"].concat()).unwrap();
        let (text, answers) = read(&mut client);
        assert_eq!(text, "bc");
        assert_eq!(answers, [WONT, WILL]);
    }

    // A command switches it when it is its turn, and an option which comes after that waits for it.
    for _ in 0..10 {
        client.write_all(&[erase, &b"/set echo=on\r\n"[..], &[IAC, DONT, ECHO], b"abc"].concat()).unwrap();
        let (text, answers) = read(&mut client);
        assert!(text.ends_with("Remote echoing is now enabled.\r\n"), "{text:?}");
        assert_eq!(answers, [WONT]);
        client.write_all(&[erase, &b"/set echo=off\r\n"[..], &[IAC, DO, ECHO], b"abc"].concat()).unwrap();
        let (text, answers) = read(&mut client);
        assert!(text.ends_with("Remote echoing is now disabled.\r\nabc"), "{text:?}");
        assert_eq!(answers, [WILL]);
    }

    // Commands switch it as well, and then the key again.
    client.write_all(&[erase, &b"/set echo=off\r\n/display echo\r\nabc"[..], toggle, b"def"].concat()).unwrap();
    let (text, _) = read(&mut client);
    assert!(text.contains("Remote echoing is now disabled.") && text.contains("Remote echoing is currently disabled."), "{text:?}");
    assert!(text.ends_with(".\r\ndef"), "{text:?}");
}
