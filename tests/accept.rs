// -*- Rust -*-
//
// Test of a server which can't accept a connection, because too many files are open.
//
// Copyright 1992-2026 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

#![recursion_limit = "256"]

use nix::sys::resource::{Resource, UsageWho, getrlimit, getrusage, setrlimit};
use nix::sys::time::TimeValLike;
use phoenix_cmc::Config;
use phoenix_cmc::server::Server;
use std::fs;
use std::io::Read;
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::thread;
use std::time::Duration;

// Wait for the server's welcome message.  (Returns false if it doesn't come in time.)
fn welcomed(stream: &mut TcpStream, seconds: u64) -> bool {
    stream.set_read_timeout(Some(Duration::from_secs(seconds))).unwrap();
    let mut data = Vec::new();
    let mut buf = [0; 1024];
    while let Ok(n @ 1..) = stream.read(&mut buf) {
        data.extend_from_slice(&buf[..n]);
        if data.windows(7).any(|window| window == b"Welcome") {
            return true;
        }
    }
    false
}

// Processor time used by this process, which the server runs in, in milliseconds.
fn processor_time() -> i64 {
    let usage = getrusage(UsageWho::RUSAGE_SELF).unwrap();
    usage.user_time().num_milliseconds() + usage.system_time().num_milliseconds()
}

#[test]
fn accept_with_too_many_open_files() {
    // There is no password file here, since reading one would use the last open file now and then.
    let dir = std::env::temp_dir().join(format!("phoenix-accept-test-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    std::env::set_current_dir(&dir).unwrap();

    // Find an unused port and start the server on it.
    let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap().local_addr().unwrap().port();
    let server = Server::new(Config { telnet_port: port, debug: true, ..Config::default() }).unwrap();
    thread::spawn(move || phoenix_cmc::run(&server));
    let mut first = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    assert!(welcomed(&mut first, 5));

    // Leave room for one more open file, and use it for a client.  The server has none left to accept it with.
    let (soft, hard) = getrlimit(Resource::RLIMIT_NOFILE).unwrap();
    let free = (0..).find(|fd| fs::symlink_metadata(format!("/proc/self/fd/{fd}")).is_err()).unwrap();
    setrlimit(Resource::RLIMIT_NOFILE, free + 1, hard).unwrap();
    let mut second = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();

    // The server doesn't keep trying without a pause.
    let before = processor_time();
    assert!(!welcomed(&mut second, 2));
    let used = processor_time() - before;
    assert!(used < 500, "{used} ms of processor time used in 2 seconds");

    // The client is accepted once there is room.
    setrlimit(Resource::RLIMIT_NOFILE, soft, hard).unwrap();
    assert!(welcomed(&mut second, 5));

    fs::remove_dir_all(&dir).unwrap();
}
