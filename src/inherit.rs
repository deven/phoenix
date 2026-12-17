// -*- Rust -*-
//
// Open files which a server inherits: from the server it replaces when it is restarted, or from systemd.
//
// When the server restarts, it keeps its listening socket and its lock file open for the new one.  So clients which connect
// meanwhile just wait a moment, and no other server can get in between.  The new server learns about them from an
// environment variable, which has the process ID (it stays the same) and the file descriptors: "1234:telnet=9:lock=5".
//
// (systemd has a protocol for this, "socket activation", which is also accepted here.  It isn't used for restarting, since
// it wants the files to have descriptors from 3 up, which the server is using for something else by then.  If they were
// replaced and the new server couldn't be run, the old one couldn't even say so properly.)
//
// Copyright 1992-2026 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

use nix::fcntl::{FcntlArg, FdFlag, fcntl};
use socket2::Socket;
use std::fs::{self, File};
use std::io;
use std::net::{SocketAddr, TcpListener};
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::fs::MetadataExt;
use std::process::{self, Command};

// Environment variable for the files of the server which is restarting.
const RESTART_VARIABLE: &str = "PHOENIX_RESTART";

// First file descriptor in the protocol of systemd.
const LISTEN_FDS_START: RawFd = 3;

// Files inherited.
#[derive(Debug, Default)]
pub struct Inherited {
    telnet: Vec<OwnedFd>,  // sockets which may be listening for TELNET connections
    lock: Option<OwnedFd>, // lock file
    pub restarted: bool,   // did a server restart itself as this one?
}

impl Inherited {
    /// Take the inherited files, if any.
    ///
    /// # Safety
    ///
    /// This may only be called once, before the process has opened any files of its own.
    pub unsafe fn take() -> Self {
        let mut inherited = Self::default();
        let variable = |name| std::env::var(name).unwrap_or_default();
        let files = parse_restart(&variable(RESTART_VARIABLE), process::id());
        inherited.restarted = !files.is_empty();
        let files = if files.is_empty() { parse_systemd(&variable("LISTEN_PID"), &variable("LISTEN_FDS"), process::id()) } else { files };
        for (name, fd) in files {
            // SAFETY: The caller makes sure that nothing else in this process owns the file.  If it isn't open, this fails.
            let Ok(()) = set_inheritable(unsafe { BorrowedFd::borrow_raw(fd) }, false) else { continue };
            // SAFETY: As above, and it is open.  Each file descriptor is only listed once.
            let file = unsafe { OwnedFd::from_raw_fd(fd) };
            match name {
                "telnet" => inherited.telnet.push(file),
                _ => inherited.lock = Some(file),
            }
        }
        inherited
    }

    // Take the socket which is listening on an address and port, if there is one.  (The configuration can have changed.)
    pub fn listener(&mut self, addr: SocketAddr) -> Option<TcpListener> {
        let sockets = std::mem::take(&mut self.telnet).into_iter().map(Socket::from); // (The others are closed.)
        let listens = |socket: &Socket| socket.is_listener().unwrap_or(false) && socket.local_addr().is_ok_and(|local| local.as_socket() == Some(addr));
        sockets.filter(listens).map(TcpListener::from).next()
    }

    // Take the lock file, if it is the one with this name.
    pub fn lock(&mut self, filename: &str) -> Option<File> {
        let file = File::from(self.lock.take()?);
        let (inherited, wanted) = (file.metadata().ok()?, fs::metadata(filename).ok()?);
        let same = (inherited.dev(), inherited.ino()) == (wanted.dev(), wanted.ino());
        (same && file.try_lock().is_ok()).then_some(file)
    }
}

// Get the names and file descriptors from the variable for restarting, unless it is for another process.
fn parse_restart(value: &str, pid: u32) -> Vec<(&'static str, RawFd)> {
    let mut parts = value.split(':');
    if parts.next().and_then(|part| part.parse().ok()) != Some(pid) {
        return Vec::new();
    }
    let mut files: Vec<(&'static str, RawFd)> = Vec::new();
    for (name, fd) in parts.filter_map(|part| part.split_once('=')) {
        let Some(name) = ["telnet", "lock"].into_iter().find(|known| *known == name) else { continue };
        if let Ok(fd) = fd.parse()
            && fd > 2
            && !files.iter().any(|file| file.1 == fd)
        {
            files.push((name, fd));
        }
    }
    files
}

// Get the file descriptors from the variables of systemd, unless they are for another process.  (It doesn't matter what they
// are called, since each has to have the right address.)
fn parse_systemd(pid_variable: &str, count_variable: &str, pid: u32) -> Vec<(&'static str, RawFd)> {
    if pid_variable.parse() != Ok(pid) {
        return Vec::new();
    }
    let count = count_variable.parse::<u16>().unwrap_or(0);
    (LISTEN_FDS_START..LISTEN_FDS_START + RawFd::from(count)).map(|fd| ("telnet", fd)).collect()
}

// Set whether a program run by this process inherits a file.
fn set_inheritable(fd: BorrowedFd<'_>, inheritable: bool) -> io::Result<()> {
    let flags = if inheritable { FdFlag::empty() } else { FdFlag::FD_CLOEXEC };
    fcntl(fd, FcntlArg::F_SETFD(flags))?;
    Ok(())
}

// Pass on the listening socket and the lock file to a server which is to replace this one, in the same process.
pub fn pass_on(command: &mut Command, listener: Option<&TcpListener>, lock: Option<&File>) -> io::Result<()> {
    let mut value = process::id().to_string();
    for (name, fd) in [("telnet", listener.map(AsFd::as_fd)), ("lock", lock.map(AsFd::as_fd))] {
        if let Some(fd) = fd {
            set_inheritable(fd, true)?;
            let fd = fd.as_raw_fd();
            value.push_str(&format!(":{name}={fd}"));
        }
    }
    command.env(RESTART_VARIABLE, value);

    // (What systemd passed on was for this server.)
    for name in ["LISTEN_PID", "LISTEN_FDS", "LISTEN_FDNAMES"] {
        command.env_remove(name);
    }
    Ok(())
}

const fn assert_send_sync_static<T: Send + Sync + 'static>() {}
const _: () = {
    assert_send_sync_static::<Inherited>();
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_restart() {
        assert_eq!(parse_restart("1234:telnet=9:lock=5", 1234), [("telnet", 9), ("lock", 5)]);
        assert_eq!(parse_restart("1234:telnet=9:lock=5", 1235), []); // another process
        assert_eq!(parse_restart("1234:telnet=9:other=6:lock=x", 1234), [("telnet", 9)]);
        assert_eq!(parse_restart("1234:telnet=9:lock=9", 1234), [("telnet", 9)]); // the same file twice
        assert_eq!(parse_restart("1234:telnet=1:lock=-1", 1234), []); // standard output, and no file at all
        assert_eq!(parse_restart("1234", 1234), []);
        assert_eq!(parse_restart("", 1234), []);
    }

    #[test]
    fn test_parse_systemd() {
        assert_eq!(parse_systemd("1234", "2", 1234), [("telnet", 3), ("telnet", 4)]);
        assert_eq!(parse_systemd("1235", "2", 1234), []);
        assert_eq!(parse_systemd("1234", "", 1234), []);
        assert_eq!(parse_systemd("", "", 1234), []);
    }

    #[test]
    fn test_listener() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let other = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let file = File::open("/dev/null").unwrap();
        let client = std::net::TcpStream::connect(addr).unwrap();

        // Only the one which listens on the right address will do.
        let mut inherited = Inherited { telnet: vec![file.into(), client.into(), other.into(), listener.into()], lock: None, restarted: true };
        assert_eq!(inherited.listener(addr).unwrap().local_addr().unwrap(), addr);
        assert!(inherited.listener(addr).is_none());
    }

    #[test]
    fn test_lock() {
        let path = std::env::temp_dir().join(format!("phoenix-inherit-test-{}", process::id()));
        let filename = path.to_str().unwrap();
        let file = File::create(filename).unwrap();
        file.try_lock().unwrap();

        // The file is still locked, and no other file will do.
        let mut inherited = Inherited { telnet: Vec::new(), lock: Some(file.into()), restarted: true };
        let file = inherited.lock(filename).unwrap();
        assert!(File::open(filename).unwrap().try_lock().is_err());
        let mut inherited = Inherited { telnet: Vec::new(), lock: Some(file.into()), restarted: true };
        assert!(inherited.lock("/dev/null").is_none());
        fs::remove_file(&path).unwrap();
    }
}
