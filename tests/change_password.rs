// -*- Rust -*-
//
// Test that users can change their own passwords, and nothing else in the password file.
//
// Copyright 1992-2026 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

use phoenix_cmc::config::Config;
use phoenix_cmc::server::Server;
use phoenix_cmc::user::{hash_password, verify_password};
use std::fs;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::thread;
use std::time::Duration;

struct Client(TcpStream);

impl Client {
    // Connect to the server.
    fn connect(port: u16) -> Self {
        let stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        let mut client = Self(stream);
        client.send("", "login: "); // (The server waits for this, or for a telnet client to reply.)
        client
    }

    // Connect to the server, and sign on.
    fn sign_on(port: u16, username: &str, password: Option<&str>, name: &str) -> Self {
        let mut client = Self::connect(port);
        if let Some(password) = password {
            client.send(username, "Password: ");
            client.send(password, "Enter name: ");
        } else {
            client.send(username, "Enter name: ");
        }
        client.send(name, "Enter blurb: ");
        client.send("", "Total");
        client
    }

    // Read what the server sends up to some text.
    fn until(&mut self, text: &str) -> String {
        let mut data = String::new();
        let mut buf = [0];
        while !data.ends_with(text) {
            assert_eq!(self.0.read(&mut buf).unwrap_or(0), 1, "{text:?} not found in {data:?}");
            data.push(char::from(buf[0]));
        }
        data
    }

    // Send a line, and read up to some text.
    fn send(&mut self, line: &str, text: &str) -> String {
        self.0.write_all(format!("{line}\n").as_bytes()).unwrap();
        self.until(text)
    }

    // Press some keys, and read up to some text.
    fn press(&mut self, keys: &[u8], text: &str) -> String {
        self.0.write_all(keys).unwrap();
        self.until(text)
    }

    // Type some passwords for /passwd, and find out how that ends.
    fn passwd(&mut self, passwords: &[&str], result: &str) {
        const PROMPTS: [&str; 3] = ["Current password: ", "New password: ", "New password again: "];
        self.send("/passwd", PROMPTS[0]);
        for (i, password) in passwords.iter().enumerate() {
            self.send(password, if i + 1 < passwords.len() { PROMPTS[i + 1] } else { result });
        }
        // Commands work as usual afterwards.
        self.send("/send", "You are sending to ");
    }
}

#[test]
fn change_password() {
    const NOT_CHANGED: &str = "Password not changed.";

    let dir = std::env::temp_dir().join(format!("phoenix-change-password-test-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    std::env::set_current_dir(&dir).unwrap();

    // The password of Alice is the only thing which may change.
    let passwd = |hash: &str| format!("# Comment\n\nopen::Open:0\nalice:{hash}:Alice, Al :0:alice@example.com:Alice A.\n#end\n");
    let original = passwd(&hash_password("secret").unwrap());
    fs::write("passwd", &original).unwrap();
    let hash = || fs::read_to_string("passwd").unwrap().lines().find_map(|line| line.strip_prefix("alice:")?.split(':').next().map(String::from)).unwrap();

    let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap().local_addr().unwrap().port();
    let server = Server::new(Config { telnet_port: port, debug: true, ..Config::default() }).unwrap();
    thread::spawn(move || phoenix_cmc::run(&server));

    // It isn't changed if any prompt is left empty, if the current password is wrong, or if the new ones differ.
    let mut alice = Client::sign_on(port, "alice", Some("secret"), "");
    alice.passwd(&[""], NOT_CHANGED);
    alice.passwd(&["secret", ""], NOT_CHANGED);
    alice.passwd(&["secret", "new", ""], NOT_CHANGED);
    alice.passwd(&["wrong"], "Password incorrect.  (password not changed)");
    alice.passwd(&["secret", "new", "other"], "The new passwords aren't the same.  (password not changed)");
    alice.send("/passwd new", "Usage: /passwd");
    assert_eq!(fs::read_to_string("passwd").unwrap(), original);

    // It can be aborted with Ctrl-C, with the telnet command for that, or with Escape.  An arrow key isn't Escape.
    for keys in [&b"secret\x03"[..], b"\xff\xf4", b"sec\x1b", b"\x1b\x1b"] {
        alice.send("/passwd", "Current password: ");
        alice.press(keys, NOT_CHANGED);
        alice.send("/passwd", "Current password: ");
        alice.press(b"ecret\x1b[D\x1b[D\x1b[D\x1b[D\x1b[Ds\n", "New password: ");
        alice.press(keys, NOT_CHANGED);
    }
    alice.send("/send", "You are sending to ");

    // The same when signing on.  That isn't an attempt with a wrong password, however often it is done.
    let mut client = Client::connect(port);
    for _ in 0..10 {
        client.send("alice", "Password: ");
        let output = client.press(b"secret\x03", "login: ");
        assert!(!output.contains("incorrect"), "{output:?}");
    }
    client.send("alice", "Password: ");
    client.send("secret", "Enter name: ");
    drop(client);

    // What looks like a command is a password here.
    alice.passwd(&["secret", "/bye", "/bye"], "Your password has been changed.");
    assert!(verify_password("/bye", &hash()));
    assert_eq!(fs::read_to_string("passwd").unwrap(), passwd(&hash()));
    assert_eq!(fs::read_to_string("passwd.bak").unwrap(), original);

    // The new password is needed from now on, also to change it again.
    alice.passwd(&["secret"], "Password incorrect.");
    alice.passwd(&["/bye", "third", "third"], "Your password has been changed.");
    Client::sign_on(port, "alice", Some("third"), "Alice Two");

    // If the file was changed by someone else meanwhile, that isn't undone.
    let edited = passwd(&hash_password("edited").unwrap());
    alice.send("/passwd", "Current password: ");
    alice.send("third", "New password: ");
    alice.send("fourth", "New password again: ");
    fs::write("passwd", &edited).unwrap();
    alice.send("fourth", "The account has been changed meanwhile.  (password not changed)");
    assert_eq!(fs::read_to_string("passwd").unwrap(), edited);

    // It can't be changed while the file is damaged.
    alice.send("/passwd", "Current password: ");
    alice.send("edited", "New password: ");
    alice.send("fifth", "New password again: ");
    fs::write("passwd", "alice:").unwrap();
    alice.send("fifth", "The password file is damaged or missing.  (password not changed)");
    assert_eq!(fs::read_to_string("passwd").unwrap(), "alice:");

    // Nobody can set a password for an account which anyone can use.
    for (username, name) in [("open", ""), ("guest", "Visitor")] {
        let mut client = Client::sign_on(port, username, None, name);
        client.send("/passwd", "Your account has no password.  Only an administrator can set one.");
    }

    fs::remove_dir_all(&dir).unwrap();
}
