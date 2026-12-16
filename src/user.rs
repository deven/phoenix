// -*- Rust -*-
//
// User class interface and implementation.
//
// Copyright 1992-2021 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

use crate::session::Session;
use crate::string::{atoi, from_latin1, isspace, latin1};
use crate::text::Text;
use crate::timestamp::Timestamp;
use argon2::Argon2;
use argon2::password_hash::rand_core::OsRng;
use argon2::password_hash::{self, PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use crossbeam_utils::atomic::AtomicCell;
use parking_lot::Mutex;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::sync::{Arc, LazyLock};

// The users in the system.
pub static USER_MANAGER: LazyLock<UserManager> = LazyLock::new(UserManager::new);

static USER_COUNTER: AtomicCell<usize> = AtomicCell::new(1); // Next user ID.

// User handle.  (This is cheap to clone; all clones refer to the same user.)
#[derive(Clone, Debug)]
pub struct User(pub Arc<UserInner>);

// Data about a particular user.
#[derive(Debug)]
pub struct UserInner {
    pub id: usize,                     // user ID, unique while the server runs
    pub sessions: Mutex<Vec<Session>>, // sessions for this user
    pub user: Text,                    // account name
    pub password: Mutex<String>,       // password for this account
    pub reserved: Mutex<Vec<Text>>,    // reserved user names (pseudos)
    pub blurb: Mutex<Text>,            // default blurb
    pub priv_level: AtomicCell<i32>,   // privilege level
}

// Users are compared, ordered and hashed by ID.
impl PartialEq for User {
    fn eq(&self, other: &Self) -> bool {
        self.id() == other.id()
    }
}

impl Eq for User {}

impl PartialOrd for User {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for User {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.id().cmp(&other.id())
    }
}

impl std::hash::Hash for User {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.id().hash(state);
    }
}

impl User {
    // constructor
    pub fn new(login: &str, pass: Option<&str>, names: Option<&str>, bl: Option<&str>, p: i32) -> Self {
        let id = USER_COUNTER.fetch_add(1);
        let user = User(Arc::new(UserInner {
            id,
            sessions: Mutex::new(Vec::new()),
            user: Text::new(login),
            password: Mutex::new(pass.unwrap_or_default().to_string()),
            reserved: Mutex::new(Vec::new()),
            blurb: Mutex::new(Text::new(bl.unwrap_or_default())),
            priv_level: AtomicCell::new(p),
        }));
        user.set_reserved(names);
        user
    }

    pub fn id(&self) -> usize {
        self.0.id
    }

    pub fn set_reserved(&self, names: Option<&str>) {
        let mut reserved = self.0.reserved.lock();
        reserved.clear();
        if let Some(names) = names {
            for name in names.split(',') {
                // Add a reserved name (trimmed), unless it's empty.
                let name = name.trim_matches(isspace);
                if !name.is_empty() {
                    reserved.push(Text::new(name));
                }
            }
        }
    }

    pub fn add_session(&self, session: Session) {
        self.0.sessions.lock().push(session);
    }

    pub fn remove_session(&self, session: &Session) {
        self.0.sessions.lock().retain(|s| s != session);
    }

    pub fn password(&self) -> String {
        self.0.password.lock().clone()
    }

    pub fn set_password(&self, value: impl Into<String>) {
        *self.0.password.lock() = value.into();
    }

    pub fn sessions(&self) -> Vec<Session> {
        self.0.sessions.lock().clone()
    }

    pub fn username(&self) -> Text {
        self.0.user.clone()
    }

    pub fn reserved(&self) -> Vec<Text> {
        self.0.reserved.lock().clone()
    }

    // Get the default blurb, which is empty if there is none.
    pub fn blurb(&self) -> Text {
        self.0.blurb.lock().clone()
    }

    pub fn set_blurb(&self, value: impl Into<Text>) {
        *self.0.blurb.lock() = value.into();
    }

    pub fn priv_level(&self) -> i32 {
        self.0.priv_level.load()
    }

    pub fn set_priv_level(&self, value: i32) {
        self.0.priv_level.store(value);
    }

    // Check if the user has been removed from the password file.
    pub fn removed(&self) -> bool {
        USER_MANAGER.update_all(); // Update user accounts.
        !USER_MANAGER.0.users.lock().contains(self)
    }

    // Find the reserved name (if any) of this user which matches the given name.
    pub fn find_reserved(&self, name: &str) -> Option<Text> {
        self.0.reserved.lock().iter().find(|reserved| **reserved == name).cloned()
    }
}

// User manager handle: the users in the system, which are read from the
// password file.  (These are static members of the C++ User class.)
#[derive(Clone, Debug)]
pub struct UserManager(pub Arc<UserManagerInner>);

#[derive(Debug)]
pub struct UserManagerInner {
    pub users: Mutex<Vec<User>>,      // List of users in system.
    pub removed: Mutex<Vec<User>>,    // Users removed from password file.
    pub last_update: AtomicCell<i64>, // When the password file read last was modified.
}

impl UserManager {
    pub fn new() -> Self {
        UserManager(Arc::new(UserManagerInner { users: Mutex::new(Vec::new()), removed: Mutex::new(Vec::new()), last_update: AtomicCell::new(0) }))
    }

    pub fn get_user(&self, login: &str) -> Option<User> {
        self.0.users.lock().iter().find(|u| u.0.user == login).cloned()
    }

    pub fn update(&self, login: &str, pass: Option<&str>, names: Option<&str>, defblurb: Option<&str>, p: i32) -> User {
        let u = self.get_user(login).unwrap_or_else(|| {
            // Reuse the user object if the user was removed from the password
            // file and then restored, so existing sessions still refer to the
            // same user.
            let mut removed = self.0.removed.lock();
            let u = match removed.iter().position(|u| u.0.user == login) {
                Some(pos) => removed.remove(pos),
                None => User::new(login, pass, names, defblurb, p),
            };
            self.0.users.lock().push(u.clone());
            u
        });
        u.set_password(pass.unwrap_or_default());
        u.set_reserved(names);
        u.set_blurb(defblurb.unwrap_or_default());
        u.set_priv_level(p);
        u
    }

    // Update all user entries from password file.
    pub fn update_all(&self) {
        // Skip update if password file is unchanged.
        let mtime = fs::metadata("passwd").map_or(0, |st| st.mtime());
        if mtime != 0 && mtime == self.0.last_update.load() {
            return;
        }

        if let Ok(pw) = fs::read("passwd") {
            let mut found = Vec::new(); // Users found in password file.

            // (Each line is read whole, however long it is.)
            for line in pw.split_inclusive(|&byte| byte == b'\n') {
                let line = from_latin1(line);

                if line.starts_with('#') {
                    continue;
                }
                let mut fields = line.splitn(4, ':');
                let (Some(username), Some(password), Some(names), Some(privilege)) = (fields.next(), fields.next(), fields.next(), fields.next()) else {
                    continue;
                };
                found.push(self.update(username, Some(password), Some(names), None, atoi(privilege)));
            }

            // Keep the "guest" account.
            #[cfg(feature = "guest-access")]
            found.extend(self.get_user("guest"));

            // Remove any users no longer in the password file.
            let gone: Vec<User> = self.0.users.lock().iter().filter(|u| !found.contains(u)).cloned().collect();
            for g in gone {
                self.0.users.lock().retain(|u| *u != g);

                // Close any detached sessions, which could never be reattached.
                // (Not immediately, since sessions may be in use by the caller.)
                for s in g.sessions().iter().filter(|s| s.telnet().is_none()) {
                    s.removed_user_event();
                }
                self.0.removed.lock().push(g);
            }

            // Save modification time, unless the file could still be modified
            // again within the same second.
            self.0.last_update.store(if mtime < Timestamp::now().time() { mtime } else { 0 });
        }

        // Create the "guest" account.
        #[cfg(feature = "guest-access")]
        self.update("guest", None, None, None, 0);
    }

    // Find the user (if any) with a reserved name matching the given name.
    pub fn find_reserved(&self, name: &str) -> Option<(Text, User)> {
        self.update_all(); // Update user accounts.

        let users = self.0.users.lock().clone();
        for u in users {
            if let Some(reserved) = u.find_reserved(name) {
                return Some((reserved, u));
            }
        }
        None
    }
}

impl Default for UserManager {
    fn default() -> Self {
        Self::new()
    }
}

// Password verification
pub fn verify_password(input: &str, encrypted: &str) -> bool {
    // First try modern Argon2 verification
    if let Ok(parsed_hash) = PasswordHash::new(encrypted) {
        let argon2 = Argon2::default();
        return argon2.verify_password(input.as_bytes(), &parsed_hash).is_ok();
    }

    // Fallback to legacy crypt() verification for backward compatibility
    verify_crypt_password(input, encrypted)
}

// Legacy crypt() password verification for backward compatibility
fn verify_crypt_password(input: &str, encrypted: &str) -> bool {
    // This supports various crypt formats including DES, MD5, SHA-256, SHA-512,
    // etc.  The password is checked as it was typed, in ISO Latin-1.
    pwhash::unix::verify(latin1(input), encrypted)
}

// Password hashing for new passwords
pub fn hash_password(password: &str) -> password_hash::Result<String> {
    let salt = SaltString::generate(&mut OsRng);
    let argon2 = Argon2::default();
    let password_hash = argon2.hash_password(password.as_bytes(), &salt)?;
    Ok(password_hash.to_string())
}

const fn assert_send_sync_static<T: Send + Sync + 'static>() {}
const _: () = {
    assert_send_sync_static::<User>();
    assert_send_sync_static::<UserInner>();
    assert_send_sync_static::<UserManager>();
    assert_send_sync_static::<UserManagerInner>();
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_verify_argon2_password() {
        let encrypted = hash_password("secret").unwrap();
        assert!(encrypted.starts_with("$argon2"));
        assert!(verify_password("secret", &encrypted));
        assert!(!verify_password("Secret", &encrypted));
    }

    #[test]
    fn test_verify_crypt_password() {
        // Traditional crypt() format, as generated by makepw.
        assert!(verify_password("secret", "uFr39Q0ofEu4Y"));
        assert!(!verify_password("Secret", "uFr39Q0ofEu4Y"));
        // Other crypt() formats start with "$", like Argon2 hashes do.
        assert!(verify_password("password", "$1$5pZSV9va$azfrPr6af3Fc7dLblQXVa0"));
        assert!(!verify_password("passwor", "$1$5pZSV9va$azfrPr6af3Fc7dLblQXVa0"));
        // Anything else never matches.
        assert!(!verify_password("secret", ""));
        assert!(!verify_password("", ""));
        assert!(!verify_password("secret", "*"));
    }

    #[test]
    #[allow(deprecated)]
    fn test_verify_password_as_typed() {
        // An accented character is one byte for crypt(), as in the C++ server.
        let typed = "caf\u{e9}";
        let encrypted = pwhash::unix_crypt::hash_with("ab", latin1(typed)).unwrap();
        assert!(verify_password(typed, &encrypted));
        assert!(!verify_password("cafe", &encrypted));
    }
}
