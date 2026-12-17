// -*- Rust -*-
//
// Test of the conversation between a telnet client and the server: what is echoed and when, and which output the
// client is asked to acknowledge.
//
// Copyright 1992-2026 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

// (Proving that the server can be run on another thread takes the compiler deeper than its default limit.)
#![recursion_limit = "256"]

use phoenix_cmc::Config;
use phoenix_cmc::server::Server;
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::process::Command;
use std::thread;
use std::time::Duration;

const IAC: u8 = 255;
const DO: u8 = 253;
const WONT: u8 = 252;
const WILL: u8 = 251;
const ARE_YOU_THERE: u8 = 246;
const TIMING_MARK: u8 = 6;
const ACK_REQUEST: &[u8] = &[IAC, DO, TIMING_MARK]; // The server asks the client to acknowledge the output so far.

// Agree to suppress go ahead and to binary both ways, let the server echo, and refuse to send the window size.
const OPTIONS: &[u8] = &[IAC, DO, 3, IAC, WILL, 3, IAC, DO, 0, IAC, WILL, 0, IAC, DO, 1, IAC, WONT, 31];

// Read whatever the server has sent, answering each request for an acknowledgement.
fn read(stream: &mut TcpStream) -> Vec<u8> {
    let mut data = Vec::new();
    let mut buf = [0; 4096];
    while let Ok(n) = stream.read(&mut buf) {
        if n == 0 {
            break;
        }
        for _ in buf[..n].windows(3).filter(|window| *window == ACK_REQUEST) {
            stream.write_all(&[IAC, WONT, TIMING_MARK]).unwrap();
        }
        data.extend_from_slice(&buf[..n]);
    }
    data
}

fn text(data: &[u8]) -> String {
    data.iter().map(|&byte| char::from(byte)).collect()
}

fn count(data: &[u8], pattern: &[u8]) -> usize {
    data.windows(pattern.len()).filter(|window| *window == pattern).count()
}

#[test]
fn terminal_conversation() {
    // The server reads the password file from the directory it runs in.
    let dir = std::env::temp_dir().join(format!("phoenix-terminal-test-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    std::env::set_current_dir(&dir).unwrap();

    // Find an unused port and start the server on it.
    let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap().local_addr().unwrap().port();
    let server = Server::new(Config { telnet_port: port, debug: true, ..Config::default() }).unwrap();
    thread::spawn(move || phoenix_cmc::run(&server));

    // Control-D on an empty line closes the connection, until signed on.
    let mut carol = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    carol.set_read_timeout(Some(Duration::from_millis(300))).unwrap();
    read(&mut carol);
    carol.write_all(OPTIONS).unwrap();
    let data = text(&read(&mut carol));
    assert!(data.ends_with("login: "), "{data}");
    carol.write_all(b"x\x08\x04").unwrap(); // (The line is empty again after erasing what was typed on it.)
    let data = text(&read(&mut carol));
    assert!(data.starts_with('x'), "{data}");
    assert_eq!(carol.read(&mut [0; 16]).unwrap(), 0);

    let mut alice = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    alice.set_read_timeout(Some(Duration::from_millis(300))).unwrap();

    // The server opens by negotiating options, and asks for two acknowledgements to see whether the client gives them.
    // (This read answers those two.)
    let data = read(&mut alice);
    assert_eq!(count(&data, ACK_REQUEST), 2, "{}", text(&data));
    assert!(text(&data).contains("Welcome to Phoenix!"), "{}", text(&data));

    // Something typed before the login prompt is not echoed: there is no input line to put it on yet.
    alice.write_all(b"gue").unwrap();
    let data = read(&mut alice);
    assert!(data.is_empty(), "{}", text(&data));

    // Agree to the options: suppress go ahead and binary both ways, and the server echoes.  The prompt comes, and
    // what was typed before it is processed now, as if typed at the prompt.
    alice.write_all(OPTIONS).unwrap();
    let data = text(&read(&mut alice));
    assert!(data.ends_with("login: gue"), "{data}");

    // The rest of the line is echoed as it is typed.  The newline is echoed with the response to the line.
    alice.write_all(b"st\r\n").unwrap();
    let data = text(&read(&mut alice));
    assert!(data.starts_with("st\r\n"), "{data}");
    assert!(data.ends_with("Enter name: "), "{data}");

    // Nothing at the login prompts is in a session history, so no acknowledgement is asked for.
    alice.write_all(b"Alice\r\n").unwrap();
    let data = read(&mut alice);
    assert_eq!(text(&data), "Alice\r\nEnter blurb: ");

    // Signing on creates the session.  What it displays is the first entry of the session history, so an
    // acknowledgement of it is asked for.
    alice.write_all(b"\r\n").unwrap();
    let data = read(&mut alice);
    assert!(text(&data).contains("Welcome to Phoenix.  Type \"/help\" for a list of commands."), "{}", text(&data));
    assert_eq!(count(&data, ACK_REQUEST), 1, "{}", text(&data));
    assert!(data.ends_with(ACK_REQUEST), "{}", text(&data));

    // The response to a command is in the session history, and is acknowledged.
    alice.write_all(b"/blurb testing\r\n").unwrap();
    let data = read(&mut alice);
    assert_eq!(text(&data), format!("/blurb testing\r\nYour blurb has been set to [testing].\r\n{}", text(ACK_REQUEST)));

    // A command about the terminal itself is not in the session history: it means nothing to another terminal, or to
    // this one later.  Its response is displayed, and no acknowledgement is asked for.
    alice.write_all(b"/display width\r\n").unwrap();
    let data = read(&mut alice);
    assert_eq!(text(&data), "/display width\r\nTerminal width is currently set to 80.\r\n");

    alice.write_all(b"/set width=100\r\n").unwrap();
    let data = read(&mut alice);
    assert_eq!(text(&data), "/set width=100\r\nTerminal width is now set to 100.\r\n");

    // It takes a number, and nothing else.
    for value in ["80x", "x", "0", "-5", "99999999999", ""] {
        alice.write_all(format!("/set width={value}\r\n").as_bytes()).unwrap();
        let data = text(&read(&mut alice));
        assert!(data.contains("Usage: /set"), "{data}");
    }

    // A command which displays more than the terminal's settings is recorded.
    alice.write_all(b"/display width,version\r\n").unwrap();
    let data = read(&mut alice);
    assert!(text(&data).starts_with("/display width,version\r\nTerminal width is currently set to 100.\r\n"), "{}", text(&data));
    assert!(data.ends_with(ACK_REQUEST), "{}", text(&data));

    // A message to yourself: the response to the line (the confirmation) comes first, and then the message arrives,
    // like a message from anyone else.  Each is an entry of the session history.
    alice.write_all(b"alice: note to self\r\n").unwrap();
    let data = read(&mut alice);
    let output = text(&data);
    let confirmation = output.find("(message sent to Alice [testing].)\r\n").unwrap_or_else(|| panic!("{output}"));
    let message = output.find(" >> Private message from Alice [testing]:").unwrap_or_else(|| panic!("{output}"));
    assert!(output.starts_with("alice: note to self\r\n"), "{output}");
    assert!(confirmation < message, "{output}");
    assert!(output.contains(" - note to self\r\n"), "{output}");
    assert_eq!(count(&data, ACK_REQUEST), 2, "{output}");

    // Output from one event is displayed as a batch.  Bob signing on tells Alice two things (that he has entered, and
    // that he has joined the discussion) while she has a line partly typed.  The line is erased once, both are
    // displayed, and the line is redrawn once.  (If the machine is busy, they can arrive one after the other, each with its
    // own redrawing.)  Each of the two is an entry of her session history, so each is to be acknowledged.
    alice.write_all(b"hel").unwrap();
    assert_eq!(text(&read(&mut alice)), "hel");

    let mut bob = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    bob.set_read_timeout(Some(Duration::from_millis(300))).unwrap();
    bob.write_all(b"guest\nBob\n\n").unwrap();
    let mut buf = [0; 4096];
    while matches!(bob.read(&mut buf), Ok(n) if n > 0) {}

    let data = read(&mut alice);
    let output = text(&data);
    let erase = "\r\0\x1b[J"; // Go to the start of the line and erase it.
    assert!(output.starts_with(erase), "{output}");
    let erased = output.matches(erase).count();
    assert!((1..=2).contains(&erased), "{output}");
    assert!(output.contains("*** Bob has entered Phoenix! ["), "{output}");
    assert!(output.contains("*** Bob has joined discussion A. ["), "{output}");
    assert_eq!(count(&data, ACK_REQUEST), 2, "{output}");
    assert!(output.ends_with("hel"), "{output}");
    assert_eq!(output.matches("hel").count(), erased, "{output}");

    // The line is still there to finish.
    alice.write_all(b"lo\r\n").unwrap();
    let data = read(&mut alice);
    assert_eq!(text(&data), format!("lo\r\n(message sent to discussion A.) [1 person]\r\n{}", text(ACK_REQUEST)));

    // A message to Bob and to a discussion he is in reaches him both ways, and is displayed once.  Sending the same
    // thing again is another message.
    let receive = |bob: &mut TcpStream| {
        let mut data = Vec::new();
        let mut buf = [0; 4096];
        while let Ok(n) = bob.read(&mut buf) {
            if n == 0 {
                break;
            }
            data.extend_from_slice(&buf[..n]);
        }
        text(&data)
    };
    receive(&mut bob);
    for _ in 0..2 {
        alice.write_all(b"bob,a: only once\r\n").unwrap();
        let data = text(&read(&mut alice));
        assert!(data.contains("(message sent to Bob; discussion A.) [1 person]\r\n"), "{data}");
        let data = receive(&mut bob);
        assert_eq!(data.matches(" - only once\r\n").count(), 1, "{data}");
    }

    // The client is answered even while one of its lines is taking a long time.  Make the password file a pipe which
    // nobody has written to yet, so that a command which needs the user accounts has to wait for it.  "Are you there" is
    // answered, and typing is echoed.  What is typed after a submitted line isn't echoed until the line has been
    // processed.
    {
        assert!(Command::new("mkfifo").arg("passwd").status().unwrap().success());
        alice.write_all(&[IAC, ARE_YOU_THERE]).unwrap();
        assert_eq!(text(&read(&mut alice)), "\r\n[Yes]\r\n");
        alice.write_all(b"/blurb busy").unwrap();
        assert_eq!(text(&read(&mut alice)), "/blurb busy");
        alice.write_all(b"\r\n/blurb testing").unwrap();
        assert_eq!(text(&read(&mut alice)), "");
        alice.write_all(&[IAC, ARE_YOU_THERE]).unwrap();
        assert_eq!(text(&read(&mut alice)), "\r\n[Yes]\r\n");

        // Nobody else is held up.
        bob.write_all(b"alice: are you busy?\n").unwrap();
        assert!(receive(&mut bob).contains("(message sent to Alice [testing].)"));

        // Let the command finish.  (The pipe is removed while it is open, so that it is only waited for once.)
        let pipe = OpenOptions::new().write(true).open("passwd").unwrap();
        fs::remove_file("passwd").unwrap();
        drop(pipe);
    }
    let data = text(&read(&mut alice));
    assert!(data.starts_with(&format!("\r\nYour blurb has been set to [busy].\r\n{}", text(ACK_REQUEST))), "{data}");
    assert!(data.contains(" - are you busy?\r\n"), "{data}");
    assert!(data.ends_with("/blurb testing"), "{data}");
    alice.write_all(b"\r\n").unwrap();
    let data = text(&read(&mut alice));
    assert_eq!(data, format!("\r\nYour blurb has been set to [testing].\r\n{}", text(ACK_REQUEST)));

    // A default sendlist which has nothing left in it is turned off, as "/send off" would turn it off: here the only
    // discussion in it is one which Alice has quit.
    let ack = text(ACK_REQUEST);
    alice.write_all(b"/create Den lair\r\n/send den\r\n/quit den\r\n").unwrap();
    let data = text(&read(&mut alice));
    assert!(data.contains("You are now sending to Den.\r\n"), "{data}");
    assert!(data.contains("You are no longer a member of discussion Den.\r\n"), "{data}");
    alice.write_all(b"hello\r\n").unwrap();
    let data = text(&read(&mut alice));
    assert_eq!(data, format!("hello\r\n\x07\x07You are not a member of discussion Den.\r\n(message not sent)\r\n{ack}"));
    alice.write_all(b"/send\r\n").unwrap();
    let data = text(&read(&mut alice));
    assert_eq!(data, format!("/send\r\nYou have no default sendlist.\r\n{ack}"));
    alice.write_all(b"hello\r\n").unwrap();
    let data = text(&read(&mut alice));
    assert_eq!(data, format!("hello\r\n\x07\x07You have no default sendlist. (message not sent)\r\n{ack}"));

    // The last explicit sendlist is turned off in the same way when nothing is left in it.
    alice.write_all(b"/join den\r\nden: hello\r\n/quit den\r\n").unwrap();
    read(&mut alice);
    alice.write_all(b"\"\": again\r\n").unwrap(); // (An explicit sendlist which is empty means the last one.)
    let data = text(&read(&mut alice));
    assert!(data.contains("You are not a member of discussion Den.\r\n(message not sent)\r\n"), "{data}");
    alice.write_all(b"\"\": again\r\n").unwrap();
    let data = text(&read(&mut alice));
    assert_eq!(data, format!("\"\": again\r\n\x07\x07You have no previous sendlist. (message not sent)\r\n{ack}"));

    // Refusing the echo option turns echoing off.  The command which does so was echoed when it was typed, so the
    // newline after it still is; the next line is not echoed at all.
    alice.write_all(b"/set echo=off\r\n").unwrap();
    let data = read(&mut alice);
    assert_eq!(text(&data), "/set echo=off\r\nRemote echoing is now disabled.\r\n");
    alice.write_all(b"/display echo\r\n").unwrap();
    let data = read(&mut alice);
    assert_eq!(text(&data), "Remote echoing is currently disabled.\r\n");

    // Signing off closes the connection, after a last acknowledgement.
    alice.write_all(b"/bye\r\n").unwrap();
    let data = read(&mut alice);
    assert!(!text(&data).contains("login: "), "{}", text(&data));
    assert_eq!(alice.read(&mut [0; 16]).unwrap(), 0);

    std::env::set_current_dir(std::env::temp_dir()).unwrap();
    fs::remove_dir_all(&dir).unwrap();
}
