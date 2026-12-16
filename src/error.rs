// -*- Rust -*-
//
// Error type for the whole library.
//
// Copyright 1992-2026 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

use crate::user::UserError;
use std::error::Error;
use std::fmt;

// Any error in the library.  Each module which can fail has an error type of its own, and this is any one of them.
#[derive(Debug)]
pub enum PhoenixError {
    User(UserError),
}

impl Error for PhoenixError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::User(err) => err.source(),
        }
    }
}

impl fmt::Display for PhoenixError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::User(err) => err.fmt(f),
        }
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
    use argon2::password_hash;

    // A PhoenixError reads like the error it holds, and has the same source.
    #[test]
    fn test_user_error() {
        let err = PhoenixError::from(UserError::PasswordHash(password_hash::Error::Password));
        assert_eq!(err.to_string(), "Password hashing failed: invalid password");
        assert_eq!(err.source().unwrap().to_string(), "invalid password");
    }
}
