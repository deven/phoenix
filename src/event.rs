// -*- Rust -*-
//
// Event and derived classes, interfaces and implementations.
//
// Copyright 1992-2021 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

use crate::fdtable::FDTABLE;
use crate::phoenix::{SERVER_DEBUG, SERVER_PATH, SERVER_PORT, close_log, error, log};
use crate::session::Session;
use crate::telnet::Telnet;
use crate::timestamp::Timestamp;
use crossbeam_utils::atomic::AtomicCell;
use std::fmt::Debug;
use std::os::unix::process::CommandExt;
use std::process::Command;
use std::sync::{Arc, Weak};

// Types of Event subclasses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventType {
    Unknown,
    Shutdown,
    Restart,
    LoginTimeout,
    CloseTimeout,
    RemovedUser,
}

// Data common to all events. (the Event base class)
#[derive(Debug)]
pub struct EventBase {
    event_type: EventType,       // Event type.
    time: AtomicCell<Timestamp>, // Time event is scheduled for.
}

impl EventBase {
    // Absolute time.
    pub fn absolute(when: i64, t: EventType) -> Self {
        EventBase { event_type: t, time: AtomicCell::new(Timestamp::new(when)) }
    }

    // Relative time.
    pub fn relative(t: EventType, when: i64) -> Self {
        let now = Timestamp::now();
        EventBase { event_type: t, time: AtomicCell::new(Timestamp::new(now.time() + when)) }
    }
}

pub trait Event: Debug + Send + Sync {
    fn base(&self) -> &EventBase;

    // Execute event, return true to reschedule.
    fn execute(&self) -> bool;

    fn event_type(&self) -> EventType {
        self.base().event_type
    }

    fn time(&self) -> i64 {
        self.base().time.load().time()
    }

    fn set_abs_time(&self, when: i64) {
        self.base().time.store(Timestamp::new(when));
    }

    fn set_rel_time(&self, when: i64) {
        let now = Timestamp::now();
        self.base().time.store(Timestamp::new(now.time() + when));
    }
}

#[derive(Debug)]
pub struct ShutdownEvent {
    base: EventBase,
    is_final: AtomicCell<bool>,
}

impl ShutdownEvent {
    pub const FINAL_WARNING_TIME: i64 = 3;

    pub fn new(by: &str, when: i64) -> Arc<Self> {
        let event = Arc::new(ShutdownEvent { base: EventBase::relative(EventType::Shutdown, when), is_final: AtomicCell::new(false) });
        event.shutdown_warning(by, when);
        event
    }

    pub fn immediate(by: &str) -> Arc<Self> {
        let event = Arc::new(ShutdownEvent { base: EventBase::relative(EventType::Shutdown, 0), is_final: AtomicCell::new(false) });
        log!("Immediate shutdown requested by {}.", by);
        event.final_warning();
        event
    }

    pub fn shutdown_warning(&self, by: &str, when: i64) {
        self.is_final.store(false);
        log!("Shutdown requested by {} in {} seconds.", by, when);
        Session::announce(format_args!("\x07>>> This server will shutdown in {} seconds... <<<\n\x07", when));
    }

    pub fn final_warning(&self) {
        self.is_final.store(true);
        self.set_rel_time(Self::FINAL_WARNING_TIME);
        log!("Final shutdown warning.");
        Session::announce(format_args!("\x07>>> Server shutting down NOW!  Goodbye. <<<\n\x07"));
    }

    pub fn shutdown_server() -> ! {
        log!("Server down.");
        close_log();
        std::process::exit(0);
    }
}

impl Event for ShutdownEvent {
    fn base(&self) -> &EventBase {
        &self.base
    }

    fn execute(&self) -> bool {
        if self.is_final.load() {
            Self::shutdown_server();
        } else {
            self.final_warning();
            true
        }
    }
}

#[derive(Debug)]
pub struct RestartEvent {
    base: EventBase,
    is_final: AtomicCell<bool>,
}

impl RestartEvent {
    pub const FINAL_WARNING_TIME: i64 = 3;

    pub fn new(by: &str, when: i64) -> Arc<Self> {
        let event = Arc::new(RestartEvent { base: EventBase::relative(EventType::Restart, when), is_final: AtomicCell::new(false) });
        event.restart_warning(by, when);
        event
    }

    pub fn immediate(by: &str) -> Arc<Self> {
        let event = Arc::new(RestartEvent { base: EventBase::relative(EventType::Restart, 0), is_final: AtomicCell::new(false) });
        log!("Immediate restart requested by {}.", by);
        event.final_warning();
        event
    }

    pub fn restart_warning(&self, by: &str, when: i64) {
        self.is_final.store(false);
        log!("Restart requested by {} in {} seconds.", by, when);
        Session::announce(format_args!("\x07>>> This server will restart in {} seconds... <<<\n\x07", when));
    }

    pub fn final_warning(&self) {
        self.is_final.store(true);
        self.set_rel_time(Self::FINAL_WARNING_TIME);
        log!("Final restart warning.");
        Session::announce(format_args!("\x07>>> Server restarting NOW!  Goodbye. <<<\n\x07"));
    }

    pub fn restart_server() -> ! {
        log!("Restarting server.");
        FDTABLE.close_all(); // (The log file will be closed by exec().)

        // Restart server with the same port and debug mode.
        let mut command = Command::new(SERVER_PATH);
        if SERVER_DEBUG.load() {
            command.arg("--debug");
        }
        command.arg("--port").arg(SERVER_PORT.load().to_string());
        let err = command.exec();
        error(&err, format_args!("{}", SERVER_PATH));
    }
}

impl Event for RestartEvent {
    fn base(&self) -> &EventBase {
        &self.base
    }

    fn execute(&self) -> bool {
        if self.is_final.load() {
            Self::restart_server();
        } else {
            self.final_warning();
            true
        }
    }
}

#[derive(Debug)]
pub struct LoginTimeoutEvent {
    base: EventBase,
    telnet: Weak<Telnet>,
}

impl LoginTimeoutEvent {
    // The telnet reference is weak, since the connection refers to its login
    // timeout event; if the connection is gone, there is nothing to do.
    pub fn new(t: &Arc<Telnet>, when: i64) -> Arc<Self> {
        Arc::new(LoginTimeoutEvent { base: EventBase::relative(EventType::LoginTimeout, when), telnet: Arc::downgrade(t) })
    }
}

impl Event for LoginTimeoutEvent {
    fn base(&self) -> &EventBase {
        &self.base
    }

    fn execute(&self) -> bool {
        if let Some(telnet) = self.telnet.upgrade() {
            telnet.output("\nLogin timed out!\n");
            telnet.close(true);
        }
        false
    }
}

#[derive(Debug)]
pub struct CloseTimeoutEvent {
    base: EventBase,
    telnet: Weak<Telnet>,
}

impl CloseTimeoutEvent {
    // (The telnet reference is weak here too.)
    pub fn new(t: &Arc<Telnet>, when: i64) -> Arc<Self> {
        Arc::new(CloseTimeoutEvent { base: EventBase::relative(EventType::CloseTimeout, when), telnet: Arc::downgrade(t) })
    }
}

impl Event for CloseTimeoutEvent {
    fn base(&self) -> &EventBase {
        &self.base
    }

    fn execute(&self) -> bool {
        if let Some(telnet) = self.telnet.upgrade() {
            telnet.closed(); // Stop waiting for TIMING-MARK replies.
        }
        false
    }
}

#[derive(Debug)]
pub struct RemovedUserEvent {
    base: EventBase,
    session: Arc<Session>,
}

impl RemovedUserEvent {
    pub fn new(s: &Arc<Session>) -> Arc<Self> {
        Arc::new(RemovedUserEvent { base: EventBase::relative(EventType::RemovedUser, 0), session: s.clone() })
    }
}

impl Event for RemovedUserEvent {
    fn base(&self) -> &EventBase {
        &self.base
    }

    // Close a detached session if its user has been removed from the password
    // file, since it could never be reattached.  (Check again, in case the user
    // was restored in the meantime.)
    fn execute(&self) -> bool {
        let session = &self.session;
        if session.signed_on.load()
            && session.telnet().is_none()
            && let Some(user) = session.user()
            && user.removed()
        {
            log!("Closing detached session {} ({}); account removed.", session.name(), user.user);
            session.close(true);
        }
        false
    }
}
