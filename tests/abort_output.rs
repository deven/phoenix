// -*- Rust -*-
//
// Test that a TELNET client can abort output, and then has its input line again.
//
// Copyright 1992-2026 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

use phoenix_cmc::Config;
use phoenix_cmc::connection::Protocol;
use phoenix_cmc::server::Server;
use phoenix_cmc::session::Session;
use socket2::{Domain, SockRef, Socket, Type};
use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::thread;
use std::time::{Duration, Instant};

const IAC: u8 = 255;
const DO: u8 = 253;
const WONT: u8 = 252;
const WILL: u8 = 251;
const ABORT_OUTPUT: u8 = 245;
const DATA_MARK: u8 = 242;
const TIMING_MARK: u8 = 6;

fn wait(what: &str, done: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while !done() {
        assert!(Instant::now() < deadline, "{what}");
        thread::sleep(Duration::from_millis(20));
    }
}

// Read until the server has been quiet for a while, answering its options and timing marks.  Returns everything else, with a Data
// Mark as "<DM>".
fn read(stream: &mut TcpStream) -> String {
    let mut data = Vec::new();
    let mut buf = [0; 65536];
    let mut text = String::new();
    while let Ok(n @ 1..) = stream.read(&mut buf) {
        data.extend_from_slice(&buf[..n]);
        let mut pos = 0;
        while pos < data.len() {
            match data[pos..] {
                [IAC, DATA_MARK, ..] => {
                    text.push_str("<DM>");
                    pos += 2;
                }
                [IAC, DO, TIMING_MARK, ..] => {
                    stream.write_all(&[IAC, WONT, TIMING_MARK]).unwrap();
                    pos += 3;
                }
                [IAC, command @ (DO | WILL), option, ..] => {
                    stream.write_all(&[IAC, if command == DO { WILL } else { DO }, option]).unwrap();
                    pos += 3;
                }
                [IAC, command, _, ..] => panic!("unexpected command {command}"),
                [IAC, ..] => break, // (The rest of it hasn't come yet.)
                [byte, ..] => {
                    text.push(char::from(byte));
                    pos += 1;
                }
                [] => unreachable!(),
            }
        }
        data.drain(..pos);
    }
    assert!(data.is_empty(), "{data:?}");
    text
}

#[test]
fn output_is_aborted() {
    let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap().local_addr().unwrap().port();
    let server = Server::new(Config { telnet_port: port, debug: true, ..Config::default() }).unwrap();
    thread::spawn(move || phoenix_cmc::run(&server));

    // (The client takes little output at a time, and sees urgent data where it is.)
    let socket = Socket::new(Domain::IPV4, Type::STREAM, None).unwrap();
    socket.set_recv_buffer_size(4096).unwrap();
    socket.connect(&SocketAddr::from((Ipv4Addr::LOCALHOST, port)).into()).unwrap();
    let mut client = TcpStream::from(socket);
    SockRef::from(&client).set_out_of_band_inline(true).unwrap();
    client.set_read_timeout(Some(Duration::from_millis(500))).unwrap();
    read(&mut client);
    for line in ["guest", "Alice", ""] {
        client.write_all(format!("{line}\r\n").as_bytes()).unwrap();
        read(&mut client);
    }
    let session = Session::sessions().iter().next().cloned().unwrap();
    let editor = session.editor().unwrap();
    let connection = editor.connection().unwrap();
    let Protocol::Telnet(telnet) = &connection.0.protocol;

    // Make much more output than the system takes (4 MB), without reading any of it, and type something.
    for _ in 0..160 {
        client.write_all("/help\r\n".repeat(50).as_bytes()).unwrap();
    }
    client.write_all(b"half a li").unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    while editor.free() != 9 || telnet.pending().data.len() < 1_000_000 {
        assert!(Instant::now() < deadline, "{} characters typed, {} bytes pending", editor.free(), telnet.pending().data.len());
        thread::sleep(Duration::from_millis(20));
    }
    let pending = telnet.pending().data.len();

    // The output which hasn't been written is gone.  After a Synch, the input line comes again.
    client.write_all(&[IAC, ABORT_OUTPUT]).unwrap();
    wait("the output isn't aborted", || telnet.pending().data.len() < 1000);
    let output = read(&mut client);
    let (before, after) = output.split_once("<DM>").unwrap();
    assert!(before.len() > 1000 && before.len() < 10_000_000, "{} of {pending}", before.len());
    assert_eq!(after, "\r\nhalf a li");

    // Nothing is left to be acknowledged, and the server carries on as before.
    wait("output is still to be acknowledged", || telnet.outstanding() == 0);
    client.write_all(b"ne\r\n").unwrap();
    let output = read(&mut client);
    assert!(output.starts_with("ne\r\n") && output.contains("(message not sent)"), "{output:?}");

    // Aborting when there is no output only displays the input line again.  It can be done several times.
    client.write_all(b"again").unwrap();
    assert_eq!(read(&mut client), "again");
    client.write_all(&[IAC, ABORT_OUTPUT, IAC, ABORT_OUTPUT]).unwrap();
    let output = read(&mut client);
    assert!(output.starts_with("<DM>") && output.ends_with("\r\nagain"), "{output:?}");

    // The responses to lines which were typed before are dropped, even if they are still being processed.  What is typed after that
    // is not.
    for _ in 0..3 {
        let mut input = b"\x15/help\r\n/help\r\n/date\r\nhalf".to_vec();
        input.extend([IAC, ABORT_OUTPUT]);
        input.extend(b" a line");
        client.write_all(&input).unwrap();
        let output = read(&mut client);
        let (_, after) = output.split_once("<DM>").unwrap();
        assert_eq!(after, "\r\nhalf a line");
        client.write_all(b"\x15/help\r\n").unwrap();
        assert!(read(&mut client).contains("Known commands:"));
    }
    wait("output is still to be acknowledged", || telnet.outstanding() == 0);

    // The connection closes without waiting for anything.
    let start = Instant::now();
    client.write_all(b"\x15/bye\r\n").unwrap();
    read(&mut client);
    assert!(start.elapsed() < Duration::from_secs(3), "{:?}", start.elapsed());
    wait("the session is still there", || Session::sessions().is_empty());
}
