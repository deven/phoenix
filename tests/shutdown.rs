// -*- Rust -*-
//
// Test that a signal shuts the server down in time, whatever was scheduled before.
//
// Copyright 1992-2026 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;
use std::fs;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

// A server, running as a process of its own, with an administrator signed on.
struct Running {
    dir: PathBuf,
    process: Child,
    admin: TcpStream,
}

impl Running {
    fn start(test: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("phoenix-shutdown-test-{test}-{}", std::process::id()));
        fs::create_dir_all(dir.join("logs")).unwrap();
        let hash = phoenix_cmc::user::hash_password("secret").unwrap();
        fs::write(dir.join("passwd"), format!("admin:{hash}:Admin:100\n")).unwrap();

        let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap().local_addr().unwrap().port();
        let mut command = Command::new(env!("CARGO_BIN_EXE_phoenixd"));
        command.arg("--lib-dir").arg(&dir).arg("--telnet-port").arg(port.to_string());
        let process = command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();

        let deadline = Instant::now() + Duration::from_secs(10);
        let admin = loop {
            match TcpStream::connect((Ipv4Addr::LOCALHOST, port)) {
                Ok(stream) => break stream,
                Err(e) if Instant::now() > deadline => panic!("can't connect: {e}"),
                Err(_) => thread::sleep(Duration::from_millis(50)),
            }
        };
        admin.set_read_timeout(Some(Duration::from_millis(500))).unwrap();

        let mut server = Running { dir, process, admin };
        for line in ["admin", "secret", "", ""] {
            server.send(line);
        }
        server
    }

    // Read whatever the server sends until it has been quiet for half a second.
    fn read(&mut self) -> String {
        let mut data = Vec::new();
        let mut buf = [0; 4096];
        while let Ok(n @ 1..) = self.admin.read(&mut buf) {
            data.extend_from_slice(&buf[..n]);
        }
        String::from_utf8_lossy(&data).into_owned()
    }

    fn send(&mut self, line: &str) -> String {
        self.admin.write_all(format!("{line}\n").as_bytes()).unwrap();
        self.read()
    }

    fn signal(&self, signal: Signal) {
        kill(Pid::from_raw(self.process.id().cast_signed()), signal).unwrap();
    }

    // Wait until the server has shut down, for a limited time.  Returns the log.
    fn finish(mut self, limit: Duration) -> String {
        let deadline = Instant::now() + limit;
        let status = loop {
            if let Some(status) = self.process.try_wait().unwrap() {
                break Some(status);
            } else if Instant::now() > deadline {
                break None;
            }
            thread::sleep(Duration::from_millis(50));
        };
        let log = fs::read_to_string(self.dir.join("log")).unwrap();
        assert!(status.is_some_and(|status| status.success()), "{status:?} after {limit:?}:\n{log}");
        assert!(log.contains("Server down."), "{log}");
        assert!(!log.contains("Restarting server."), "{log}");
        log
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
        let _ = fs::remove_dir_all(&self.dir);
    }
}

// The time from a signal until the server has shut down: 5 seconds, 2 more after the final warning, and some to spare.
const LIMIT: Duration = Duration::from_secs(9);

#[test]
fn signal_replaces_later_shutdown() {
    let mut server = Running::start("later");
    let output = server.send("!down 600");
    assert!(output.contains("This server will shutdown in 10 minutes..."), "{output}");
    server.signal(Signal::SIGTERM);
    let output = server.read();
    assert!(output.contains("This server will shutdown in 5 seconds..."), "{output}");
    let log = server.finish(LIMIT);
    assert!(log.contains("Shutdown requested by signal 15 in 5 seconds."), "{log}");
}

#[test]
fn interrupt_shuts_down() {
    let mut server = Running::start("interrupt");
    server.signal(Signal::SIGINT);
    let output = server.read();
    assert!(output.contains("This server will shutdown in 5 seconds..."), "{output}");
    let log = server.finish(LIMIT);
    assert!(log.contains("Shutdown requested by signal 2 in 5 seconds."), "{log}");
}

#[test]
fn signal_leaves_earlier_shutdown() {
    let mut server = Running::start("earlier");
    let start = Instant::now();
    server.send("!down 3");
    server.signal(Signal::SIGTERM);
    let log = server.finish(LIMIT);
    assert!(log.contains("Additional shutdown signal 15 received."), "{log}");
    assert!(!log.contains("Shutdown requested by signal"), "{log}");
    assert!(start.elapsed() < Duration::from_secs(7), "{:?}", start.elapsed());
}

#[test]
fn second_signal_changes_nothing() {
    let mut server = Running::start("second");
    let start = Instant::now();
    server.signal(Signal::SIGTERM);
    thread::sleep(Duration::from_secs(2));
    server.signal(Signal::SIGQUIT);
    let output = server.read();
    assert!(output.contains("This server will shutdown in 5 seconds..."), "{output}");
    let log = server.finish(LIMIT);
    assert!(log.contains("Shutdown requested by signal 15 in 5 seconds."), "{log}");
    assert!(log.contains("Additional shutdown signal 3 received."), "{log}");
    assert!(start.elapsed() < LIMIT, "{:?}", start.elapsed());
}

// Check that a signal shuts the server down instead of restarting it.
fn signal_after_restart(test: &str, command: &str) {
    let mut server = Running::start(test);
    server.send(command);
    server.signal(Signal::SIGTERM);
    let log = server.finish(LIMIT);
    assert!(log.contains("Shutdown requested by signal 15 in 5 seconds."), "{log}");
}

#[test]
fn signal_replaces_later_restart() {
    signal_after_restart("restart-later", "!restart 600");
}

// (The server would still be running after the restart.)
#[test]
fn signal_replaces_earlier_restart() {
    signal_after_restart("restart-earlier", "!restart 2");
}
