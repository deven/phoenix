// -*- Rust -*-
//
// FDTable class interface and implementation.
//
// Copyright 1992-2021 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

use crate::fd::FD;
use crate::listen::Listen;
use crate::telnet::Telnet;
use parking_lot::Mutex;
use std::collections::BTreeMap;
use std::os::fd::RawFd;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpStream;
use tokio::sync::Notify;

pub static FDTABLE: FDTable = FDTable::new(); // File descriptor table.

// File descriptor table.
#[derive(Debug)]
pub struct FDTable {
    array: Mutex<BTreeMap<RawFd, Arc<dyn FD>>>, // table of file descriptors
    unselected: Mutex<Vec<Arc<dyn FD>>>,        // file descriptors without a task yet
    ready: Notify,                              // notified after handling I/O
}

impl FDTable {
    // constructor
    pub const fn new() -> Self {
        FDTable { array: Mutex::new(BTreeMap::new()), unselected: Mutex::new(Vec::new()), ready: Notify::const_new() }
    }

    // Open a listening port.
    pub fn open_listen(&self, port: i32) {
        let l = Listen::new(port);
        if l.fd() == -1 {
            return;
        }
        self.array.lock().insert(l.fd(), l.clone());
        l.read_select();
        self.unselected.lock().push(l);
    }

    // Open a telnet connection.
    pub fn open_telnet(&self, stream: TcpStream) {
        let t = Telnet::new(stream);
        if t.fd() == -1 {
            return;
        }
        self.array.lock().insert(t.fd(), t.clone());
        self.unselected.lock().push(t);
    }

    // Close fd, return pointer to FD object.
    pub fn closed(&self, fd: RawFd) -> Option<Arc<dyn FD>> {
        self.array.lock().remove(&fd)
    }

    // Close fd, deleting FD object.
    pub fn close(&self, fd: RawFd) {
        let fd = self.closed(fd);
        if let Some(fd) = fd {
            fd.closed();
        }
    }

    // Close all fds.
    pub fn close_all(&self) {
        let fds: Vec<RawFd> = self.array.lock().keys().copied().collect();
        for fd in fds {
            self.close(fd);
        }
    }

    // Wait for I/O to be handled on any connection, with specified timeout.
    pub async fn select(&self, timeout: Option<Duration>) {
        // Start handling I/O for any new file descriptors.
        let unselected = std::mem::take(&mut *self.unselected.lock());
        for fd in unselected {
            fd.spawn();
        }

        match timeout {
            Some(timeout) => {
                let _ = tokio::time::timeout(timeout, self.ready.notified()).await;
            }
            None => self.ready.notified().await,
        }
    }

    // Note that I/O has been handled on a connection.
    pub fn notify(&self) {
        self.ready.notify_one();
    }
}

impl Default for FDTable {
    fn default() -> Self {
        Self::new()
    }
}
