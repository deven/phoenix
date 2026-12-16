// -*- Rust -*-
//
// Utility program to encrypt a single password in standard Unix "crypt" form.
//
// Copyright 1992-2021 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

use crate::phoenix::VERSION;
use crate::string::from_latin1;
use crate::user::hash_password;
use std::ffi::OsString;
use std::io::{self, Write};
use std::os::unix::ffi::OsStrExt;
use std::process::exit;

// Longest password accepted at the prompt.  (The C code reads the password
// into a buffer of this size.)
const PASSWORD_SIZE: usize = 256;

// Print usage message.
fn usage(mut out: impl Write, program: &str) {
    let _ = writeln!(out, "Usage: {} [<password>]", program);
}

// Prompt for a password without echoing it.  (Returns None if the password
// can't be read, like getpass().)
fn getpass(prompt: &str) -> Option<Vec<u8>> {
    rpassword::prompt_password(prompt).ok().map(String::into_bytes)
}

pub fn main() {
    let argv: Vec<OsString> = std::env::args_os().collect();
    let program = argv.first().map(|arg| arg.to_string_lossy().into_owned()).unwrap_or_else(|| String::from("makepw"));
    let mut password = None;
    let mut opts = true;

    for arg in argv.iter().skip(1) {
        if opts && arg == "--" {
            opts = false;
        } else if opts && arg == "--help" {
            usage(io::stdout(), &program);
            exit(0);
        } else if opts && arg == "--version" {
            println!("makepw {}", VERSION);
            exit(0);
        } else if opts && arg.as_bytes().starts_with(b"-") {
            usage(io::stderr(), &program);
            exit(1);
        } else if password.is_none() {
            password = Some(arg);
        } else {
            usage(io::stderr(), &program);
            exit(1);
        }
    }

    // Use the server's preferred hashing method with a random salt.  (The C
    // code uses the system's preferred method for crypt(), where it can.  This
    // server checks passwords against Argon2 hashes, and still accepts those
    // made by crypt().)
    let interactive = password.is_none();
    let password = match password {
        Some(password) => password.as_bytes().to_vec(),
        None => loop {
            let Some(pw) = getpass("Enter password: ") else { exit(0) };
            if pw.is_empty() {
                exit(0);
            }
            if pw.len() >= PASSWORD_SIZE {
                eprintln!("Password too long.");
                continue;
            }
            if getpass("Re-enter password to verify: ").is_some_and(|p| p == pw) {
                break pw;
            }
        },
    };

    // (The password is hashed as the server sees it: one ISO Latin-1
    // character for each byte.)
    let Ok(hash) = hash_password(&from_latin1(&password)) else {
        eprintln!("Unable to encrypt password.");
        exit(1);
    };
    if interactive {
        println!("Encrypted password: {}", hash);
    } else {
        println!("{}", hash);
    }
}
