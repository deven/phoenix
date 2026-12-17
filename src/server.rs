// -*- Rust -*-
//
// Server handle: the state of the server as a whole.
//
// Copyright 1992-2026 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

use crate::atomic::{AtomicAbortHandleOption, AtomicInstantOption};
use crate::config::{Config, ConfigError};
use crate::connection::{Connection, ConnectionMsg};
use crate::directory::Directory;
use crate::discussion::Discussion;
use crate::inherit::pass_on;
use crate::logging::{close_log, set_filter};
use crate::login::Login;
use crate::phoenix::{SERVER_PATH, crash, duration, quit, system_uptime};
use crate::session::{DEFAULTS, Session};
use crate::string::strerror;
use crate::telnet::Telnet;
use crate::text::Text;
use crate::timestamp::Timestamp;
use crate::user::USER_MANAGER;
use arc_swap::ArcSwap;
use async_backtrace::{frame, framed};
use parking_lot::Mutex;
use socket2::{Domain, Socket, Type};
use std::collections::BTreeMap;
use std::error::Error;
use std::fmt;
use std::fs::File;
use std::io::{self, ErrorKind};
use std::net::SocketAddr;
use std::os::unix::process::CommandExt;
use std::process::{Command, exit};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::net::{TcpListener, TcpStream};
use tokio::signal::unix::{Signal, SignalKind, signal};
use tokio::sync::{Notify, mpsc, oneshot};
use tokio::task::AbortHandle;
use tokio::time::{Instant, sleep, sleep_until};
use tracing::{info, instrument, warn};

// Server handle.  (This is cheap to clone; all clones refer to the same server.)
#[derive(Clone, Debug)]
pub struct Server(pub Arc<ServerInner>);

// Messages to the server, which is the only one to change the lists of logins, of sessions and of discussions, and so to
// decide who gets a name.  (Sessions and discussions share their names: a name can only be used for one of either.)
#[derive(Debug)]
pub enum ServerMsg {
    LoginClosed(Login),                                                     // a login is finished
    Enter(Session, oneshot::Sender<bool>),                                  // add a session, unless its name is in use
    Exit(Session, oneshot::Sender<()>),                                     // remove a session
    Rename(Session, Text, oneshot::Sender<bool>),                           // change the name of a session, unless it is in use
    CreateDiscussion(Creation, oneshot::Sender<Option<Discussion>>),        // add a discussion, unless its name is in use
    DestroyDiscussion(Discussion, oneshot::Sender<()>),                     // remove a discussion
    EnsureDiscussionA(oneshot::Sender<()>),                                 // make sure discussion A exists
    Set(String, String, oneshot::Sender<Result<Arc<Config>, ConfigError>>), // change a setting, and reply with the settings before
    Failed(ServerError),                                                    // the server can't go on
}

// Error which stops the server.
#[derive(Debug)]
pub enum ServerError {
    Socket(io::Error),           // no listening socket
    ReuseAddress(io::Error),     // the address can't be marked for reuse
    Bind(SocketAddr, io::Error), // the port can't be used, other than by being busy
    OnlyV6(io::Error),           // the address can't be used for both IPv4 and IPv6
    Listen(io::Error),           // the socket can't listen
    Nonblocking(io::Error),      // the socket can't be given to Tokio
    Signal(i32, io::Error),      // a signal can't be handled
    Restart(io::Error),          // the server executable can't be run
}

impl Error for ServerError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Socket(err)
            | Self::ReuseAddress(err)
            | Self::Bind(_, err)
            | Self::Listen(err)
            | Self::OnlyV6(err)
            | Self::Nonblocking(err)
            | Self::Signal(_, err)
            | Self::Restart(err) => Some(err),
        }
    }
}

impl fmt::Display for ServerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (what, err) = match self {
            Self::Socket(err) => (String::from("Listen::Listen(): socket()"), err),
            Self::ReuseAddress(err) => (String::from("Listen::Listen(): setsockopt()"), err),
            Self::Bind(addr, err) => (format!("Listen::Listen(): bind({addr})"), err),
            Self::OnlyV6(err) => (String::from("Listen::Listen(): setsockopt(IPV6_V6ONLY)"), err),
            Self::Listen(err) => (String::from("Listen::Listen(): listen()"), err),
            Self::Nonblocking(err) => (String::from("Listen::Listen(): fcntl()"), err),
            Self::Signal(sig, err) => (format!("main(): signal({sig})"), err),
            Self::Restart(err) => (String::from(SERVER_PATH), err),
        };
        let strerror = strerror(err);
        write!(f, "{what}: {strerror}")
    }
}

// Discussion to be created.
#[derive(Debug)]
pub struct Creation {
    pub creator: Session, // session which creates the discussion
    pub name: String,     // name of the discussion
    pub title: String,    // title of the discussion
    pub public: bool,     // public discussion?
}

// Data about the server.
#[derive(Debug)]
pub struct ServerInner {
    pub config: ArcSwap<Config>,                               // configuration of the server
    pub listener: std::net::TcpListener,                       // Listening socket.
    pub lock: Option<File>,                                    // Lock file, which is locked while this server runs.
    pub stopping: AtomicBool,                                  // No more connections to be accepted?
    pub connections: Mutex<BTreeMap<usize, Connection>>,       // Open connections, by number.
    pub ready: Notify,                                         // Notified after an event is handled.
    pub tx: mpsc::UnboundedSender<ServerMsg>,                  // mailbox of the server
    pub rx: Mutex<Option<mpsc::UnboundedReceiver<ServerMsg>>>, // receiver for the mailbox, until the server runs
    pub shutdown_handle: AtomicAbortHandleOption,              // Handle of shutdown or restart task, if any.
    pub shutdown_time: AtomicInstantOption,                    // When is the shutdown or restart due?
    pub restarting: AtomicBool,                                // Is the server restarting, not shutting down?
    pub server_start_time: i64,                                // time server started
    pub server_start_uptime: i64,                              // system uptime when server started
}

// Time to wait before accepting connections again, after an error.
const ACCEPT_RETRY_TIME: Duration = Duration::from_secs(1);

// Time between the final warning and the shutdown or restart.
const FINAL_WARNING_TIME: Duration = Duration::from_secs(2);

// Times remaining (in seconds) at which a scheduled shutdown or restart is announced again: 5, 3, 2 and 1 minutes, then
// 30, 10 and 5 to 1 seconds.
const COUNTDOWN: [u64; 11] = [300, 180, 120, 60, 30, 10, 5, 4, 3, 2, 1];

impl Server {
    // Make a socket for listening on an address.
    fn socket(addr: SocketAddr) -> Result<Socket, ServerError> {
        let socket = Socket::new(Domain::for_address(addr), Type::STREAM, None).map_err(ServerError::Socket)?;
        if addr.is_ipv6() {
            // The IPv6 address for all addresses is for IPv4 too, whatever the default of the system is.
            socket.set_only_v6(false).map_err(ServerError::OnlyV6)?;
        }
        socket.set_reuse_address(true).map_err(ServerError::ReuseAddress)?;
        Ok(socket)
    }

    // Listen on an address and port.  (This is done before the server runs, so that it can be done before the process forks to
    // run in the background.)
    pub fn listen(addr: SocketAddr) -> Result<std::net::TcpListener, ServerError> {
        // Backlog on socket (for listen()): the one Tokio and the standard library use.  (The C++ server used 8, which
        // a burst of connections overflows; the ones left out have to try again a second later.)
        const BACKLOG: i32 = 128;
        let mut tries = 0; // number of tries so far

        // Try to bind to the port.  Try real hard.
        let socket = Self::socket(addr)?;
        while let Err(e) = socket.bind(&addr.into()) {
            if e.kind() == ErrorKind::AddrInUse {
                if tries == 0 {
                    let port = addr.port();
                    info!("Waiting for port {port}.");
                    eprintln!("Waiting for port {port}.");
                }
                tries += 1;
                std::thread::sleep(Duration::from_secs(1));
            } else {
                return Err(ServerError::Bind(addr, e));
            }
        }

        socket.listen(BACKLOG).map_err(ServerError::Listen)?;

        Ok(socket.into())
    }

    // Create the server, listening on its port.
    pub fn new(config: Config) -> Result<Self, ServerError> {
        let listener = Self::listen(config.telnet_addr())?;
        Ok(Self::with_files(config, listener, None))
    }

    // Create the server, with its listening socket and its lock file.
    pub fn with_files(config: Config, listener: std::net::TcpListener, lock: Option<File>) -> Self {
        // Mark server start with current time and system uptime if available.
        let server_start_time = Timestamp::now().time();
        let server_start_uptime = system_uptime();

        // Set the defaults for system variables.
        DEFAULTS.insert(String::from("time_format"), String::from(config.time_format.as_str()));

        let (tx, rx) = mpsc::unbounded_channel();
        Server(Arc::new(ServerInner {
            listener,
            lock,
            stopping: AtomicBool::new(false),
            config: ArcSwap::from_pointee(config),
            connections: Mutex::new(BTreeMap::new()),
            ready: Notify::new(),
            tx,
            rx: Mutex::new(Some(rx)),
            shutdown_handle: AtomicAbortHandleOption::new(None),
            shutdown_time: AtomicInstantOption::new(None),
            restarting: AtomicBool::new(false),
            server_start_time,
            server_start_uptime,
        }))
    }

    pub fn config(&self) -> Arc<Config> {
        self.0.config.load_full()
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

    pub fn shutdown_time(&self) -> Option<Instant> {
        self.0.shutdown_time.snapshot()
    }

    pub fn set_shutdown_time(&self, value: Option<Instant>) {
        self.0.shutdown_time.set(value);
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
            let strerror = strerror(&e);
            warn!("Server::open_telnet(): setsockopt(TCP_NODELAY): {strerror}");
        }

        // Acknowledge input at once, too.  (This has to be repeated after
        // every read; see Telnet::quick_ack().)
        Telnet::quick_ack(&stream);

        // (The connection can't remove itself from the list before it is in it.)
        let mut connections = self.0.connections.lock();
        let connection = Connection::telnet(self, stream);
        connections.insert(connection.id(), connection);
    }

    // A connection has closed.
    pub fn closed(&self, conn: usize) {
        self.0.connections.lock().remove(&conn);
    }

    // Get the number of open connections.
    pub fn connection_count(&self) -> usize {
        self.0.connections.lock().len()
    }

    // Close all connections, and accept no more.  (Clients which connect now have to wait for the next server, if any.)
    #[instrument(level = "debug", skip_all)]
    #[framed]
    pub async fn close_all(&self) {
        self.0.stopping.store(true, Ordering::Relaxed);
        self.notify(); // (The server may be waiting for a connection.)

        let connections: Vec<Connection> = self.0.connections.lock().values().cloned().collect();

        // First stop all of them sending, so that nobody is told of the others being detached.
        for connection in &connections {
            connection.finish();
        }

        // Their own tasks close them, and their sessions detach from them, which only takes a moment.
        for connection in &connections {
            connection.send(ConnectionMsg::TimedOut);
        }
        let deadline = Instant::now() + Duration::from_secs(1);
        while (self.connection_count() != 0 || Session::sessions().iter().any(|session| session.editor().is_some())) && Instant::now() < deadline {
            sleep(Duration::from_millis(1)).await;
        }
    }

    // Note that an event has been handled, such as I/O on a connection, so that the main loop looks at the state of the
    // server again.
    pub fn notify(&self) {
        self.0.ready.notify_one();
    }

    // A login is finished.
    pub fn login_closed(&self, login: &Login) {
        let _ = self.0.tx.send(ServerMsg::LoginClosed(login.clone()));
    }

    // Add a session to the list of signed-on sessions, unless its name is already in use.
    #[instrument(level = "debug", skip_all)]
    #[framed]
    pub async fn enter(&self, session: &Session) -> bool {
        self.request(|reply| ServerMsg::Enter(session.clone(), reply)).await.unwrap_or(false)
    }

    // Remove a session from the list of signed-on sessions, which gives up its name.
    #[instrument(level = "debug", skip_all)]
    #[framed]
    pub async fn exit(&self, session: &Session) {
        let _ = self.request(|reply| ServerMsg::Exit(session.clone(), reply)).await;
    }

    // Change the name of a session, unless the new name is already in use by another session or by a discussion.
    #[instrument(level = "debug", skip_all)]
    #[framed]
    pub async fn rename(&self, session: &Session, name: &str) -> bool {
        self.request(|reply| ServerMsg::Rename(session.clone(), Text::new(name), reply)).await.unwrap_or(false)
    }

    // Create a discussion, unless its name is already in use.
    #[instrument(level = "debug", skip_all, fields(public = public))]
    #[framed]
    pub async fn create_discussion(&self, creator: &Session, name: &str, title: &str, public: bool) -> Option<Discussion> {
        let creation = Creation { creator: creator.clone(), name: name.to_string(), title: title.to_string(), public };
        self.request(|reply| ServerMsg::CreateDiscussion(creation, reply)).await.flatten()
    }

    // Remove a discussion which has been destroyed from the list, which gives up its name.
    #[instrument(level = "debug", skip_all, fields(discussion = %discussion.name()))]
    #[framed]
    pub async fn destroy_discussion(&self, discussion: &Discussion) {
        let _ = self.request(|reply| ServerMsg::DestroyDiscussion(discussion.clone(), reply)).await;
    }

    // Make sure discussion A exists.
    #[framed]
    pub async fn ensure_discussion_a(&self) {
        let _ = self.request(ServerMsg::EnsureDiscussionA).await;
    }

    // Change a setting, until the server is restarted.  Returns the settings there were before.
    #[instrument(level = "debug", skip_all)]
    #[framed]
    pub async fn set(&self, name: &str, value: &str) -> Option<Result<Arc<Config>, ConfigError>> {
        self.request(|reply| ServerMsg::Set(name.to_string(), value.to_string(), reply)).await
    }

    // Send a request to the server's task, and wait for the reply.
    #[framed]
    async fn request<T>(&self, msg: impl FnOnce(oneshot::Sender<T>) -> ServerMsg) -> Option<T> {
        let (reply, answer) = oneshot::channel();
        let _ = self.0.tx.send(msg(reply));
        answer.await.ok()
    }

    // Act on a message.  (This is only done by the server's own task, so nothing can come between finding that a name is
    // free and using it.)
    fn handle(&self, msg: ServerMsg) -> Result<(), ServerError> {
        match msg {
            ServerMsg::LoginClosed(login) => Login::remove(&login),
            ServerMsg::Enter(session, reply) => {
                let _ = reply.send(Directory::add_session(&session));
            }
            ServerMsg::Exit(session, reply) => {
                Directory::remove_session(&session);
                let _ = reply.send(());
            }
            ServerMsg::Rename(session, name, reply) => {
                let free = Directory::rename_session(&session, &name);
                if free {
                    session.set_name_and_blurb(&name, session.blurb());
                }
                let _ = reply.send(free);
            }
            ServerMsg::CreateDiscussion(creation, reply) => {
                let Creation { creator, name, title, public } = creation;
                let discussion = Discussion::new(Some(&creator), &name, &title, public);
                let discussion = Directory::add_discussion(&discussion).then_some(discussion);
                if let Some(discussion) = &discussion {
                    discussion.spawn();
                }
                let _ = reply.send(discussion);
            }
            ServerMsg::DestroyDiscussion(discussion, reply) => {
                Directory::remove_discussion(&discussion);
                let _ = reply.send(());
            }
            ServerMsg::EnsureDiscussionA(reply) => {
                Session::ensure_discussion_a();
                let _ = reply.send(());
            }
            ServerMsg::Set(name, value, reply) => {
                let _ = reply.send(self.change_setting(&name, &value));
            }
            ServerMsg::Failed(err) => return Err(err),
        }
        Ok(())
    }

    // Change a setting, and everything which depends on it.  (Most settings are looked at when they are needed.)
    fn change_setting(&self, name: &str, value: &str) -> Result<Arc<Config>, ConfigError> {
        let before = self.config();
        let mut config = (*before).clone();
        config.set(name, value)?;
        if config.log != before.log {
            set_filter(config.log_filter()?);
        }
        if config.time_format != before.time_format {
            DEFAULTS.insert(String::from("time_format"), String::from(config.time_format.as_str()));
        }
        if config.enable_guests != before.enable_guests {
            USER_MANAGER.set_guests(config.enable_guests);
        }
        self.0.config.store(Arc::new(config));
        Ok(before)
    }

    // Run the server: handle events until the server shuts down.  (This only returns if there is an error.)
    //
    // (Sessions wait for the server to answer them, so this never waits for a session.)
    #[framed]
    pub async fn run(&self) -> Result<(), ServerError> {
        USER_MANAGER.spawn(self.config().enable_guests); // Start the user manager's task.
        for discussion in Session::discussions().iter() {
            discussion.spawn(); // Start the task of discussion A, which already exists.
        }

        let Some(mut rx) = self.0.rx.lock().take() else { crash(format_args!("Server::run(): already running")) };

        // (The socket stays open in the server too, to be passed on if it is restarted.)
        let listener = self.0.listener.try_clone().map_err(ServerError::Nonblocking)?;
        let listener = listener.set_nonblocking(true).and_then(|()| TcpListener::from_std(listener)).map_err(ServerError::Nonblocking)?;

        // Setup signal handlers.  (Signals with a handler which is never checked are effectively ignored.)
        let _sighup = handle_signal(SignalKind::hangup())?;
        let _sigint = handle_signal(SignalKind::interrupt())?;
        let _sigpipe = handle_signal(SignalKind::pipe())?;
        let _sigalrm = handle_signal(SignalKind::alarm())?;
        let mut sigquit = handle_signal(SignalKind::quit())?;
        let mut sigterm = handle_signal(SignalKind::terminate())?;

        let mut accept_error = None; // error from accepting the last connection, if any
        let mut accept_at = None; // when to accept connections again, after an error

        // Main loop.
        loop {
            self.check_shutdown().await?;
            tokio::select! {
                result = listener.accept(), if accept_at.is_none() && !self.0.stopping.load(Ordering::Relaxed) => match result {
                    // Accept pending telnet connection.
                    Ok((stream, _)) => {
                        accept_error = None;
                        self.open_telnet(stream);
                    }

                    // The client has gone already.
                    Err(e) if matches!(e.kind(), ErrorKind::ConnectionAborted | ErrorKind::ConnectionReset | ErrorKind::Interrupted) => {}

                    // The connection is still pending, so trying again at once would fail again at once, e.g. when there
                    // are too many open files.  Wait a while first, and only report the error once.
                    Err(e) => {
                        if accept_error != Some(e.raw_os_error()) {
                            let strerror = strerror(&e);
                            warn!("Server::run(): accept(): {strerror}");
                            accept_error = Some(e.raw_os_error());
                        }
                        accept_at = Some(Instant::now() + ACCEPT_RETRY_TIME);
                    }
                },
                () = sleep_until(accept_at.unwrap_or_else(Instant::now)), if accept_at.is_some() => accept_at = None,
                Some(msg) = rx.recv() => self.handle(msg)?,
                () = self.0.ready.notified() => {}
                _ = sigquit.recv() => self.signal(SignalKind::quit()),
                _ = sigterm.recv() => self.signal(SignalKind::terminate()),
            }
        }
    }

    // Handle a signal to shut down, as an event of its own.
    fn signal(&self, kind: SignalKind) {
        let server = self.clone();
        tokio::spawn(async move {
            quit(&server, kind.as_raw_value());
        });
    }

    // Exit if shutting down and no users are left.
    #[framed]
    pub async fn check_shutdown(&self) -> Result<(), ServerError> {
        if self.connection_count() != 0 || !Login::logins().is_empty() || !Session::sessions().is_empty() {
            return Ok(());
        }

        if self.shutdown_handle().is_some() {
            if self.restarting() {
                info!("All connections closed, restarting.");
                return Err(self.restart_server().await);
            } else {
                info!("All connections closed, shutting down.");
                shutdown_server();
            }
        }
        Ok(())
    }

    // Schedule a server restart, immediately if no time is given.
    pub fn schedule_restart(&self, who: Text, seconds: Option<i64>) {
        self.schedule_shutdown_or_restart(who, seconds, true);
    }

    // Schedule a server shutdown, immediately if no time is given.
    pub fn schedule_shutdown(&self, who: Text, seconds: Option<i64>) {
        self.schedule_shutdown_or_restart(who, seconds, false);
    }

    // Is a shutdown already scheduled which is due in the given number of seconds, or earlier?  (A restart isn't a shutdown.)
    pub fn shutdown_due_within(&self, seconds: u64) -> bool {
        !self.restarting() && self.shutdown_time().is_some_and(|time| time <= Instant::now() + Duration::from_secs(seconds))
    }

    // Cancel a server shutdown or restart, return true if it was a restart.
    #[instrument(level = "debug", skip_all)]
    pub fn cancel_shutdown(&self) -> Option<bool> {
        let restarting = self.restarting();
        self.set_restarting(false);
        self.set_shutdown_time(None);

        let handle = self.take_shutdown_handle()?;
        handle.abort();
        Some(restarting)
    }

    // Schedule a server shutdown or restart, immediately if no time is given.
    #[instrument(level = "debug", skip_all, fields(seconds = seconds, restart = restart))]
    pub fn schedule_shutdown_or_restart(&self, who: Text, seconds: Option<i64>, restart: bool) {
        // Cancel any existing shutdown.
        self.cancel_shutdown();

        self.set_restarting(restart);

        // Always announce the shutdown or restart when it is requested.
        let seconds = seconds.map(|seconds| u64::try_from(seconds).unwrap_or(0));
        let deadline = Instant::now() + Duration::from_secs(seconds.unwrap_or(0));
        self.set_shutdown_time(Some(deadline));
        match seconds {
            Some(seconds) => {
                let when = duration(seconds);
                if restart {
                    info!("Restart requested by {who} in {when}.");
                } else {
                    info!("Shutdown requested by {who} in {when}.");
                }
                shutdown_warning(seconds, restart);
            }
            None => {
                if restart {
                    info!("Immediate restart requested by {who}.");
                } else {
                    info!("Immediate shutdown requested by {who}.");
                }
                final_warning(restart);
            }
        }

        let server = self.clone();
        let handle = tokio::spawn(frame!(async move {
            if let Some(seconds) = seconds {
                // Count down.  (The time of the request was just announced, so it isn't announced again if it is also a
                // countdown mark.)
                for remaining in COUNTDOWN {
                    if remaining < seconds {
                        sleep_until(deadline - Duration::from_secs(remaining)).await;

                        if !server.shutdown_scheduled() {
                            return;
                        }
                        shutdown_warning(remaining, restart);
                    }
                }

                sleep_until(deadline).await;

                if !server.shutdown_scheduled() {
                    return;
                }
                final_warning(restart);
            }

            sleep(FINAL_WARNING_TIME).await;

            if !server.shutdown_scheduled() {
                return;
            }
            server.perform_shutdown_or_restart(restart).await;
        }));

        self.set_shutdown_handle(Some(handle.abort_handle()));
    }

    // Is the current task still the scheduled shutdown or restart task?
    pub fn shutdown_scheduled(&self) -> bool {
        let id = tokio::task::id();
        self.shutdown_handle().is_some_and(|handle| handle.id() == id)
    }

    // Perform a server shutdown or restart.  (This only returns if there is an error, which the server is told about.)
    #[framed]
    pub async fn perform_shutdown_or_restart(&self, restart: bool) {
        if !restart {
            shutdown_server();
        }
        let err = self.restart_server().await;
        let _ = self.0.tx.send(ServerMsg::Failed(err));
    }

    // Restart the server.  (This only returns if there is an error, which is to stop the server.)
    #[instrument(level = "debug", skip_all)]
    #[framed]
    pub async fn restart_server(&self) -> ServerError {
        info!("Restarting server.");
        self.close_all().await; // (The log file will be closed by exec().)

        // Restart server with the same options, listening socket and lock file.
        let mut command = Command::new(SERVER_PATH);
        command.args(self.config().restart_args(std::env::args_os().skip(1)));
        match pass_on(&mut command, Some(&self.0.listener), self.0.lock.as_ref()) {
            Ok(()) => ServerError::Restart(command.exec()),
            Err(e) => ServerError::Restart(e),
        }
    }
}

// Register a handler for a signal.
pub fn handle_signal(kind: SignalKind) -> Result<Signal, ServerError> {
    signal(kind).map_err(|e| ServerError::Signal(kind.as_raw_value(), e))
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
        info!("Final restart warning.");
        Session::announce("\x07>>> Server restarting NOW!  Goodbye. <<<\n\x07");
    } else {
        info!("Final shutdown warning.");
        Session::announce("\x07>>> Server shutting down NOW!  Goodbye. <<<\n\x07");
    }
}

pub fn shutdown_server() -> ! {
    info!("Server down.");
    close_log();
    exit(0);
}

// Check if an address and port are busy.
pub fn is_port_busy(addr: SocketAddr) -> bool {
    Server::socket(addr).is_ok_and(|socket| socket.bind(&addr.into()).is_err_and(|e| e.kind() == ErrorKind::AddrInUse))
}

// Get a list of all tasks, to find out what the server is doing, or what it is waiting for.  (Functions are in it if they have the
// "framed" attribute.)  This doesn't wait for those which are running just now, which are marked as "[POLLING]".
pub fn task_list() -> String {
    format_tasks(&async_backtrace::taskdump_tree(false))
}

// Format a dump of the tasks: a tree for each, with the function the task was started with and those it is waiting in.  Tasks
// which are waiting in the same place are only counted.
fn format_tasks(dump: &str) -> String {
    // (The trees are drawn with characters which aren't in ISO Latin-1.)
    let dump = dump.replace("\u{2514}\u{257c}", "`-").replace("\u{251c}\u{257c}", "|-").replace("\u{257c} ", "").replace('\u{2502}', "|");
    let dump = dump.replace("::{{closure}}", "").replace(concat!(env!("CARGO_CRATE_NAME"), "::"), "");

    let mut tasks: BTreeMap<String, usize> = BTreeMap::new();
    let mut task = String::new();
    for line in dump.lines() {
        // (The lines of a tree are indented, except the first.)
        if !line.starts_with([' ', '`', '|']) && !task.is_empty() {
            *tasks.entry(std::mem::take(&mut task)).or_default() += 1;
        }
        task.push_str(if task.is_empty() { "" } else { "\n      " });
        task.push_str(line);
    }
    if !task.is_empty() {
        *tasks.entry(task).or_default() += 1;
    }

    let total: usize = tasks.values().sum();
    let s = if total == 1 { "" } else { "s" };
    let list: String = tasks.iter().map(|(task, count)| format!("{count:>5} {task}\n")).collect();
    format!("{total} task{s}:\n\n{list}")
}

const fn assert_send_sync_static<T: Send + Sync + 'static>() {}
const _: () = {
    assert_send_sync_static::<Creation>();
    assert_send_sync_static::<ServerError>();
    assert_send_sync_static::<ServerMsg>();
    assert_send_sync_static::<Server>();
    assert_send_sync_static::<ServerInner>();
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_format_tasks() {
        let dump = "\u{257c} phoenix_cmc::editor::Editor::run::{{closure}} at src/editor.rs:1:5\n\
                    \u{257c} phoenix_cmc::session::SessionObj::run::{{closure}} at src/session.rs:2:5\n  \
                    \u{2514}\u{257c} phoenix_cmc::session::Session::close::{{closure}} at src/session.rs:3:5\n\
                    \u{257c} phoenix_cmc::editor::Editor::run::{{closure}} at src/editor.rs:1:5\n";
        assert_eq!(
            format_tasks(dump),
            "3 tasks:\n\n    2 editor::Editor::run at src/editor.rs:1:5\n    \
             1 session::SessionObj::run at src/session.rs:2:5\n        `- session::Session::close at src/session.rs:3:5\n"
        );
        assert_eq!(format_tasks(""), "0 tasks:\n\n");
    }

    // The tasks which are waiting are listed, with the functions they are waiting in.
    #[tokio::test]
    async fn test_task_list() {
        #[async_backtrace::framed]
        async fn outer(rx: tokio::sync::oneshot::Receiver<()>) {
            inner(rx).await;
        }
        #[async_backtrace::framed]
        async fn inner(rx: tokio::sync::oneshot::Receiver<()>) {
            let _ = rx.await;
        }
        let (tx, rx) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(outer(rx));
        let start = std::time::Instant::now();
        while !task_list().contains("`- server::tests::test_task_list::inner at src/server.rs") {
            assert!(start.elapsed().as_secs() < 10, "{}", task_list());
            tokio::task::yield_now().await;
        }
        tx.send(()).unwrap();
        task.await.unwrap();
        assert!(!task_list().contains("test_task_list::outer"));
    }
}
