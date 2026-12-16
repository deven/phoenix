// -*- Rust -*-
//
// Main program.
//
// Copyright 1992-2021 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

use crate::event::{Event, ShutdownEvent};
use crate::eventqueue::EventQueue;
use crate::fdtable::FDTABLE;
use crate::listen::Listen;
use crate::session::Session;
use crate::string::{isspace, latin1, scan_int, strerror};
use crate::timestamp::Timestamp;
use crossbeam_utils::atomic::AtomicCell;
use nix::sys::wait::{WaitStatus, wait};
use nix::unistd::{ForkResult, dup2_stderr, dup2_stdin, dup2_stdout, fork, getpid, setsid};
use parking_lot::Mutex;
use std::fmt;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, ErrorKind, Write};
use std::os::unix::fs::{DirBuilderExt, symlink};
use std::process::exit;
use std::sync::Arc;
use tokio::signal::unix::{Signal, SignalKind, signal};

// Version of the server.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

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
pub static EVENTS: EventQueue = EventQueue::new(); // Server event queue.
pub static SHUTDOWN: Mutex<Option<Arc<dyn Event>>> = Mutex::new(None); // Pointer to Shutdown event, if any.
static LOGFILE: Mutex<Option<File>> = Mutex::new(None); // log file
pub static SERVER_START_TIME: AtomicCell<i64> = AtomicCell::new(0); // time server started
pub static SERVER_START_UPTIME: AtomicCell<i32> = AtomicCell::new(0); // system uptime when server started
pub static SERVER_PORT: AtomicCell<i32> = AtomicCell::new(0); // TCP port server is listening on
pub static SERVER_DEBUG: AtomicCell<bool> = AtomicCell::new(false); // server running in debug mode?

// The C++ server is a single-threaded event loop, so each event (input or
// output on a connection, a timed event or a signal) is handled completely
// before the next one.  Events are handled by separate tasks here, possibly
// on different threads, so every task holds this lock while it handles an
// event, to keep that guarantee.
pub static SERVER: Mutex<()> = Mutex::new(());

// XXX Should logfile use non-blocking code instead?

// XXX class Log?
// Open log file.
pub fn open_log() {
    let t = Timestamp::now();

    let filename = t.localtime().format("logs/%Y%m%d-%H%M%S").to_string();
    match OpenOptions::new().append(true).create(true).open(&filename) {
        Ok(logfile) => *LOGFILE.lock() = Some(logfile),
        Err(e) => error(&e, format_args!("OpenLog(): {filename}")),
    }
    let _ = fs::remove_file("log");
    if let Err(e) = symlink(&filename, "log") {
        error(&e, format_args!("OpenLog(): log -> {filename}"));
    }
    eprintln!("Logging on \"{filename}\".");
}

// Close log file.
pub fn close_log() {
    *LOGFILE.lock() = None;
}

// XXX Use << operator instead of printf() formats?
// XXX log message
pub fn log_message(args: fmt::Arguments) {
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
pub fn warn(err: &io::Error, args: fmt::Arguments) {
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
pub fn error(err: &io::Error, args: fmt::Arguments) -> ! {
    let t = Timestamp::now();
    let date = t.date(4, 15);

    let strerror = strerror(err);
    let msg = format!("{args}: {strerror}");
    let _ = io::stderr().write_all(&latin1(&format!("\n{msg}\n")));
    if let Some(mut logfile) = LOGFILE.lock().take() {
        let _ = logfile.write_all(&latin1(&format!("[{date}] {msg}\n")));
    }
    exit(1);
}

// XXX print error message and crash
pub fn crash(args: fmt::Arguments) -> ! {
    let t = Timestamp::now();
    let date = t.date(4, 15);

    let msg = args.to_string();
    let _ = io::stderr().write_all(&latin1(&format!("\n{msg}\n")));
    if let Some(mut logfile) = LOGFILE.lock().take() {
        let _ = logfile.write_all(&latin1(&format!("[{date}] {msg}\n")));
    }
    std::process::abort();
}

// received SIGQUIT or SIGTERM
pub fn quit(sig: i32) {
    if SHUTDOWN.lock().is_some() {
        log!("Additional shutdown signal {sig} received.");
    } else {
        let signal = format!("signal {sig}");
        let event: Arc<dyn Event> = ShutdownEvent::new(&signal, 5);
        *SHUTDOWN.lock() = Some(event.clone());
        EVENTS.enqueue(event);
    }
}

// Get system uptime, if available.
pub fn system_uptime() -> i32 {
    fs::read_to_string("/proc/uptime").ok().and_then(|uptime| scan_int(&uptime)).unwrap_or(0)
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
        *input = input.strip_prefix(separator).unwrap_or(input);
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

// Register a handler for a signal.
fn handle_signal(kind: SignalKind) -> Signal {
    match signal(kind) {
        Ok(signal) => signal,
        Err(e) => {
            let sig = kind.as_raw_value();
            error(&e, format_args!("main(): signal({sig})"))
        }
    }
}

// Run the server: handle events until the server shuts down.
pub fn run() -> ! {
    let runtime = match tokio::runtime::Builder::new_multi_thread().enable_all().build() {
        Ok(runtime) => runtime,
        Err(e) => error(&e, format_args!("main(): tokio runtime")),
    };

    runtime.block_on(async {
        // Setup signal handlers.  (Signals with a handler which is never
        // checked are effectively ignored.)
        let _sighup = handle_signal(SignalKind::hangup());
        let _sigint = handle_signal(SignalKind::interrupt());
        let _sigpipe = handle_signal(SignalKind::pipe());
        let _sigalrm = handle_signal(SignalKind::alarm());
        let mut sigquit = handle_signal(SignalKind::quit());
        let mut sigterm = handle_signal(SignalKind::terminate());

        // Main loop.
        loop {
            let timeout = {
                let _server = SERVER.lock();
                Session::check_shutdown();
                EVENTS.execute()
            };
            tokio::select! {
                () = FDTABLE.select(timeout) => {}
                _ = sigquit.recv() => {
                    let _server = SERVER.lock();
                    quit(SignalKind::quit().as_raw_value());
                }
                _ = sigterm.recv() => {
                    let _server = SERVER.lock();
                    quit(SignalKind::terminate().as_raw_value());
                }
            }
        }
    })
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

    // Save port and debug mode for restarting server.
    SERVER_PORT.store(port);
    SERVER_DEBUG.store(debug);

    // If --cron option was given, check if the listening port is busy.
    if cron && Listen::port_busy(port) {
        exit(0);
    }

    // Mark server start with current time and system uptime if available.
    SERVER_START_TIME.store(Timestamp::now().time());
    SERVER_START_UPTIME.store(system_uptime());

    // Change to LIBDIR (create if necessary).
    if let Err(e) = std::env::set_current_dir(LIBDIR) {
        if e.kind() == ErrorKind::NotFound
            && let Err(e) = DirBuilder::new().mode(0o700).create(LIBDIR)
        {
            error(&e, format_args!("mkdir(\"{LIBDIR}\", 0700)"));
        }
        if let Err(e) = std::env::set_current_dir(LIBDIR) {
            error(&e, format_args!("chdir(\"{LIBDIR}\")"));
        }
    }

    // Create logs subdirectory (ignore errors since it may exist), open log.
    let _ = DirBuilder::new().mode(0o700).create("logs"); // ignore errors
    open_log();

    // Open listening port.
    Listen::open(port);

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
                    // Redirect the standard file descriptors to /dev/null, instead
                    // of closing them like the C++ code, so they can't be reused.
                    if let Ok(null) = OpenOptions::new().read(true).write(true).open("/dev/null") {
                        let _ = dup2_stdin(&null);
                        let _ = dup2_stdout(&null);
                        let _ = dup2_stderr(&null);
                    }
                    let pid = getpid();
                    log!("Started Phoenix server, version {VERSION}.");
                    log!("Listening for connections on TCP port {port}. (pid {pid})");
                }
                Err(e) => error(&e.into(), format_args!("main(): fork()")),
                Ok(ForkResult::Parent { child }) => {
                    eprint!("Started Phoenix server, version {VERSION}.\nListening for connections on TCP port {port}. (pid {child})\n");
                    exit(0);
                }
            },
            Err(e) => error(&e.into(), format_args!("main(): fork()")),
            Ok(ForkResult::Parent { .. }) => {
                let status = wait();
                exit(i32::from(!matches!(status, Ok(WaitStatus::Exited(_, 0)))));
            }
        }
    }

    run();
}

#[cfg(test)]
mod tests {
    use super::*;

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
