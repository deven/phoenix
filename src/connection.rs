// -*- Rust -*-
//
// Connection from a client, over any protocol.
//
// A connection has an editor, which is all a login or a session ever deals with, and a protocol, which is all that deals
// with the network.  The two only meet here: the editor sends messages to the connection, and asks it the few things which
// depend on the protocol.
//
// Copyright 1992-2026 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

use crate::editor::{EchoControl, Editor};
use crate::login::Login;
use crate::server::Server;
use crate::string::strerror;
use crate::telnet::Telnet;
use std::fmt;
use std::net::SocketAddr;
use std::os::fd::RawFd;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tracing::{info, warn};

static CONNECTION_COUNTER: AtomicUsize = AtomicUsize::new(1); // Next connection ID.

// Messages to a connection.  (These are not specific to the protocol of the connection.)
#[derive(Debug)]
pub enum ConnectionMsg {
    // Output from the editor.  If it is to be acknowledged, it is (or completes) an entry of the session history.
    Output { text: String, acknowledge: bool },
    OutputAborted,         // from the editor: this was the last of the output which the client has aborted
    Close { drain: bool }, // close the connection, after sending the output so far or at once
    TimedOut,              // stop waiting for a closing connection to acknowledge the last output
}

// Protocol of a connection.
pub enum Protocol {
    Telnet(Telnet),
}

// A protocol is formatted for debugging like the handle it holds, which says which protocol it is.
impl fmt::Debug for Protocol {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Telnet(telnet) => telnet.fmt(f),
        }
    }
}

// Connection handle.  (This is cheap to clone; all clones refer to the same connection.)
#[derive(Clone)]
pub struct Connection(pub Arc<ConnectionInner>);

// Data about a particular connection.
#[derive(Debug)]
pub struct ConnectionInner {
    pub id: usize,                                // connection ID, unique while the server runs
    pub peer: Option<SocketAddr>,                 // address of the client, if known
    pub editor: Editor,                           // line editor for this connection
    pub tx: mpsc::UnboundedSender<ConnectionMsg>, // mailbox of this connection
    pub close_on_eof: AtomicBool,                 // close connection on EOF?
    pub protocol: Protocol,                       // protocol, with the state of the connection on the network
}

// A connection handle is formatted for debugging as a one-line summary, like the session and editor handles.
impl fmt::Debug for Connection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let ConnectionInner { id, protocol, .. } = &*self.0;
        write!(f, "Connection({id}, {protocol:?})")
    }
}

// Connections are compared by identity.
impl PartialEq for Connection {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for Connection {}

impl Connection {
    // Make a connection over the TELNET protocol (or over raw TCP, if the client turns out not to support it), with a login,
    // and start its tasks.
    pub fn telnet(server: &Server, stream: TcpStream) -> Self {
        let id = CONNECTION_COUNTER.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = mpsc::unbounded_channel();

        // Log calling host and port.
        let peer = match stream.peer_addr() {
            Ok(saddr) => {
                let ip = saddr.ip().to_canonical(); // (An IPv4 address, if it is one.)
                let port = saddr.port();
                info!(conn = id, "Accepted connection from {ip} port {port}.");
                Some(saddr)
            }
            Err(e) => {
                let strerror = strerror(&e);
                warn!(conn = id, "Connection::telnet(): getpeername(): {strerror}");
                None
            }
        };

        // (The editor refers back to its connection.)
        let connection = Connection(Arc::new_cyclic(|connection| {
            let editor = Editor::new(connection.clone(), id, server.config().terminal);
            let telnet = Telnet::new(server, &editor, tx.clone(), stream);
            ConnectionInner { id, peer, editor, tx, close_on_eof: AtomicBool::new(true), protocol: Protocol::Telnet(telnet) }
        }));

        let login = Login::spawn(server, connection.editor()); // Start a new login for this connection.
        connection.editor().link_login(login);

        connection.editor().spawn(); // Start the editor's task.
        match &connection.0.protocol {
            Protocol::Telnet(telnet) => telnet.spawn(connection.clone(), rx),
        }
        connection
    }

    // Get the number of the connection.  (Unlike a file descriptor, it is never used again.)
    pub fn id(&self) -> usize {
        self.0.id
    }

    pub fn peer(&self) -> Option<SocketAddr> {
        self.0.peer
    }

    pub fn editor(&self) -> &Editor {
        &self.0.editor
    }

    pub fn close_on_eof(&self) -> bool {
        self.0.close_on_eof.load(Ordering::Relaxed)
    }

    pub fn set_close_on_eof(&self, value: bool) {
        self.0.close_on_eof.store(value, Ordering::Relaxed);
    }

    // Send a message to this connection.  (Nothing happens if it has closed.)
    pub fn send(&self, msg: ConnectionMsg) {
        let _ = self.0.tx.send(msg);
    }

    // The connection is finished with: close it as soon as its task gets to it, without sending anything more.
    pub fn finish(&self) {
        match &self.0.protocol {
            Protocol::Telnet(telnet) => telnet.finish(),
        }
    }

    // file descriptor of the connection (-1 if it has closed)
    pub fn fd(&self) -> RawFd {
        match &self.0.protocol {
            Protocol::Telnet(telnet) => telnet.fd(),
        }
    }

    // How far does the server control echoing of the user's input?
    pub fn echo_control(&self) -> EchoControl {
        match &self.0.protocol {
            Protocol::Telnet(telnet) => telnet.echo_control(),
        }
    }

    // Is the server echoing the user's input?
    pub fn get_echo(&self) -> bool {
        match &self.0.protocol {
            Protocol::Telnet(telnet) => telnet.get_echo(),
        }
    }

    pub fn set_echo(&self, flag: bool) {
        match &self.0.protocol {
            Protocol::Telnet(telnet) => telnet.set_echo(flag),
        }
    }
}

const fn assert_send_sync_static<T: Send + Sync + 'static>() {}
const _: () = {
    assert_send_sync_static::<Connection>();
    assert_send_sync_static::<ConnectionInner>();
    assert_send_sync_static::<ConnectionMsg>();
    assert_send_sync_static::<Protocol>();
};
