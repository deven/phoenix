// -*- Rust -*-
//
// Main program.
//
// Copyright 1992-2026 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

use crate::VERSION;
use crate::error::PhoenixError;
use crate::format_text;
use crate::server::{Server, is_port_busy};
use crate::session::Session;
use crate::string::{isspace, latin1, scan_int, strerror};
use crate::timestamp::Timestamp;
use nix::sys::wait::{WaitStatus, wait};
use nix::unistd::{ForkResult, dup2_stderr, dup2_stdin, dup2_stdout, fork, getpid, setsid};
use parking_lot::Mutex;
use std::error::Error;
use std::fmt;
use std::fs::{self, DirBuilder, File, OpenOptions, TryLockError};
use std::io::{self, ErrorKind, Write};
use std::os::unix::fs::{DirBuilderExt, symlink};
use std::process::exit;

// TCP port number to listen on.  (TELNET protocol default is 23.)
pub const PORT: i32 = match option_env!("PHOENIX_PORT") {
    Some(port) => parse_port(port),
    None => 9999,
};

// Directory the server runs in.
pub const LIBDIR: &str = match option_env!("PHOENIX_LIBDIR") {
    Some(libdir) => libdir,
    None => "/usr/local/lib/phoenix",
};

// Path of the server executable, for restarting.
pub const SERVER_PATH: &str = match option_env!("PHOENIX_SERVER_PATH") {
    Some(server_path) => server_path,
    None => "/usr/local/sbin/phoenixd",
};

// Parse the port number configured at build time.
const fn parse_port(port: &str) -> i32 {
    let port = port.as_bytes();
    let mut value = 0;
    let mut i = 0;
    while i < port.len() {
        assert!(port[i].is_ascii_digit(), "PHOENIX_PORT must be a number");
        value = value * 10 + (port[i] - b'0') as i32;
        i += 1;
    }
    value
}

// Global variables.
static LOGFILE: Mutex<Option<File>> = Mutex::new(None); // log file

// Error which keeps the server from starting.
#[derive(Debug)]
pub enum StartupError {
    OpenLog(String, io::Error), // the log file can't be opened
    LinkLog(String, io::Error), // the link to the log file can't be made
    CreateDirectory(io::Error), // LIBDIR can't be created
    ChangeDirectory(io::Error), // LIBDIR can't be entered
    Lock(String, io::Error),    // the lock file can't be opened or locked
    Fork(io::Error),            // no process to run in the background
    Runtime(io::Error),         // Tokio can't start
}

impl Error for StartupError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::OpenLog(_, err)
            | Self::LinkLog(_, err)
            | Self::CreateDirectory(err)
            | Self::ChangeDirectory(err)
            | Self::Lock(_, err)
            | Self::Fork(err)
            | Self::Runtime(err) => Some(err),
        }
    }
}

impl fmt::Display for StartupError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (what, err) = match self {
            Self::OpenLog(filename, err) => (format!("OpenLog(): {filename}"), err),
            Self::LinkLog(filename, err) => (format!("OpenLog(): log -> {filename}"), err),
            Self::CreateDirectory(err) => (format!("mkdir(\"{LIBDIR}\", 0700)"), err),
            Self::ChangeDirectory(err) => (format!("chdir(\"{LIBDIR}\")"), err),
            Self::Lock(filename, err) => (format!("lock(\"{filename}\")"), err),
            Self::Fork(err) => (String::from("main(): fork()"), err),
            Self::Runtime(err) => (String::from("main(): tokio runtime"), err),
        };
        let strerror = strerror(err);
        write!(f, "{what}: {strerror}")
    }
}

// XXX Should logfile use non-blocking code instead?

// XXX class Log?
// Open log file.
pub fn open_log() -> Result<(), StartupError> {
    let t = Timestamp::now();

    let filename = t.localtime().format("logs/%Y%m%d-%H%M%S").to_string();
    match OpenOptions::new().append(true).create(true).open(&filename) {
        Ok(logfile) => *LOGFILE.lock() = Some(logfile),
        Err(e) => return Err(StartupError::OpenLog(filename, e)),
    }
    let _ = fs::remove_file("log");
    if let Err(e) = symlink(&filename, "log") {
        return Err(StartupError::LinkLog(filename, e));
    }
    eprintln!("Logging on \"{filename}\".");
    Ok(())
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
            eprintln!("Waiting for the running server to exit.");
            file.lock().map_err(error)?;
            Ok(Some(file))
        }
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(e)) => Err(error(e)),
    }
}

// Close log file.
pub fn close_log() {
    *LOGFILE.lock() = None;
}

// XXX Use << operator instead of printf() formats?
// XXX log message
pub fn log_message(args: fmt::Arguments<'_>) {
    let t = Timestamp::now();
    let date = t.date(4, 15);

    if let Some(logfile) = LOGFILE.lock().as_mut() {
        let _ = logfile.write_all(&latin1(&format!("[{date}] {args}\n")));
    }
}

// Log a formatted message.
macro_rules! log {
    ($($arg:tt)*) => {
        $crate::phoenix::log_message(format_args!($($arg)*))
    };
}
pub(crate) use log;

// XXX print error message
pub fn warn(err: &io::Error, args: fmt::Arguments<'_>) {
    let t = Timestamp::now();
    let date = t.date(4, 15);

    let strerror = strerror(err);
    let msg = format!("{args}: {strerror}");
    let _ = io::stderr().write_all(&latin1(&format!("\n{msg}\n")));
    if let Some(logfile) = LOGFILE.lock().as_mut() {
        let _ = logfile.write_all(&latin1(&format!("[{date}] {msg}\n")));
    }
}

// XXX print error message and exit
pub fn error(err: &PhoenixError) -> ! {
    let t = Timestamp::now();
    let date = t.date(4, 15);

    let msg = err.to_string();
    let _ = io::stderr().write_all(&latin1(&format!("\n{msg}\n")));
    if let Some(mut logfile) = LOGFILE.lock().take() {
        let _ = logfile.write_all(&latin1(&format!("[{date}] {msg}\n")));
    }
    exit(1);
}

// XXX print error message and crash
pub fn crash(args: fmt::Arguments<'_>) -> ! {
    let t = Timestamp::now();
    let date = t.date(4, 15);

    let msg = args.to_string();
    let _ = io::stderr().write_all(&latin1(&format!("\n{msg}\n")));
    if let Some(mut logfile) = LOGFILE.lock().take() {
        let _ = logfile.write_all(&latin1(&format!("[{date}] {msg}\n")));
    }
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
pub fn quit(server: &Server, sig: i32) {
    if server.shutdown_handle().is_some() {
        log!("Additional shutdown signal {sig} received.");
    } else {
        let signal = format_text!("signal {sig}");
        server.schedule_shutdown(signal, Some(5));
    }
}

// Get system uptime, if available.
pub fn system_uptime() -> i64 {
    fs::read_to_string("/proc/uptime").ok().and_then(|uptime| scan_int(&uptime)).map_or(0, i64::from)
}

pub fn trim(input: &mut &str) {
    *input = input.trim_start_matches(isspace).trim_end_matches(isspace);
}

pub fn getword<'a>(input: &mut &'a str, separator: char) -> Option<&'a str> {
    *input = input.trim_start_matches(isspace);
    let p = &input[..input.find(|c| isspace(c) || c == separator).unwrap_or(input.len())];
    *input = &input[p.len()..];
    if !input.is_empty() {
        *input = input.trim_start_matches(isspace);
        *input = input.trim_prefix(separator);
        *input = input.trim_start_matches(isspace);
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
            Some(c) if !isspace(c) => {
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
    if (p.starts_with(|c| !isspace(c)) && q.as_str().is_empty()) || i < min {
        return false;
    }
    *input = p.trim_start_matches(isspace);
    true
}

// Run the server: handle events until the server shuts down.  (This only returns if there is an error.)
pub fn run(server: &Server) -> Result<(), PhoenixError> {
    let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build().map_err(StartupError::Runtime)?;

    let result = runtime.block_on(server.run());
    runtime.shutdown_background(); // (Don't wait for anything which is still being done.)
    Ok(result?)
}

// Print usage message.
fn usage(mut out: impl Write, program: &str) {
    let _ = writeln!(out, "Usage: {program} [--cron] [--debug] [--port {PORT}]");
}

// main program
pub fn main() {
    let argv: Vec<String> = std::env::args_os().map(|arg| arg.to_string_lossy().into_owned()).collect();
    let program = argv.first().map(String::as_str).unwrap_or("phoenixd");
    let mut port = 0; // TCP port to use
    let mut opts = true; // option parsing flag
    let mut cron = false; // --cron option
    let mut debug = false; // --debug option

    // Check for command-line options.
    let mut arg = 1; // current argument
    while arg < argv.len() {
        if opts && argv[arg] == "--" {
            opts = false;
        } else if opts && argv[arg] == "--help" {
            usage(io::stdout(), program);
            exit(0);
        } else if opts && argv[arg] == "--version" {
            println!("Phoenix {VERSION} (Rust version)");
            exit(0);
        } else if opts && argv[arg] == "--cron" {
            cron = true;
        } else if opts && argv[arg] == "--debug" {
            debug = true;
        } else if opts && argv[arg] == "--port" {
            arg += 1;
            if arg < argv.len() {
                let value = &argv[arg];
                match value.trim_start_matches(isspace).parse::<i64>() {
                    Ok(num) if (1..=65535).contains(&num) => port = num as i32,
                    _ => {
                        eprintln!("{program}: invalid port number \"{value}\"");
                        exit(1);
                    }
                }
            } else {
                usage(io::stderr(), program);
                exit(1);
            }
        } else {
            usage(io::stderr(), program);
            exit(1);
        }
        arg += 1;
    }

    // Use configured default port if not specified.
    if port == 0 {
        port = PORT;
    }

    if let Err(e) = start(port, debug, cron) {
        error(&e);
    }
}

// Start the server, in the background unless debugging, and run it.  If started by cron, do nothing if there is a server
// running already.
pub fn start(port: i32, debug: bool, cron: bool) -> Result<(), PhoenixError> {
    // Change to LIBDIR (create if necessary).
    if let Err(e) = std::env::set_current_dir(LIBDIR) {
        if e.kind() == ErrorKind::NotFound
            && let Err(e) = DirBuilder::new().mode(0o700).create(LIBDIR)
        {
            return Err(StartupError::CreateDirectory(e).into());
        }
        std::env::set_current_dir(LIBDIR).map_err(StartupError::ChangeDirectory)?;
    }

    // Only one server can run on a port.  Binding to the port isn't enough to make sure of that, since there are cases where
    // the system lets two servers do so, e.g. while neither is listening yet.
    let Some(_lock) = lock_server(&format!("phoenixd-{port}.lock"), !cron)? else { return Ok(()) };

    // The port can also be used by something which doesn't have this lock.  Don't wait for it if started by cron, or there
    // would be one more server waiting each time.
    if cron && is_port_busy(port) {
        return Ok(());
    }

    // Create logs subdirectory (ignore errors since it may exist), open log.
    let _ = DirBuilder::new().mode(0o700).create("logs"); // ignore errors
    open_log()?;

    // Create discussion A, so that it exists before anyone signs on.
    Session::ensure_discussion_a();

    // Open listening port.
    let server = Server::new(port, debug)?;

    // Fork subprocess and exit parent.
    if debug {
        let pid = getpid();
        log!("Started Phoenix server, version {VERSION}.");
        log!("Listening for connections on TCP port {port}. (pid {pid})");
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
                    log!("Started Phoenix server, version {VERSION}.");
                    log!("Listening for connections on TCP port {port}. (pid {pid})");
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
        assert_eq!(err.to_string(), "lock(\"/nonexistent/lock\"): No such file or directory");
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
