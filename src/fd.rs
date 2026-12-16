// -*- Rust -*-
//
// FD class interface.
//
// Copyright 1992-2021 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

use crossbeam_utils::atomic::AtomicCell;
use std::fmt::Debug;
use std::os::fd::RawFd;
use std::sync::Arc;
use tokio::io::Interest;
use tokio::sync::Notify;

// Types of FD subclasses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FDType {
    Unknown,
    Listen,
    Telnet,
}

// I/O events selected for a particular file descriptor.  (This replaces the
// fd_set bits used for select() by the C++ FDTable class.)
#[derive(Debug)]
pub struct Select {
    read: AtomicCell<bool>,  // selected for reading?
    write: AtomicCell<bool>, // selected for writing?
    changed: Notify,         // notified when selection changes
}

impl Select {
    pub const fn new() -> Self {
        Select { read: AtomicCell::new(false), write: AtomicCell::new(false), changed: Notify::const_new() }
    }

    fn set(&self, flag: &AtomicCell<bool>, value: bool) {
        if flag.swap(value) != value {
            self.changed.notify_one();
        }
    }

    // Selected for reading?
    pub fn reading(&self) -> bool {
        self.read.load()
    }

    // Selected for writing?
    pub fn writing(&self) -> bool {
        self.write.load()
    }

    // Get the I/O events currently selected, if any.
    pub fn interest(&self) -> Option<Interest> {
        match (self.reading(), self.writing()) {
            (true, true) => Some(Interest::READABLE | Interest::WRITABLE),
            (true, false) => Some(Interest::READABLE),
            (false, true) => Some(Interest::WRITABLE),
            (false, false) => None,
        }
    }

    // Wait until the selection changes.
    pub async fn changed(&self) {
        self.changed.notified().await;
    }
}

impl Default for Select {
    fn default() -> Self {
        Self::new()
    }
}

// Data about a particular file descriptor.
pub trait FD: Debug + Send + Sync {
    fn fd_type(&self) -> FDType; // type of file descriptor
    fn fd(&self) -> RawFd; // file descriptor
    fn select(&self) -> &Select; // I/O events selected

    // Spawn a task to handle the selected I/O events as they occur, until the
    // file descriptor is closed.  (This replaces the select() loop.)
    fn spawn(self: Arc<Self>);

    // Connection is closed.
    fn closed(&self);

    // Select fd for reading.
    fn read_select(&self) {
        if self.fd() != -1 {
            self.select().set(&self.select().read, true);
        }
    }

    // Do not select fd for reading.
    fn no_read_select(&self) {
        if self.fd() != -1 {
            self.select().set(&self.select().read, false);
        }
    }

    // Select fd for writing.
    fn write_select(&self) {
        if self.fd() != -1 {
            self.select().set(&self.select().write, true);
        }
    }

    // Do not select fd for writing.
    fn no_write_select(&self) {
        if self.fd() != -1 {
            self.select().set(&self.select().write, false);
        }
    }
}
