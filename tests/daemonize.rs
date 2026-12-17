// -*- Rust -*-
//
// Test running the server in the foreground and in the background.
//
// Copyright 1992-2026 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

use nix::sys::signal::{Signal, kill};
use nix::unistd::{Pid, getpgid, getsid};
use std::fs;
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::thread;
use std::time::{Duration, Instant};

// Prepare to start the server in a directory of its own, on an unused port.
fn prepare(test: &str) -> (PathBuf, u16) {
    let dir = std::env::temp_dir().join(format!("phoenix-daemonize-test-{test}-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("passwd"), "# No accounts.\n").unwrap();
    let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap().local_addr().unwrap().port();
    (dir, port)
}

fn command(dir: &Path, port: u16, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_phoenixd"));
    command.arg("--lib-dir").arg(dir).arg("--telnet-port").arg(port.to_string()).args(args).stdin(Stdio::null());
    command
}

// Start the server in the background.  (This would wait for a server in the foreground.  The output is written to files, which
// doesn't wait for the server in the background, if it didn't close them.)
fn daemonize(dir: &Path, port: u16, args: &[&str]) -> Output {
    let file = dir.join("stderr");
    let status = command(dir, port, args).stdout(Stdio::null()).stderr(fs::File::create(&file).unwrap()).status().unwrap();
    Output { status, stdout: Vec::new(), stderr: fs::read(&file).unwrap() }
}

// Wait for something to happen.
fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !done() {
        assert!(Instant::now() < deadline, "{what}");
        thread::sleep(Duration::from_millis(50));
    }
}

fn is_running(port: u16) -> bool {
    TcpStream::connect((Ipv4Addr::LOCALHOST, port)).is_ok()
}

#[test]
fn foreground_by_default() {
    let (dir, port) = prepare("foreground");
    let stderr = dir.join("stderr");
    let mut process = command(&dir, port, &[]).stdout(Stdio::null()).stderr(fs::File::create(&stderr).unwrap()).spawn().unwrap();

    // It is still the process which was started, and says so.
    let message = format!("Listening for connections on TCP port {port}. (pid {})\n", process.id());
    wait_until("the server says that it runs", || fs::read_to_string(&stderr).is_ok_and(|output| output.contains(&message)));
    assert!(is_running(port));
    assert!(process.try_wait().unwrap().is_none());

    process.kill().unwrap();
    process.wait().unwrap();
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn background_if_asked_for() {
    for option in ["--daemonize", "--cron"] {
        let (dir, port) = prepare(&option[2..]);
        let output = daemonize(&dir, port, &[option]);
        let text = String::from_utf8(output.stderr).unwrap();
        assert!(output.status.success(), "{option}: {text}");
        let (_, pid) = text.split_once(&format!("Listening for connections on TCP port {port}. (pid ")).unwrap_or_else(|| panic!("{option}: {text}"));
        let pid = Pid::from_raw(pid.split_once(')').unwrap().0.parse().unwrap());
        wait_until("the server runs", || is_running(port));

        // It has left the session of the terminal.
        assert_eq!(getsid(Some(pid)).unwrap(), pid, "{option}");
        assert_eq!(getpgid(Some(pid)).unwrap(), pid, "{option}");

        // Starting it again from cron does nothing.
        let output = daemonize(&dir, port, &["--cron"]);
        assert!(output.status.success() && output.stderr.is_empty(), "{option}: {output:?}");
        assert!(kill(pid, None).is_ok(), "{option}");

        kill(pid, Signal::SIGKILL).unwrap();
        wait_until("the server is gone", || !is_running(port));
        fs::remove_dir_all(&dir).unwrap();
    }
}
