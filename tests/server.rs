// -*- Rust -*-
//
// Test of the server as a whole, against a transcript of the C++ server.
//
// Copyright 1992-2026 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

// (Proving that the server can be run on another thread takes the compiler deeper than its default limit.)
#![recursion_limit = "256"]

use phoenix_cmc::Config;
use phoenix_cmc::server::Server;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::thread;
use std::time::Duration;

// Steps of a scripted session with several connections.  Data is given as strings of ISO Latin-1 characters, one for
// each byte.
enum Step {
    Connect(&'static str),              // Open a new connection with this name.
    Send(&'static str, &'static str),   // Send data on a connection.
    Expect(&'static str, &'static str), // Expect exactly this data on a connection.
    Eof(&'static str),                  // Expect a connection to be closed by the server.
}

use Step::*;

// Decode ISO Latin-1.
fn latin1(bytes: &[u8]) -> String {
    bytes.iter().map(|&byte| char::from(byte)).collect()
}

const fn assert_send_sync_static<T: std::marker::Send + Sync + 'static>() {}
const _: () = {
    assert_send_sync_static::<Step>();
};

// This transcript was recorded from the C++ server (v1.0.0, with the ListIter
// postfix operators and the missing break in Telnet::PrintMessage() fixed),
// so it checks that this server still behaves in exactly the same way.  (The
// version in the welcome banner is not taken from the recording: the C++
// server said 1.0.0 there, and this server says its own version.  Steps
// changed by bugs fixed in v1.0.1 of the C++ server are as v1.0.1 sends them.)
#[rustfmt::skip]
const TRANSCRIPT: &[Step] = &[
    Connect("alice"),
    Expect("alice", concat!(
        "\u{ff}\u{fd}\x06\u{ff}\u{fd}\x06\u{ff}\u{fb}\x03\u{ff}\u{fd}\x03\u{ff}\u{fb}\x00\u{ff}\u{fd}\x00\u{ff}\u{fb}\x01\u{ff}\u{fd}\x1f\r\n",
        "Welcome to Phoenix! (", env!("CARGO_PKG_VERSION"), ")\r\n",
        "\r\n",
    )),
    Send("alice", "\r\n"),
    Expect("alice", concat!(
        "You don't appear to be running a telnet client.  Assuming raw TCP connection.\r\n",
        "(Use C-x C-e to toggle remote echo if you need it.)\r\n",
        "\r\n",
        "A \"guest\" account is available.\r\n",
        "\r\n",
        "Sorry, your telnet client is broken.  Output may be lost by the network.\r\n",
        "\r\n",
        "login: ",
    )),
    Send("alice", "guest\r\n"),
    Expect("alice", concat!(
        "\r\n",
        "Enter name: ",
    )),
    Send("alice", "Alice\r\n"),
    Expect("alice", "Enter blurb: "),
    Send("alice", "hello there\r\n"),
    Expect("alice", concat!(
        "\r\n",
        "\r\n",
        "Welcome to Phoenix.  Type \"/help\" for a list of commands.\r\n",
        "\r\n",
        "You are now a member of discussion A.\r\n",
        "You are now sending to A.\r\n",
        "\r\n",
        " Name                              On Since  Idle  Away\r\n",
        " ----                              --------  ----  ----\r\n",
        " Alice [hello there]               00:22:56        Here\r\n",
        "\r\n",
        "Active Users:\r\n",
        "\r\n",
        "  \"Here\"     \"Away\"     \"Busy\"     \"Gone\"    Attached   Detached    Total\r\n",
        "   1 100%     0   0%     0   0%     0   0%     1 100%     0   0%     1 100%\r\n",
        "\r\n",
        "Discussions in use: 1\r\n",
        "\r\n",
    )),
    Connect("bob"),
    Expect("bob", concat!(
        "\u{ff}\u{fd}\x06\u{ff}\u{fd}\x06\u{ff}\u{fb}\x03\u{ff}\u{fd}\x03\u{ff}\u{fb}\x00\u{ff}\u{fd}\x00\u{ff}\u{fb}\x01\u{ff}\u{fd}\x1f\r\n",
        "Welcome to Phoenix! (", env!("CARGO_PKG_VERSION"), ")\r\n",
        "\r\n",
    )),
    Send("bob", "guest\n"),
    Expect("bob", concat!(
        "You don't appear to be running a telnet client.  Assuming raw TCP connection.\r\n",
        "(Use C-x C-e to toggle remote echo if you need it.)\r\n",
        "\r\n",
        "A \"guest\" account is available.\r\n",
        "\r\n",
        "Sorry, your telnet client is broken.  Output may be lost by the network.\r\n",
        "\r\n",
        "login: \r\n",
        "Enter name: ",
    )),
    Send("bob", "alice\n"),
    Expect("bob", concat!(
        "The name \"Alice\" is already in use.  Choose another.\r\n",
        "Enter name: ",
    )),
    Send("bob", "me\n"),
    Expect("bob", concat!(
        "The keyword \"me\" is reserved.  Choose another name.\r\n",
        "Enter name: ",
    )),
    Send("bob", "Bob Smith\n"),
    Expect("bob", "Enter blurb: "),
    Send("bob", "\n"),
    Expect("alice", concat!(
        "*** Bob Smith has entered Phoenix! [00:22] ***\r\n",
        "*** Bob Smith has joined discussion A. [00:22] ***\r\n",
    )),
    Expect("bob", concat!(
        "\r\n",
        "\r\n",
        "Welcome to Phoenix.  Type \"/help\" for a list of commands.\r\n",
        "\r\n",
        "You are now a member of discussion A.\r\n",
        "You are now sending to A.\r\n",
        "\r\n",
        " Name                              On Since  Idle  Away\r\n",
        " ----                              --------  ----  ----\r\n",
        " Bob Smith                         00:22:57        Here\r\n",
        " Alice [hello there]               00:22:56        Here\r\n",
        "\r\n",
        "Active Users:\r\n",
        "\r\n",
        "  \"Here\"     \"Away\"     \"Busy\"     \"Gone\"    Attached   Detached    Total\r\n",
        "   2 100%     0   0%     0   0%     0   0%     2 100%     0   0%     2 100%\r\n",
        "\r\n",
        "Discussions in use: 1\r\n",
        "\r\n",
    )),
    Send("bob", "/who\n"),
    Expect("bob", concat!(
        "\r\n",
        " Name                              On Since  Idle  Away\r\n",
        " ----                              --------  ----  ----\r\n",
        " Bob Smith                         00:22:57        Here\r\n",
        " Alice [hello there]               00:22:56        Here\r\n",
    )),
    Send("bob", "alice: hi alice\n"),
    Expect("alice", concat!(
        "\x07\r\n",
        " >> Private message from Bob Smith: [00:22]\r\n",
        " - hi alice\r\n",
    )),
    Expect("bob", "(message sent to Alice [hello there].)\r\n"),
    Send("alice", ":hi back\n"),
    Expect("alice", "(message sent to Bob Smith.)\r\n"),
    Expect("bob", concat!(
        "\x07\r\n",
        " >> Private message from Alice [hello there]: [00:22]\r\n",
        " - hi back\r\n",
    )),
    Send("alice", "hello everyone\n"),
    Expect("alice", "(message sent to discussion A.) [1 person]\r\n"),
    Expect("bob", concat!(
        "\x07\r\n",
        " -> From Alice [hello there] to discussion A: [00:22]\r\n",
        " - hello everyone\r\n",
    )),
    Send("alice", "bob_smith, xyzzy; partly sent\n"),
    Expect("alice", "(message sent to discussion A.) [1 person]\r\n"),
    Expect("bob", concat!(
        "\x07\r\n",
        " -> From Alice [hello there] to discussion A: [00:22]\r\n",
        " - bob_smith, xyzzy; partly sent\r\n",
    )),
    Send("alice", "nobody: not sent\n"),
    Expect("alice", concat!(
        "\x07\x07No names matched \"nobody\".\r\n",
        "(message not sent)\r\n",
    )),
    Send("alice", "/send off\n"),
    Expect("alice", "Your default sendlist has been turned off.\r\n"),
    Send("alice", "lost\n"),
    Expect("alice", "\x07\x07You have no default sendlist. (message not sent)\r\n"),
    Send("alice", "/send a\n"),
    Expect("alice", "You are now sending to A.\r\n"),
    Send("alice", "/blurb [testing]\n"),
    Expect("alice", "Your blurb has been set to [testing].\r\n"),
    Send("alice", "/away\n"),
    Expect("alice", "You are now \"away\".\r\n"),
    Expect("bob", "*** Alice [testing] is now away. [00:22] ***\r\n"),
    Send("alice", "/create -private Secret A secret place\n"),
    Expect("alice", "You have created discussion Secret, \"A secret place\".\r\n"),
    Expect("bob", "*** Alice [testing] has created private discussion Secret. [00:22] ***\r\n"),
    Send("alice", "/permit secret bob\n"),
    Expect("alice", "You have permitted Bob Smith to discussion Secret.\r\n"),
    Expect("bob", "*** Alice [testing] has permitted you to private discussion Secret. [00:22] ***\r\n"),
    Send("alice", "/what\n"),
    Expect("alice", concat!(
        "\r\n",
        " Name            Users  Idle  Title\r\n",
        " ----            -----  ----  -----\r\n",
        " A                 2*         General Discussion\r\n",
        " Secret            1*         A secret place\r\n",
    )),
    Send("bob", "/join secret\n"),
    Expect("alice", "*** Bob Smith has joined discussion Secret. [00:22] ***\r\n"),
    Expect("bob", "You are now a member of discussion Secret.\r\n"),
    Send("bob", "secret: psst\n"),
    Expect("alice", concat!(
        "\x07\r\n",
        " >> From Bob Smith to discussion Secret: [00:22]\r\n",
        " - psst\r\n",
    )),
    Expect("bob", "(message sent to discussion Secret.) [1 person]\r\n"),
    Send("bob", "/what\n"),
    Expect("bob", concat!(
        "\r\n",
        " Name            Users  Idle  Title\r\n",
        " ----            -----  ----  -----\r\n",
        " A                 2*         General Discussion\r\n",
        " Secret            2*         A secret place\r\n",
    )),
    Send("bob", "/idle\n"),
    Expect("bob", concat!(
        "\r\n",
        " Name                              Idle  Name                              Idle\r\n",
        " ----                              ----  ----                              ----\r\n",
        " Bob Smith                               Alice [testing]                       \r\n",
    )),
    Send("bob", "/howmany\n"),
    Expect("bob", concat!(
        "\r\n",
        "Active Users:\r\n",
        "\r\n",
        "  \"Here\"     \"Away\"     \"Busy\"     \"Gone\"    Attached   Detached    Total\r\n",
        "   1  50%     1  50%     0   0%     0   0%     2 100%     0   0%     2 100%\r\n",
        "\r\n",
        "Discussions in use: 2\r\n",
        "\r\n",
    )),
    Send("bob", "/why\n"),
    Expect("bob", "Why not?\r\n"),
    Send("bob", "!down\n"),
    Expect("bob", "Sorry, all !commands are privileged.\r\n"),
    Send("bob", "/set time_format=both\n"),
    Send("bob", "/display idle,width,echo,$x\n"),
    Expect("bob", concat!(
        "Your idle time is under a minute (0:00).\r\n",
        "Terminal width is currently set to 80.\r\n",
        "Remote echoing is currently disabled.\r\n",
        "Unknown user variable: \"$x\"\r\n",
    )),
    Send("bob", "/signal\n"),
    Expect("bob", "Signals are on for both public and private messages.\r\n"),
    Send("bob", "/help why\n"),
    Expect("bob", "The /why command is pretty self-explanatory. (try it!)\r\n"),
    Send("bob", "/bogus\n"),
    Expect("bob", "Unknown /command.  Type /help for help.\r\n"),
    Send("alice", "/depermit secret bob\n"),
    Expect("alice", "You have depermitted and removed Bob Smith from discussion Secret.\r\n"),
    Expect("bob", "*** Alice [testing] has depermitted and removed you from private discussion Secret. [00:23] ***\r\n"),
    Send("alice", "/destroy secret\n"),
    Expect("alice", "You have destroyed discussion Secret.\r\n"),
    Expect("bob", "*** Alice [testing] has destroyed discussion Secret. [00:23] ***\r\n"),
    Send("alice", "/rename Alice Two\n"),
    Expect("alice", "You have changed your name to \"Alice Two\".\r\n"),
    Expect("bob", "*** Alice has renamed to Alice Two. [00:23] ***\r\n"),
    Send("alice", "/here\n"),
    Expect("alice", "You are now \"here\".\r\n"),
    Expect("bob", "*** Alice Two [testing] is now here. [00:23] ***\r\n"),
    Connect("carol"),
    Expect("carol", concat!(
        "\u{ff}\u{fd}\x06\u{ff}\u{fd}\x06\u{ff}\u{fb}\x03\u{ff}\u{fd}\x03\u{ff}\u{fb}\x00\u{ff}\u{fd}\x00\u{ff}\u{fb}\x01\u{ff}\u{fd}\x1f\r\n",
        "Welcome to Phoenix! (", env!("CARGO_PKG_VERSION"), ")\r\n",
        "\r\n",
    )),
    Send("carol", "\u{ff}\u{fc}\x06\u{ff}\u{fc}\x06\u{ff}\u{fd}\x03\u{ff}\u{fb}\x03\u{ff}\u{fd}\x00\u{ff}\u{fb}\x00\u{ff}\u{fd}\x01"),
    Expect("carol", concat!(
        "A \"guest\" account is available.\r\n",
        "\r\n",
        "login: ",
    )),
    Send("carol", "\u{ff}\u{fb}\x1f\u{ff}\u{fa}\x1f\x00(\x00\x18\u{ff}\u{f0}"),
    Expect("carol", "\r\x00\x1b[Jlogin: "),
    Send("carol", "guest\r\n"),
    Expect("carol", concat!(
        "guest\r\n",
        "\r\n",
        "Enter name: ",
    )),
    Send("carol", "\u{ff}\u{fc}\x06Carol\r\n"),
    Expect("carol", concat!(
        "Carol\r\n",
        "Enter blurb: ",
    )),
    Send("carol", "\u{ff}\u{fc}\x06\u{ff}\u{fc}\x06\u{ff}\u{fc}\x06typing\x7f\x7f\x7f\x08\x08ed\r\n"),
    Expect("alice", concat!(
        "*** Carol [ted] has entered Phoenix! [00:23] ***\r\n",
        "*** Carol [ted] has joined discussion A. [00:23] ***\r\n",
    )),
    Expect("bob", concat!(
        "*** Carol [ted] has entered Phoenix! [00:23] ***\r\n",
        "*** Carol [ted] has joined discussion A. [00:23] ***\r\n",
    )),
    Expect("carol", concat!(
        "typing\x08\x1b[P\x08\x1b[P\x08\x1b[P\x08\x1b[P\x08\x1b[Ped\r\n",
        "\r\n",
        "\r\n",
        "Welcome to Phoenix.  Type \"/help\" for a list of commands.\r\n",
        "\r\n",
        "You are now a member of discussion A.\r\n",
        "You are now sending to A.\r\n",
        "\r\n",
        " Name                              On Since  Idle  Away\r\n",
        " ----                              --------  ----  ----\r\n",
        " Carol [ted]                       00:23:02        Here\r\n",
        " Bob Smith                         00:22:57        Here\r\n",
        " Alice Two [testing]               00:22:56        Here\r\n",
        "\r\n",
        "Active Users:\r\n",
        "\r\n",
        "  \"Here\"     \"Away\"     \"Busy\"     \"Gone\"    Attached   Detached    Total\r\n",
        "   3 100%     0   0%     0   0%     0   0%     3 100%     0   0%     3 100%\r\n",
        "\r\n",
        "Discussions in use: 1\r\n",
        "\r\n",
        "\u{ff}\u{fd}\x06",
    )),
    Send("carol", "\u{ff}\u{fc}\x06\u{ff}\u{fc}\x06\u{ff}\u{fc}\x06\u{ff}\u{fc}\x06\u{ff}\u{fc}\x06\u{ff}\u{fc}\x06\u{ff}\u{fc}\x06\u{ff}\u{fc}\x06\u{ff}\u{fc}\x06\u{ff}\u{fc}\x06"),
    Send("carol", "hello world"),
    Expect("carol", "hello world"),
    Send("carol", "\x01"),
    Expect("carol", "\x1b[11D"),
    Send("carol", "X"),
    Expect("carol", "\x1b[@X"),
    Send("carol", "\x05"),
    Expect("carol", "\x1b[11C"),
    Send("carol", "\x02\x02\x02"),
    Expect("carol", "\x08\x08\x08"),
    Send("carol", "\x04"),
    Expect("carol", "\x1b[P"),
    Send("carol", "\x0b"),
    Expect("carol", "\x1b[J"),
    Send("carol", "\x19"),
    Expect("carol", "ld"),
    Send("carol", "\x14"),
    Expect("carol", "\x08\x08dl"),
    Send("carol", "\x1bb\x1bu"),
    Expect("carol", "\x08\x08\x08\x08WODL"),
    Send("carol", "\x1bb\x1bb\x1bc"),
    Expect("carol", "\x08\x08\x08\x08\x08\x08\x08\x08\x08\x08\x08Xhello"),
    Send("carol", "\x1bd"),
    Expect("carol", "\x1b[P\x1b[P\x1b[P\x1b[P\x1b[P"),
    Send("carol", "\x15"),
    Expect("carol", "\x1b[6D\x1b[J"),
    Send("carol", "01234567890123456789012345678901234567890123456789"),
    Expect("carol", "0123456789012345678901234567890123456789 \x080123456789"),
    Send("carol", "\x01"),
    Expect("carol", "\x1b[1A\x1b[10D"),
    Send("carol", "<"),
    Expect("carol", concat!(
        "\x1b[@\r\x00\r\n",
        "\x1b[@9\x1b[1A\x1b[1D<",
    )),
    Send("carol", "\x05\x02\x02\x02\x02\x02\x02\x02\x02\x02\x02\x02\x02"),
    Expect("carol", "\x1b[1B\x1b[10C\x08\x08\x08\x08\x08\x08\x08\x08\x08\x08\x08\x1b[A\x1b[39C"),
    Send("carol", "!"),
    Expect("carol", concat!(
        "\x1b[@\r\x00\r\n",
        "\x1b[@8\x1b[1A\x1b[38C!8\x08",
    )),
    Send("carol", "\x7f"),
    Expect("carol", "\x1b[A\x1b[39C\x1b[P\r\x00\x1b[39C8 \x08\x1b[P\x1b[1A\x1b[39C"),
    Send("carol", "\x0c"),
    Expect("carol", "\r\x00\x1b[J<01234567890123456789012345678901234567890123456789\x1b[1A\x1b[28C"),
    Send("carol", "\x15"),
    Expect("carol", "\x1b[39D\x1b[J"),
    Send("carol", "\x03'e\x03,c\x03\x0fa"),
    Expect("carol", "\u{e9}\u{e7}\u{e5}"),
    Send("carol", "\x15"),
    Expect("carol", "\x1b[3D\x1b[J"),
    Send("carol", "\u{ff}\u{f6}"),
    Expect("carol", concat!(
        "\r\n",
        "[Yes]\r\n",
    )),
    Send("carol", "\u{ff}\u{fb}c\u{ff}\u{fd}c"),
    Expect("carol", "\u{ff}\u{fe}c\u{ff}\u{fc}c"),
    Send("carol", "partial"),
    Expect("carol", "partial"),
    Send("bob", "carol: interrupting\n"),
    Expect("bob", "(message sent to Carol [ted].)\r\n"),
    Expect("carol", concat!(
        "\r\x00\x1b[J\x07\r\n",
        " >> Private message from Bob Smith: [00:23]\r\n",
        " - interrupting\r\n",
        "\u{ff}\u{fd}\x06partial",
    )),
    Send("carol", "\u{ff}\u{fc}\x06 line\r\n"),
    Expect("alice", concat!(
        "\x07\r\n",
        " -> From Carol [ted] to discussion A: [00:23]\r\n",
        " - partial line\r\n",
    )),
    Expect("bob", concat!(
        "\x07\r\n",
        " -> From Carol [ted] to discussion A: [00:23]\r\n",
        " - partial line\r\n",
    )),
    Expect("carol", concat!(
        " line\r\n",
        "(message sent to discussion A.) [2 people]\r\n",
        "\u{ff}\u{fd}\x06",
    )),
    Send("carol", "\u{ff}\u{fc}\x06\u{ff}\u{fc}\x06"),
    Send("carol", ":reply\r\n"),
    Expect("bob", concat!(
        "\x07\r\n",
        " >> Private message from Carol [ted]: [00:23]\r\n",
        " - reply\r\n",
    )),
    Expect("carol", concat!(
        "\"Bob Smith\":reply\r\n",
        "(message sent to Bob Smith.)\r\n",
        "\u{ff}\u{fd}\x06",
    )),
    Send("carol", "\u{ff}\u{fc}\x06\u{ff}\u{fc}\x06"),
    Send("carol", "\x1b[A"),
    Expect("carol", "\"Bob Smith\":reply"),
    Send("carol", "\x1b[A"),
    Expect("carol", "\x1b[17D\x1b[Jpartial line"),
    Send("carol", "\x1b[B"),
    Expect("carol", "\x1b[12D\x1b[J\"Bob Smith\":reply"),
    Send("carol", "\x15"),
    Expect("carol", "\x1b[17D\x1b[J"),
    Send("carol", "/bye\r\n"),
    Expect("alice", "*** Carol [ted] has left Phoenix! [00:23] ***\r\n"),
    Expect("bob", "*** Carol [ted] has left Phoenix! [00:23] ***\r\n"),
    Expect("carol", concat!(
        "/bye\r\n",
        "\u{ff}\u{fd}\x06",
    )),
    Send("alice", "/bye\n"),
    Expect("bob", "*** Alice Two [testing] has left Phoenix! [00:23] ***\r\n"),
    Eof("alice"),
    Send("bob", "/who\n"),
    Expect("bob", concat!(
        "\r\n",
        " Name                              On Since  Idle  Away\r\n",
        " ----                              --------  ----  ----\r\n",
        " Bob Smith                         00:22:57        Here\r\n",
    )),
    Send("bob", "/bye\n"),
    Eof("bob"),
];

// Mask the digits of all times, since they vary.  (e.g. "12:34:56" becomes "##:##:##")
fn mask(data: &str) -> String {
    let mut data: Vec<char> = data.chars().collect();
    let mut digits = Vec::new();
    for (pos, time) in data.windows(5).enumerate() {
        if time[0].is_ascii_digit() && time[1].is_ascii_digit() && time[2] == ':' && time[3].is_ascii_digit() && time[4].is_ascii_digit() {
            digits.extend([pos, pos + 1, pos + 3, pos + 4]);
        }
    }
    for pos in digits {
        data[pos] = '#';
    }
    data.into_iter().collect()
}

#[test]
fn transcript() {
    // Find an unused port and start the server on it.
    let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap().local_addr().unwrap().port();
    let server = Server::new(Config { telnet_port: port, debug: true, ..Config::default() }).unwrap();
    thread::spawn(move || phoenix_cmc::run(&server));

    // Run the scripted session.
    let mut connections: HashMap<&str, TcpStream> = HashMap::new();
    for (number, entry) in TRANSCRIPT.iter().enumerate() {
        let step = number + 1;
        match *entry {
            Connect(name) => {
                let stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
                stream.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
                connections.insert(name, stream);
            }
            Send(name, data) => connections.get_mut(name).unwrap().write_all(&data.chars().map(|c| c as u8).collect::<Vec<u8>>()).unwrap(),
            Expect(name, expected) => {
                let mut buf = vec![0; expected.chars().count()];
                let mut len = 0;
                while len < buf.len() {
                    match connections.get_mut(name).unwrap().read(&mut buf[len..]) {
                        Ok(n) if n > 0 => len += n,
                        _ => break,
                    }
                }
                assert_eq!(mask(&latin1(&buf[..len])), mask(expected), "step {step} ({name})");
            }
            Eof(name) => {
                let mut buf = [0; 1024];
                let len = connections.get_mut(name).unwrap().read(&mut buf).unwrap();
                assert_eq!(latin1(&buf[..len]), "", "step {step} ({name})");
            }
        }
    }
}
