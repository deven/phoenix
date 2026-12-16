// -*- Rust -*-
//
// Test that a server which listens on IPv6 accepts connections over IPv4 too.
//
// Copyright 1992-2026 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

#![recursion_limit = "256"]

use phoenix_cmc::Config;
use phoenix_cmc::server::Server;
use std::io::{ErrorKind, Read};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, TcpListener, TcpStream};
use std::thread;
use std::time::Duration;

#[test]
fn connections_over_both() {
    // (There is nothing to test on a system without IPv6.)
    let port = match TcpListener::bind((Ipv6Addr::LOCALHOST, 0)) {
        Ok(listener) => listener.local_addr().unwrap().port(),
        Err(e) => {
            assert!(matches!(e.kind(), ErrorKind::AddrNotAvailable | ErrorKind::Unsupported), "{e}");
            eprintln!("No IPv6 on this system.");
            return;
        }
    };
    let server = Server::new(Config { bind_addr: IpAddr::V6(Ipv6Addr::UNSPECIFIED), telnet_port: port, debug: true, ..Config::default() }).unwrap();
    {
        let server = server.clone();
        thread::spawn(move || phoenix_cmc::run(&server));
    }

    for addr in [IpAddr::V6(Ipv6Addr::LOCALHOST), IpAddr::V4(Ipv4Addr::LOCALHOST)] {
        let mut stream = TcpStream::connect((addr, port)).unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut data = Vec::new();
        let mut buf = [0; 1024];
        while !data.windows(7).any(|window| window == b"Welcome") {
            let n = stream.read(&mut buf).unwrap();
            assert_ne!(n, 0, "{addr}");
            data.extend_from_slice(&buf[..n]);
        }
    }
}
