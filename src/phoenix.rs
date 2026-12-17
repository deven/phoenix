// -*- Rust -*-
//
// Main program.
//
// Copyright 1992-2026 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

use crate::VERSION;
use crate::config::{Config, Options};
use crate::error::PhoenixError;
use crate::format_text;
use crate::inherit::Inherited;
use crate::logging::{close_log, open_log, report, start_logging};
use crate::server::{Server, is_port_busy};
use crate::session::Session;
use clap::Parser;
use nix::errno::Errno;
use nix::sys::wait::{WaitStatus, wait};
use nix::unistd::{
    ForkResult, ROOT, Uid, User, dup2_stderr, dup2_stdin, dup2_stdout, fork, geteuid, getpid, initgroups, setegid, seteuid, setresgid, setresuid, setsid,
};
use std::error::Error;
use std::ffi::CString;
use std::fmt;
use std::fs::{self, DirBuilder, File, OpenOptions, TryLockError};
use std::io::{self, ErrorKind, Write};
use std::os::unix::fs::DirBuilderExt;
use std::path::PathBuf;
use std::process::exit;
use tracing::info;

// Default TCP port number to listen on.  (TELNET protocol default is 23.)
pub const PORT: u16 = match option_env!("PHOENIX_PORT") {
    Some(port) => parse_port(port),
    None => 9999,
};

// Default directory the server runs in.
pub const LIBDIR: &str = match option_env!("PHOENIX_LIBDIR") {
    Some(libdir) => libdir,
    None => "/usr/local/lib/phoenix",
};

// Path of the server executable, for restarting.
pub const SERVER_PATH: &str = match option_env!("PHOENIX_SERVER_PATH") {
    Some(server_path) => server_path,
    None => "/usr/local/sbin/phoenixd",
};

// Seconds until the server shuts down after a signal.
pub const SIGNAL_SHUTDOWN_TIME: u64 = 5;

// Parse the port number configured at build time.
const fn parse_port(port: &str) -> u16 {
    let port = port.as_bytes();
    let mut value = 0;
    let mut i = 0;
    while i < port.len() {
        assert!(port[i].is_ascii_digit(), "PHOENIX_PORT must be a number");
        value = value * 10 + (port[i] - b'0') as u16;
        i += 1;
    }
    value
}

// Error which keeps the server from starting.
#[derive(Debug)]
pub enum StartupError {
    OpenLog(String, io::Error),          // the log file can't be opened
    LinkLog(String, io::Error),          // the link to the log file can't be made
    CreateDirectory(PathBuf, io::Error), // the library directory can't be created
    ChangeDirectory(PathBuf, io::Error), // the library directory can't be entered
    Lock(String, io::Error),             // the lock file can't be opened or locked
    Root,                                // started by root, with no user to run as
    UnknownUser(String),                 // there is no such user to run as
    OtherUser(String),                   // not started by root, so the server can't run as this user
    ChangeUser(String, io::Error),       // the server can't change to this user
    Fork(io::Error),                     // no process to run in the background
    Runtime(io::Error),                  // Tokio can't start
}

impl Error for StartupError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::OpenLog(_, err)
            | Self::LinkLog(_, err)
            | Self::CreateDirectory(_, err)
            | Self::ChangeDirectory(_, err)
            | Self::Lock(_, err)
            | Self::ChangeUser(_, err)
            | Self::Fork(err)
            | Self::Runtime(err) => Some(err),
            Self::Root | Self::UnknownUser(_) | Self::OtherUser(_) => None,
        }
    }
}

impl fmt::Display for StartupError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (what, err) = match self {
            Self::OpenLog(filename, err) => (format!("Can't open the log file {filename}"), err),
            Self::LinkLog(filename, err) => (format!("Can't link \"log\" to {filename}"), err),
            Self::CreateDirectory(path, err) => (format!("Can't create the library directory {}", path.display()), err),
            Self::ChangeDirectory(path, err) => (format!("Can't use the library directory {}", path.display()), err),
            Self::Lock(filename, err) => (format!("Can't lock {filename}"), err),
            Self::Root => return write!(f, "The server shouldn't run as root.  Set \"user\" to the user to run as, e.g. with \"--user\"."),
            Self::UnknownUser(user) => return write!(f, "user: There is no user \"{user}\"."),
            Self::OtherUser(user) => return write!(f, "user: Only root can start the server as user \"{user}\"."),
            Self::ChangeUser(user, err) => (format!("Can't run as user \"{user}\""), err),
            Self::Fork(err) => (String::from("Can't run in the background"), err),
            Self::Runtime(err) => (String::from("Can't start the Tokio runtime"), err),
        };
        write!(f, "{what}: {err}")
    }
}

// Lock a file which is locked for as long as a server runs, or return None if another server has it locked.  If asked to
// wait, wait for the other server to exit instead.
//
// (The lock belongs to the open file, so it passes to the process in the background, and is gone when the server exits for
// any reason.  The file itself stays, and means nothing by itself.)
pub fn lock_server(filename: &str, wait: bool) -> Result<Option<File>, StartupError> {
    let error = |e| StartupError::Lock(filename.to_string(), e);

    let file = OpenOptions::new().write(true).create(true).truncate(false).open(filename).map_err(error)?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(TryLockError::WouldBlock) if wait => {
            info!("Waiting for the running server to exit.");
            eprintln!("Waiting for the running server to exit.");
            file.lock().map_err(error)?;
            Ok(Some(file))
        }
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(e)) => Err(error(e)),
    }
}

// Find out which user the server has to change to after it has opened its port, if any.  (Only root can do that, and the server
// never stays root unless it is asked to.)
pub fn user_to_run_as(name: Option<&str>, current: Uid) -> Result<Option<User>, StartupError> {
    let Some(name) = name else {
        return if current.is_root() { Err(StartupError::Root) } else { Ok(None) };
    };
    let user = User::from_name(name).map_err(|e| StartupError::ChangeUser(name.to_string(), e.into()))?;
    let user = user.ok_or_else(|| StartupError::UnknownUser(name.to_string()))?;
    if user.uid == current {
        Ok(None) // (This is the case when the server restarts.)
    } else if current.is_root() {
        Ok(Some(user))
    } else {
        Err(StartupError::OtherUser(name.to_string()))
    }
}

// Act as another user, so that root never opens files in a directory which this user can change.  The privileges of root can be
// taken back to open a port which is reserved for it.
fn act_as(user: &User) -> Result<(), StartupError> {
    let error = |e: Errno| StartupError::ChangeUser(user.name.clone(), e.into());

    let name = CString::new(user.name.as_str()).map_err(|e| StartupError::ChangeUser(user.name.clone(), e.into()))?;
    initgroups(&name, user.gid).map_err(error)?;
    setegid(user.gid).map_err(error)?;
    seteuid(user.uid).map_err(error)
}

// Give up the privileges of root for good.  (The user ID goes last, since only root can change the group ID.)
fn change_to(user: &User) -> Result<(), StartupError> {
    let error = |e: Errno| StartupError::ChangeUser(user.name.clone(), e.into());

    setresgid(user.gid, user.gid, user.gid).map_err(error)?;
    setresuid(user.uid, user.uid, user.uid).map_err(error)
}

// Report an error and exit.
pub fn error(err: &PhoenixError) -> ! {
    report(&err.to_string());
    close_log();
    exit(1);
}

// Report a bug and crash.
pub fn crash(args: fmt::Arguments<'_>) -> ! {
    report(&args.to_string());
    close_log();
    std::process::abort();
}

// Format a duration in words, e.g. "1 minute and 30 seconds".
pub fn duration(seconds: u64) -> String {
    let minutes = seconds / 60;
    let hours = minutes / 60;
    let days = hours / 24;
    let mut parts = Vec::new();

    for (count, unit) in [(days, "day"), (hours % 24, "hour"), (minutes % 60, "minute"), (seconds % 60, "second")] {
        if count != 0 {
            let s = if count == 1 { "" } else { "s" };
            parts.push(format!("{count} {unit}{s}"));
        }
    }

    match parts.split_last() {
        None => String::from("0 seconds"),
        Some((last, [])) => last.clone(),
        Some((last, rest)) => {
            let rest = rest.join(", ");
            format!("{rest} and {last}")
        }
    }
}

// received SIGQUIT or SIGTERM
//
// This replaces a shutdown which is scheduled for later, so the server never takes longer to shut down than it would have
// otherwise.  It also replaces any restart, since the server would still be running after that.
pub fn quit(server: &Server, sig: i32) {
    if server.shutdown_due_within(SIGNAL_SHUTDOWN_TIME) {
        info!("Additional shutdown signal {sig} received.");
    } else {
        let signal = format_text!("signal {sig}");
        server.schedule_shutdown(signal, Some(SIGNAL_SHUTDOWN_TIME.cast_signed()));
    }
}

// Get system uptime, if available.
pub fn system_uptime() -> i64 {
    // (The first number is the uptime in seconds, with decimals.)
    let uptime = fs::read_to_string("/proc/uptime").unwrap_or_default();
    uptime.split('.').next().and_then(|seconds| seconds.parse().ok()).unwrap_or(0)
}

pub fn trim(input: &mut &str) {
    *input = input.trim();
}

pub fn getword<'a>(input: &mut &'a str, separator: char) -> Option<&'a str> {
    *input = input.trim_start();
    let p = &input[..input.find(|c: char| c.is_whitespace() || c == separator).unwrap_or(input.len())];
    *input = &input[p.len()..];
    if !input.is_empty() {
        *input = input.trim_start();
        *input = input.trim_prefix(separator);
        *input = input.trim_start();
    }
    if p.is_empty() { None } else { Some(p) }
}

pub fn match_(input: &mut &str, keyword: &str, min: usize) -> bool {
    let mut p = input.chars();
    let mut q = keyword.chars();
    let mut i = 0;

    let min = if min == 0 { keyword.len() } else { min };
    loop {
        let (rest, more) = (p.as_str(), q.as_str());
        let Some(k) = q.next() else { break };
        match p.next() {
            Some(c) if !c.is_whitespace() => {
                if !c.eq_ignore_ascii_case(&k) {
                    return false;
                }
            }
            _ => {
                (p, q) = (rest.chars(), more.chars());
                break;
            }
        }
        i += 1;
    }
    let p = p.as_str();
    if (p.starts_with(|c: char| !c.is_whitespace()) && q.as_str().is_empty()) || i < min {
        return false;
    }
    *input = p.trim_start();
    true
}

// Run the server: handle events until the server shuts down.  (This only returns if there is an error.)
pub fn run(server: &Server) -> Result<(), PhoenixError> {
    let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build().map_err(StartupError::Runtime)?;

    let result = runtime.block_on(server.run());
    runtime.shutdown_background(); // (Don't wait for anything which is still being done.)
    Ok(result?)
}

// main program
pub fn main() {
    // SAFETY: Nothing has been opened yet.
    let inherited = unsafe { Inherited::take() };

    start_logging();

    let options = Options::parse();
    let cron = options.cron;
    if let Err(e) = Config::load(options).map_err(PhoenixError::from).and_then(|config| start(config, inherited, cron)) {
        error(&e);
    }
}

// Start the server, in the background if it is to be a daemon, and run it.  If started by cron, do nothing if there is a server
// running already.
pub fn start(config: Config, mut inherited: Inherited, cron: bool) -> Result<(), PhoenixError> {
    let port = config.telnet_port;
    let daemonize = config.daemonize && !inherited.restarted; // (A restarted server stays where it was.)

    // Act as the user to run as, if started by root.
    let user = user_to_run_as(config.user.as_deref(), geteuid())?;
    if let Some(user) = &user {
        act_as(user)?;
    }

    // Change to library directory (create if necessary).
    let lib_dir = &config.lib_dir;
    if let Err(e) = std::env::set_current_dir(lib_dir) {
        if e.kind() == ErrorKind::NotFound
            && let Err(e) = DirBuilder::new().mode(0o700).create(lib_dir)
        {
            return Err(StartupError::CreateDirectory(lib_dir.clone(), e).into());
        }
        std::env::set_current_dir(lib_dir).map_err(|e| StartupError::ChangeDirectory(lib_dir.clone(), e))?;
    }

    // Only one server can run on a port.  Binding to the port isn't enough to make sure of that, since there are cases where
    // the system lets two servers do so, e.g. while neither is listening yet.
    let lock_file = format!("phoenixd-{port}.lock");
    let lock = match inherited.lock(&lock_file) {
        Some(lock) => lock,
        None => match lock_server(&lock_file, !cron)? {
            Some(lock) => lock,
            None => return Ok(()),
        },
    };

    // Take the privileges of root back to open the port, if started by root.
    if user.is_some() {
        seteuid(ROOT).map_err(|e| StartupError::ChangeUser(String::from("root"), e.into()))?;
    }

    // The port can also be used by something which doesn't have this lock.  Don't wait for it if started by cron, or there
    // would be one more server waiting each time.
    let addr = config.telnet_addr();
    if cron && is_port_busy(addr) {
        return Ok(());
    }

    // Open listening port, and change to the user to run as for good.
    let listener = inherited.listener(addr).map_or_else(|| Server::listen(addr), Ok)?;
    if let Some(user) = &user {
        change_to(user)?;
    }

    // Create logs subdirectory (ignore errors since it may exist), open log.
    let _ = DirBuilder::new().mode(0o700).create("logs"); // ignore errors
    open_log(config.log_filter()?)?;

    // Create discussion A, so that it exists before anyone signs on.
    Session::ensure_discussion_a();

    let server = Server::with_files(config, listener, Some(lock));

    // Fork subprocess and exit parent, if it is to run in the background.
    if !daemonize {
        let pid = getpid();
        let _ = write!(io::stderr(), "Started Phoenix server, version {VERSION}.\nListening for connections on TCP port {port}. (pid {pid})\n");
        info!("Started Phoenix server, version {VERSION}.");
        info!("Listening for connections on TCP port {port}. (pid {pid})");
    } else {
        // SAFETY: No other threads have been started yet.
        match unsafe { fork() } {
            // SAFETY: No other threads have been started yet.
            Ok(ForkResult::Child) => match unsafe { fork() } {
                Ok(ForkResult::Child) => {
                    let _ = setsid();
                    // Redirect the standard file descriptors to /dev/null, instead of closing them like the C++ code,
                    // so they can't be reused.
                    if let Ok(null) = OpenOptions::new().read(true).write(true).open("/dev/null") {
                        let _ = dup2_stdin(&null);
                        let _ = dup2_stdout(&null);
                        let _ = dup2_stderr(&null);
                    }
                    let pid = getpid();
                    info!("Started Phoenix server, version {VERSION}.");
                    info!("Listening for connections on TCP port {port}. (pid {pid})");
                }
                Err(e) => return Err(StartupError::Fork(e.into()).into()),
                Ok(ForkResult::Parent { child }) => {
                    eprint!("Started Phoenix server, version {VERSION}.\nListening for connections on TCP port {port}. (pid {child})\n");
                    exit(0);
                }
            },
            Err(e) => return Err(StartupError::Fork(e.into()).into()),
            Ok(ForkResult::Parent { .. }) => {
                let status = wait();
                exit(i32::from(!matches!(status, Ok(WaitStatus::Exited(_, 0)))));
            }
        }
    }

    run(&server)
}

const fn assert_send_sync_static<T: Send + Sync + 'static>() {}
const _: () = {
    assert_send_sync_static::<StartupError>();
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_user_to_run_as() {
        let current = User::from_uid(Uid::current()).unwrap().unwrap();
        let other = Uid::from_raw(current.uid.as_raw() + 1); // (Not root.)
        let name = |name, current| user_to_run_as(name, current).map(|user| user.map(|user| user.name)).map_err(|e| e.to_string());

        // Root has to say which user to run as, even if it is root.
        assert!(name(None, ROOT).unwrap_err().starts_with("The server shouldn't run as root."));
        assert_eq!(name(Some("root"), ROOT), Ok(None));
        assert_eq!(name(Some("nobody"), ROOT), Ok(Some(String::from("nobody"))));
        assert_eq!(name(Some("no such user"), ROOT).unwrap_err(), "user: There is no user \"no such user\".");

        // Anyone else can only run the server as themselves.  (This is also how it is restarted.)
        assert_eq!(name(None, other), Ok(None));
        assert_eq!(name(Some(&current.name), current.uid), Ok(None));
        assert_eq!(name(Some("root"), other).unwrap_err(), "user: Only root can start the server as user \"root\".");
    }

    #[test]
    fn test_lock_server() {
        let path = std::env::temp_dir().join(format!("phoenix-lock-test-{}", std::process::id()));
        let filename = path.to_str().unwrap();

        // Only one server can have the lock.
        let lock = lock_server(filename, false).unwrap().unwrap();
        assert!(lock_server(filename, false).unwrap().is_none());

        // Another can wait for it.
        std::thread::scope(|scope| {
            let waiting = scope.spawn(|| lock_server(filename, true).unwrap().is_some());
            std::thread::sleep(std::time::Duration::from_millis(100));
            assert!(!waiting.is_finished());
            drop(lock);
            assert!(waiting.join().unwrap());
        });

        // The file which is left over doesn't matter.
        assert!(path.exists());
        assert!(lock_server(filename, false).unwrap().is_some());
        fs::remove_file(&path).unwrap();

        let err = lock_server("/nonexistent/lock", false).unwrap_err();
        assert_eq!(err.to_string(), "Can't lock /nonexistent/lock: No such file or directory (os error 2)");
    }

    #[test]
    fn test_duration() {
        assert_eq!(duration(0), "0 seconds");
        assert_eq!(duration(1), "1 second");
        assert_eq!(duration(30), "30 seconds");
        assert_eq!(duration(60), "1 minute");
        assert_eq!(duration(90), "1 minute and 30 seconds");
        assert_eq!(duration(300), "5 minutes");
        assert_eq!(duration(3600), "1 hour");
        assert_eq!(duration(3661), "1 hour, 1 minute and 1 second");
        assert_eq!(duration(86400 * 2 + 3600 * 3), "2 days and 3 hours");
        assert_eq!(duration(93784), "1 day, 2 hours, 3 minutes and 4 seconds");
    }

    #[test]
    fn test_trim() {
        let mut input = "  hello world \t";
        trim(&mut input);
        assert_eq!(input, "hello world");

        // A non-breaking space can't make a name look like another one.
        let mut input = "Bob\u{a0}";
        trim(&mut input);
        assert_eq!(input, "Bob");
    }

    #[test]
    fn test_getword() {
        let mut input = "  foo  bar baz";
        assert_eq!(getword(&mut input, '\0'), Some("foo"));
        assert_eq!(input, "bar baz");
        let mut input = "a , b,c d";
        assert_eq!(getword(&mut input, ','), Some("a"));
        assert_eq!(getword(&mut input, ','), Some("b"));
        assert_eq!(getword(&mut input, ','), Some("c"));
        assert_eq!(getword(&mut input, ','), Some("d"));
        assert_eq!(getword(&mut input, ','), None);
        let mut input = ",foo";
        assert_eq!(getword(&mut input, ','), None);
        assert_eq!(input, "foo");
        let mut input = "var=value here";
        assert_eq!(getword(&mut input, '='), Some("var"));
        assert_eq!(input, "value here");
    }

    #[test]
    fn test_match() {
        let mut input = "/WHO  here";
        assert!(match_(&mut input, "/who", 2));
        assert_eq!(input, "here");
        let mut input = "/w";
        assert!(match_(&mut input, "/who", 2));
        assert_eq!(input, "");
        let mut input = "/";
        assert!(!match_(&mut input, "/who", 2));
        let mut input = "/whom";
        assert!(!match_(&mut input, "/who", 2));
        assert_eq!(input, "/whom");
        let mut input = "/what";
        assert!(!match_(&mut input, "/who", 2));
        let mut input = "cance";
        assert!(!match_(&mut input, "cancel", 0));
        let mut input = "cancel now";
        assert!(match_(&mut input, "cancel", 0));
        assert_eq!(input, "now");
    }
}
