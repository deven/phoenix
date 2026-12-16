// -*- Rust -*-
//
// Server handle: the state of the server as a whole.
//
// Copyright 1992-2026 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

use crate::atomic::AtomicAbortHandleOption;
use crate::login::Login;
use crate::phoenix::{SERVER, SERVER_PATH, close_log, crash, duration, error, log, quit, system_uptime, warn};
use crate::session::Session;
use crate::telnet::Telnet;
use crate::text::Text;
use crate::timestamp::Timestamp;
use crate::user::USER_MANAGER;
use parking_lot::Mutex;
use socket2::{Domain, SockAddr, Socket, Type};
use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::net::{Ipv4Addr, SocketAddrV4};
use std::os::fd::RawFd;
use std::os::unix::process::CommandExt;
use std::process::{Command, exit};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::net::{TcpListener, TcpStream};
use tokio::signal::unix::{Signal, SignalKind, signal};
use tokio::sync::Notify;
use tokio::task::AbortHandle;
use tokio::time::{Instant, sleep, sleep_until};

// Server handle.  (This is cheap to clone; all clones refer to the same server.)
#[derive(Clone, Debug)]
pub struct Server(pub Arc<ServerInner>);

// Data about the server.
#[derive(Debug)]
pub struct ServerInner {
    pub port: i32,                                      // TCP port the server listens on
    pub debug: AtomicBool,                              // Running in the foreground?
    pub listener: Mutex<Option<std::net::TcpListener>>, // Listening socket (until the server runs).
    pub connections: Mutex<BTreeMap<RawFd, Telnet>>,    // Open telnet connections, by file descriptor.
    pub ready: Notify,                                  // Notified after an event is handled.
    pub shutdown_handle: AtomicAbortHandleOption,       // Handle of shutdown or restart task, if any.
    pub restarting: AtomicBool,                         // Is the server restarting, not shutting down?
    pub server_start_time: i64,                         // time server started
    pub server_start_uptime: i64,                       // system uptime when server started
}

// Time between the final warning and the shutdown or restart.
const FINAL_WARNING_TIME: Duration = Duration::from_secs(2);

// Times remaining (in seconds) at which a scheduled shutdown or restart is announced again: 5, 3, 2 and 1 minutes, then
// 30, 10 and 5 to 1 seconds.
const COUNTDOWN: [u64; 11] = [300, 180, 120, 60, 30, 10, 5, 4, 3, 2, 1];

impl Server {
    // Listen on a port.  (This is done before the server runs, so that it can be done before the process forks to run
    // in the background.)
    pub fn listen(port: i32) -> std::net::TcpListener {
        // Backlog on socket (for listen()): the one Tokio and the standard library use.  (The C++ server used 8, which
        // a burst of connections overflows; the ones left out have to try again a second later.)
        const BACKLOG: i32 = 128;
        let mut tries = 0; // number of tries so far

        // Initialize listening socket.
        let saddr = SockAddr::from(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, port as u16));
        let socket = match Socket::new(Domain::IPV4, Type::STREAM, None) {
            Ok(socket) => socket,
            Err(e) => error(&e, format_args!("Listen::Listen(): socket()")),
        };
        if let Err(e) = socket.set_reuse_address(true) {
            error(&e, format_args!("Listen::Listen(): setsockopt()"));
        }

        // Try to bind to the port.  Try real hard.
        while let Err(e) = socket.bind(&saddr) {
            if e.kind() == ErrorKind::AddrInUse {
                if tries == 0 {
                    eprintln!("Waiting for port {port}.");
                }
                tries += 1;
                std::thread::sleep(Duration::from_secs(1));
            } else {
                error(&e, format_args!("Listen::Listen(): bind(port = {port})"));
            }
        }

        if let Err(e) = socket.listen(BACKLOG) {
            error(&e, format_args!("Listen::Listen(): listen()"));
        }

        socket.into()
    }

    // Create the server, listening on a port.
    pub fn new(port: i32, debug: bool) -> Self {
        // Mark server start with current time and system uptime if available.
        let server_start_time = Timestamp::now().time();
        let server_start_uptime = system_uptime();

        Server(Arc::new(ServerInner {
            port,
            debug: AtomicBool::new(debug),
            listener: Mutex::new(Some(Self::listen(port))),
            connections: Mutex::new(BTreeMap::new()),
            ready: Notify::new(),
            shutdown_handle: AtomicAbortHandleOption::new(None),
            restarting: AtomicBool::new(false),
            server_start_time,
            server_start_uptime,
        }))
    }

    pub fn port(&self) -> i32 {
        self.0.port
    }

    pub fn debug(&self) -> bool {
        self.0.debug.load(Ordering::Relaxed)
    }

    pub fn set_debug(&self, value: bool) {
        self.0.debug.store(value, Ordering::Relaxed);
    }

    pub fn shutdown_handle(&self) -> Option<AbortHandle> {
        self.0.shutdown_handle.snapshot()
    }

    pub fn set_shutdown_handle(&self, value: Option<AbortHandle>) {
        self.0.shutdown_handle.set(value);
    }

    pub fn take_shutdown_handle(&self) -> Option<AbortHandle> {
        self.0.shutdown_handle.swap(None)
    }

    pub fn restarting(&self) -> bool {
        self.0.restarting.load(Ordering::Relaxed)
    }

    pub fn set_restarting(&self, value: bool) {
        self.0.restarting.store(value, Ordering::Relaxed);
    }

    // Get the server start time.
    pub fn server_start_time(&self) -> i64 {
        self.0.server_start_time
    }

    // Get the system uptime when server started.  (0 if not available)
    pub fn server_start_uptime(&self) -> i64 {
        self.0.server_start_uptime
    }

    // Open a telnet connection.
    pub fn open_telnet(&self, stream: TcpStream) {
        // Send output as it is written, without waiting to fill a packet: the connection is interactive, and each
        // character typed is echoed.
        if let Err(e) = stream.set_nodelay(true) {
            warn(&e, format_args!("Server::open_telnet(): setsockopt(TCP_NODELAY)"));
        }

        // Acknowledge input at once, too.  (This has to be repeated after
        // every read; see Telnet::quick_ack().)
        Telnet::quick_ack(&stream);

        let t = Telnet::new(self, stream);
        if t.fd() == -1 {
            return;
        }
        self.0.connections.lock().insert(t.fd(), t.clone());
        t.spawn();
    }

    // A telnet connection has closed.
    pub fn closed(&self, fd: RawFd) {
        self.0.connections.lock().remove(&fd);
    }

    // Close all connections, and stop listening.
    pub async fn close_all(&self) {
        drop(self.0.listener.lock().take());

        let connections: Vec<Telnet> = self.0.connections.lock().values().cloned().collect();

        // First stop all of them sending, so that nobody is told of the others being detached.  (A connection which is
        // finished with does nothing more without the server lock, which is held here.)
        for t in &connections {
            t.finish();
        }
        for t in connections {
            t.closed().await;
        }
    }

    // Note that an event has been handled, such as I/O on a connection, so that the main loop looks at the state of the
    // server again.
    pub fn notify(&self) {
        self.0.ready.notify_one();
    }

    // Run the server: handle events until the server shuts down.
    pub async fn run(&self) -> ! {
        USER_MANAGER.spawn(); // Start the user manager's task.
        for discussion in Session::discussions() {
            discussion.spawn(); // Start the task of discussion A, which already exists.
        }

        let listener = self.0.listener.lock().take();
        let listener = match listener.map(|listener| listener.set_nonblocking(true).and_then(|()| TcpListener::from_std(listener))) {
            Some(Ok(listener)) => listener,
            Some(Err(e)) => error(&e, format_args!("Listen::Listen(): fcntl()")),
            None => crash(format_args!("Server::run(): not listening")),
        };

        // Setup signal handlers.  (Signals with a handler which is never checked are effectively ignored.)
        let _sighup = handle_signal(SignalKind::hangup());
        let _sigint = handle_signal(SignalKind::interrupt());
        let _sigpipe = handle_signal(SignalKind::pipe());
        let _sigalrm = handle_signal(SignalKind::alarm());
        let mut sigquit = handle_signal(SignalKind::quit());
        let mut sigterm = handle_signal(SignalKind::terminate());

        // Main loop.
        loop {
            {
                let _server = SERVER.lock().await;
                self.check_shutdown().await;
            }
            tokio::select! {
                result = listener.accept() => {
                    // Accept pending telnet connection.
                    if let Ok((stream, _)) = result {
                        let _server = SERVER.lock().await;
                        self.open_telnet(stream);
                    }
                }
                () = self.0.ready.notified() => {}
                _ = sigquit.recv() => {
                    let _server = SERVER.lock().await;
                    quit(self, SignalKind::quit().as_raw_value());
                }
                _ = sigterm.recv() => {
                    let _server = SERVER.lock().await;
                    quit(self, SignalKind::terminate().as_raw_value());
                }
            }
        }
    }

    // Exit if shutting down and no users are left.
    pub async fn check_shutdown(&self) {
        if Telnet::count() != 0 || !Login::logins().is_empty() || !Session::sessions().is_empty() {
            return;
        }

        if self.shutdown_handle().is_some() {
            if self.restarting() {
                log!("All connections closed, restarting.");
                self.restart_server().await;
            } else {
                log!("All connections closed, shutting down.");
                shutdown_server();
            }
        }
    }

    // Schedule a server restart, immediately if no time is given.
    pub fn schedule_restart(&self, who: Text, seconds: Option<i64>) {
        self.schedule_shutdown_or_restart(who, seconds, true);
    }

    // Schedule a server shutdown, immediately if no time is given.
    pub fn schedule_shutdown(&self, who: Text, seconds: Option<i64>) {
        self.schedule_shutdown_or_restart(who, seconds, false);
    }

    // Cancel a server shutdown or restart, return true if it was a restart.
    pub fn cancel_shutdown(&self) -> Option<bool> {
        let restarting = self.restarting();
        self.set_restarting(false);

        let handle = self.take_shutdown_handle()?;
        handle.abort();
        Some(restarting)
    }

    // Schedule a server shutdown or restart, immediately if no time is given.
    pub fn schedule_shutdown_or_restart(&self, who: Text, seconds: Option<i64>, restart: bool) {
        // Cancel any existing shutdown.
        self.cancel_shutdown();

        self.set_restarting(restart);

        // Always announce the shutdown or restart when it is requested.
        let seconds = seconds.map(|seconds| u64::try_from(seconds).unwrap_or(0));
        match seconds {
            Some(seconds) => {
                let when = duration(seconds);
                if restart {
                    log!("Restart requested by {who} in {when}.");
                } else {
                    log!("Shutdown requested by {who} in {when}.");
                }
                shutdown_warning(seconds, restart);
            }
            None => {
                if restart {
                    log!("Immediate restart requested by {who}.");
                } else {
                    log!("Immediate shutdown requested by {who}.");
                }
                final_warning(restart);
            }
        }

        let server = self.clone();
        let handle = tokio::spawn(async move {
            if let Some(seconds) = seconds {
                let deadline = Instant::now() + Duration::from_secs(seconds);

                // Count down.  (The time of the request was just announced, so it isn't announced again if it is also a
                // countdown mark.)
                for remaining in COUNTDOWN {
                    if remaining < seconds {
                        sleep_until(deadline - Duration::from_secs(remaining)).await;

                        let _server = SERVER.lock().await;
                        if !server.shutdown_scheduled() {
                            return;
                        }
                        shutdown_warning(remaining, restart);
                    }
                }

                sleep_until(deadline).await;

                let _server = SERVER.lock().await;
                if !server.shutdown_scheduled() {
                    return;
                }
                final_warning(restart);
            }

            sleep(FINAL_WARNING_TIME).await;

            let _server = SERVER.lock().await;
            if !server.shutdown_scheduled() {
                return;
            }
            server.perform_shutdown_or_restart(restart).await;
        });

        self.set_shutdown_handle(Some(handle.abort_handle()));
    }

    // Is the current task still the scheduled shutdown or restart task?
    pub fn shutdown_scheduled(&self) -> bool {
        let id = tokio::task::id();
        self.shutdown_handle().is_some_and(|handle| handle.id() == id)
    }

    // Perform a server shutdown or restart.
    pub async fn perform_shutdown_or_restart(&self, restart: bool) -> ! {
        if restart { self.restart_server().await } else { shutdown_server() }
    }

    pub async fn restart_server(&self) -> ! {
        log!("Restarting server.");
        self.close_all().await; // (The log file will be closed by exec().)

        // Restart server with the same port and debug mode.
        let port = self.port();
        let mut command = Command::new(SERVER_PATH);
        if self.debug() {
            command.arg("--debug");
        }
        command.arg("--port").arg(port.to_string());
        let err = command.exec();
        error(&err, format_args!("{SERVER_PATH}"));
    }
}

// Register a handler for a signal.
pub fn handle_signal(kind: SignalKind) -> Signal {
    match signal(kind) {
        Ok(signal) => signal,
        Err(e) => {
            let sig = kind.as_raw_value();
            error(&e, format_args!("main(): signal({sig})"))
        }
    }
}

// Warn of a scheduled shutdown or restart, with the time remaining.
pub fn shutdown_warning(remaining: u64, restart: bool) {
    let when = duration(remaining);
    if restart {
        Session::announce(&format!("\x07>>> This server will restart in {when}... <<<\n\x07"));
    } else {
        Session::announce(&format!("\x07>>> This server will shutdown in {when}... <<<\n\x07"));
    }
}

// Give the final warning of a shutdown or restart.
pub fn final_warning(restart: bool) {
    if restart {
        log!("Final restart warning.");
        Session::announce("\x07>>> Server restarting NOW!  Goodbye. <<<\n\x07");
    } else {
        log!("Final shutdown warning.");
        Session::announce("\x07>>> Server shutting down NOW!  Goodbye. <<<\n\x07");
    }
}

pub fn shutdown_server() -> ! {
    log!("Server down.");
    close_log();
    exit(0);
}

// Check if the specified TCP port number is busy.
pub fn is_port_busy(port: i32) -> bool {
    // Initialize listening socket.
    let saddr = SockAddr::from(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, port as u16));
    let Ok(socket) = Socket::new(Domain::IPV4, Type::STREAM, None) else { return false };
    if socket.set_reuse_address(true).is_err() {
        return false;
    }
    match socket.bind(&saddr) {
        Ok(()) => false,
        Err(e) => e.kind() == ErrorKind::AddrInUse,
    }
}

const fn assert_send_sync_static<T: Send + Sync + 'static>() {}
const _: () = {
    assert_send_sync_static::<Server>();
    assert_send_sync_static::<ServerInner>();
};
