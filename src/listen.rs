// -*- Rust -*-
//
// Listen class interface and implementation.
//
// Copyright 1992-2021 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

use crate::fd::{FD, FDType, Select};
use crate::fdtable::FDTABLE;
use crate::phoenix::{SERVER, error};
use crate::server::Server;
use crossbeam_utils::atomic::AtomicCell;
use parking_lot::Mutex;
use socket2::{Domain, SockAddr, Socket, Type};
use std::io::ErrorKind;
use std::net::{Ipv4Addr, SocketAddrV4};
use std::os::fd::{AsRawFd, RawFd};
use std::sync::Arc;
use std::thread::sleep;
use std::time::Duration;
use tokio::net::{TcpListener, TcpStream};

// Listening socket (subclass of FD).
#[derive(Debug)]
pub struct Listen {
    fd: AtomicCell<RawFd>,                          // file descriptor
    select: Select,                                 // I/O events selected
    listener: Mutex<Option<std::net::TcpListener>>, // listening socket (until task is spawned)
    server: Server,                                 // server which the connections belong to
}

impl Listen {
    // Check if a listening port is busy.
    pub fn port_busy(port: i32) -> bool {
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

    // Open a listening port.
    pub fn open(server: &Server, port: i32) {
        FDTABLE.open_listen(server, port);
    }

    // Listen on a port.
    pub fn new(server: &Server, port: i32) -> Arc<Self> {
        const BACKLOG: i32 = 8; // backlog on socket (for listen())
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
                sleep(Duration::from_secs(1));
            } else {
                error(&e, format_args!("Listen::Listen(): bind(port = {port})"));
            }
        }

        if let Err(e) = socket.listen(BACKLOG) {
            error(&e, format_args!("Listen::Listen(): listen()"));
        }

        Arc::new(Listen { fd: AtomicCell::new(socket.as_raw_fd()), select: Select::new(), listener: Mutex::new(Some(socket.into())), server: server.clone() })
    }

    // Input ready on file descriptor fd.
    pub fn input_ready(&self, stream: TcpStream) {
        if self.fd.load() != -1 {
            FDTABLE.open_telnet(&self.server, stream); // Accept pending telnet connection.
        }
    }
}

impl FD for Listen {
    fn fd_type(&self) -> FDType {
        FDType::Listen // Identify as a Listen FD.
    }

    fn fd(&self) -> RawFd {
        self.fd.load()
    }

    fn select(&self) -> &Select {
        &self.select
    }

    fn spawn(self: Arc<Self>) {
        let Some(listener) = self.listener.lock().take() else { return };
        tokio::spawn(async move {
            let listener = match listener.set_nonblocking(true).and_then(|()| TcpListener::from_std(listener)) {
                Ok(listener) => listener,
                Err(e) => error(&e, format_args!("Listen::Listen(): fcntl()")),
            };

            // Accept connections until the listening socket is closed.
            while self.select.reading() {
                tokio::select! {
                    result = listener.accept() => {
                        if let Ok((stream, _)) = result {
                            let _server = SERVER.lock();
                            self.input_ready(stream);
                        }
                        FDTABLE.notify();
                    }
                    () = self.select.changed() => {}
                }
            }
        });
    }

    // Connection is closed.
    fn closed(&self) {
        if self.fd.load() == -1 {
            return; // Skip the rest if already closed.
        }
        FDTABLE.closed(self.fd.load()); // Remove from FDTable.
        drop(self.listener.lock().take()); // Close connection.
        self.no_read_select(); // Don't select closed connections!
        self.no_write_select();
        self.fd.store(-1); // Connection is closed.
    }
}
