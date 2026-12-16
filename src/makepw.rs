// -*- Rust -*-
//
// Utility program to encrypt a single password in standard Unix "crypt" form.
//
// Copyright 1992-2021 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

use crate::phoenix::VERSION;
use rand::Rng;
use std::ffi::OsString;
use std::io::{self, Write};
use std::os::unix::ffi::OsStrExt;
use std::process::exit;

const KEY: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789./";

// Print usage message.
fn usage(mut out: impl Write, program: &str) {
    let _ = writeln!(out, "Usage: {} [<password>]", program);
}

// Encrypt a password like crypt(), in the traditional format.
#[allow(deprecated)]
fn crypt(password: &[u8], salt: &str) -> String {
    match pwhash::unix_crypt::hash_with(salt, password) {
        Ok(hash) => hash,
        Err(e) => {
            eprintln!("crypt(): {}", e);
            exit(1);
        }
    }
}

// Prompt for a password without echoing it.
fn getpass(prompt: &str) -> String {
    match rpassword::prompt_password(prompt) {
        Ok(password) => password,
        Err(e) => {
            eprintln!("getpass(): {}", e);
            exit(1);
        }
    }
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

    // (The C code seeds the random number generator with the current time,
    // after sleeping for a second to make sure the seed is unique.  Neither
    // is necessary here.)
    let mut rng = rand::thread_rng();
    let salt: String = (0..2).map(|_| char::from(KEY[rng.gen_range(0..KEY.len())])).collect();

    if let Some(password) = password {
        println!("{}", crypt(password.as_bytes(), &salt));
    } else {
        let pw = loop {
            let pw = getpass("Enter password: ");
            if pw.is_empty() {
                exit(0);
            }
            if pw == getpass("Re-enter password to verify: ") {
                break pw;
            }
        };
        println!("Encrypted password: {}", crypt(pw.as_bytes(), &salt));
    }
}
