// -*- Rust -*-
//
// Error type for the whole library.
//
// Copyright 1992-2026 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

use crate::config::ConfigError;
use crate::phoenix::StartupError;
use crate::server::ServerError;
use crate::user::UserError;
use std::error::Error;
use std::fmt;

// Any error in the library.  Each module which can fail has an error type of its own, and this is any one of them.
#[derive(Debug)]
pub enum PhoenixError {
    Config(ConfigError),
    Server(ServerError),
    Startup(StartupError),
    User(UserError),
}

impl Error for PhoenixError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Config(err) => err.source(),
            Self::Server(err) => err.source(),
            Self::Startup(err) => err.source(),
            Self::User(err) => err.source(),
        }
    }
}

impl fmt::Display for PhoenixError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Config(err) => err.fmt(f),
            Self::Server(err) => err.fmt(f),
            Self::Startup(err) => err.fmt(f),
            Self::User(err) => err.fmt(f),
        }
    }
}

impl From<ConfigError> for PhoenixError {
    fn from(err: ConfigError) -> Self {
        Self::Config(err)
    }
}

impl From<ServerError> for PhoenixError {
    fn from(err: ServerError) -> Self {
        Self::Server(err)
    }
}

impl From<StartupError> for PhoenixError {
    fn from(err: StartupError) -> Self {
        Self::Startup(err)
    }
}

impl From<UserError> for PhoenixError {
    fn from(err: UserError) -> Self {
        Self::User(err)
    }
}

const fn assert_send_sync_static<T: Send + Sync + 'static>() {}
const _: () = {
    assert_send_sync_static::<PhoenixError>();
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::phoenix::SERVER_PATH;
    use argon2::password_hash;
    use std::io;
    use std::path::PathBuf;

    // The messages are those of the C++ server: what failed, and the system's message.
    #[test]
    fn test_startup_errors() {
        let denied = || io::Error::from_raw_os_error(13);
        for (err, message) in [
            (StartupError::OpenLog(String::from("logs/x"), denied()).into(), String::from("OpenLog(): logs/x: Permission denied")),
            (StartupError::LinkLog(String::from("logs/x"), denied()).into(), String::from("OpenLog(): log -> logs/x: Permission denied")),
            (StartupError::CreateDirectory(PathBuf::from("/x"), denied()).into(), String::from("mkdir(\"/x\", 0700): Permission denied")),
            (StartupError::ChangeDirectory(PathBuf::from("/x"), denied()).into(), String::from("chdir(\"/x\"): Permission denied")),
            (StartupError::Fork(denied()).into(), String::from("main(): fork(): Permission denied")),
            (StartupError::Runtime(denied()).into(), String::from("main(): tokio runtime: Permission denied")),
            (ServerError::Socket(denied()).into(), String::from("Listen::Listen(): socket(): Permission denied")),
            (ServerError::ReuseAddress(denied()).into(), String::from("Listen::Listen(): setsockopt(): Permission denied")),
            (ServerError::Bind(([0, 0, 0, 0], 23).into(), denied()).into(), String::from("Listen::Listen(): bind(0.0.0.0:23): Permission denied")),
            (ServerError::OnlyV6(denied()).into(), String::from("Listen::Listen(): setsockopt(IPV6_V6ONLY): Permission denied")),
            (ServerError::Listen(denied()).into(), String::from("Listen::Listen(): listen(): Permission denied")),
            (ServerError::Nonblocking(denied()).into(), String::from("Listen::Listen(): fcntl(): Permission denied")),
            (ServerError::Signal(15, denied()).into(), String::from("main(): signal(15): Permission denied")),
            (ServerError::Restart(denied()).into(), format!("{SERVER_PATH}: Permission denied")),
        ] {
            let err: PhoenixError = err;
            assert_eq!(err.to_string(), message);
            assert_eq!(err.source().unwrap().to_string(), "Permission denied (os error 13)");
        }
    }

    // A PhoenixError reads like the error it holds, and has the same source.
    #[test]
    fn test_user_error() {
        let err = PhoenixError::from(UserError::PasswordHash(password_hash::Error::Password));
        assert_eq!(err.to_string(), "Password hashing failed: invalid password");
        assert_eq!(err.source().unwrap().to_string(), "invalid password");
    }
}
