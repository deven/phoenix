// -*- Rust -*-
//
// User class interface and implementation.
//
// Copyright 1992-2021 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

use crate::atomic::{AtomicOrdSet, AtomicText, AtomicTextOption, AtomicVector};
use crate::session::Session;
use crate::string::{atoi, from_latin1, isspace, latin1};
use crate::text::Text;
use crate::timestamp::Timestamp;
use argon2::Argon2;
use argon2::password_hash::rand_core::OsRng;
use argon2::password_hash::{self, PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use im::Vector;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::sync::atomic::{AtomicI32, AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock};

// List of users in system, in the order they appear in the "passwd" file.
pub static USERS: LazyLock<AtomicVector<User>> = LazyLock::new(AtomicVector::empty);

// Users removed from password file.
pub static REMOVED: LazyLock<AtomicVector<User>> = LazyLock::new(AtomicVector::empty);

// The user manager, which reads the users from the "passwd" file.
pub static USER_MANAGER: LazyLock<UserManager> = LazyLock::new(UserManager::new);

static USER_COUNTER: AtomicUsize = AtomicUsize::new(1); // Next user ID.

// User handle.  (This is cheap to clone; all clones refer to the same user.)
#[derive(Clone, Debug)]
pub struct User(pub Arc<UserInner>);

// Data about a particular user.
#[derive(Debug)]
pub struct UserInner {
    pub id: usize,                       // user ID, unique while the server runs
    pub sessions: AtomicOrdSet<Session>, // sessions for this user
    pub username: AtomicText,            // account name
    pub password: AtomicTextOption,      // password for this account
    pub reserved: AtomicVector<Text>,    // reserved user names (pseudos)
    pub blurb: AtomicTextOption,         // default blurb
    pub priv_level: AtomicI32,           // privilege level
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
        let id = USER_COUNTER.fetch_add(1, Ordering::Relaxed);
        let user = User(Arc::new(UserInner {
            id,
            sessions: AtomicOrdSet::empty(),
            username: AtomicText::new(Text::new(login)),
            password: AtomicTextOption::new(pass.map(Text::new)),
            reserved: AtomicVector::empty(),
            blurb: AtomicTextOption::new(bl.map(Text::new)),
            priv_level: AtomicI32::new(p),
        }));
        user.set_reserved(names);
        user
    }

    pub fn id(&self) -> usize {
        self.0.id
    }

    pub fn set_reserved(&self, names: Option<&str>) {
        let mut reserved = Vector::new();
        if let Some(names) = names {
            for name in names.split(',') {
                // Add a reserved name (trimmed), unless it's empty.
                let name = name.trim_matches(isspace);
                if !name.is_empty() {
                    reserved.push_back(Text::new(name));
                }
            }
        }
        self.0.reserved.set(reserved);
    }

    pub fn add_session(&self, session: Session) {
        let mut sessions = self.0.sessions.snapshot();
        sessions.insert(session);
        self.0.sessions.set(sessions);
    }

    pub fn remove_session(&self, session: &Session) {
        let mut sessions = self.0.sessions.snapshot();
        sessions.remove(session);
        self.0.sessions.set(sessions);
    }

    // Get the password, which may be an empty one.
    pub fn password(&self) -> Option<Text> {
        self.0.password.snapshot()
    }

    pub fn set_password(&self, value: Option<Text>) {
        self.0.password.set(value);
    }

    pub fn sessions(&self) -> im::OrdSet<Session> {
        self.0.sessions.snapshot()
    }

    pub fn username(&self) -> Text {
        self.0.username.snapshot()
    }

    pub fn reserved(&self) -> im::Vector<Text> {
        self.0.reserved.snapshot()
    }

    // Get the default blurb, if there is one.
    pub fn blurb(&self) -> Option<Text> {
        self.0.blurb.snapshot()
    }

    pub fn set_blurb(&self, value: Option<Text>) {
        self.0.blurb.set(value);
    }

    pub fn priv_level(&self) -> i32 {
        self.0.priv_level.load(Ordering::Relaxed)
    }

    pub fn set_priv_level(&self, value: i32) {
        self.0.priv_level.store(value, Ordering::Relaxed);
    }

    // Check if the user has been removed from the password file.
    pub fn removed(&self) -> bool {
        USER_MANAGER.update_all(); // Update user accounts.
        !USERS.snapshot().contains(self)
    }

    // Find the reserved name (if any) of this user which matches the given name.
    pub fn find_reserved(&self, name: &str) -> Option<Text> {
        let reserved = self.0.reserved.snapshot();
        reserved.iter().find(|reserved| **reserved == name).cloned()
    }
}

// User manager handle: the users in the system, which are read from the
// password file.  (These are static members of the C++ User class.)
#[derive(Clone, Debug)]
pub struct UserManager(pub Arc<UserManagerInner>);

#[derive(Debug)]
pub struct UserManagerInner {
    pub last_update: AtomicI64, // When the password file read last was modified.
}

impl UserManager {
    pub fn new() -> Self {
        UserManager(Arc::new(UserManagerInner { last_update: AtomicI64::new(0) }))
    }

    pub fn get_user(&self, login: &str) -> Option<User> {
        USERS.snapshot().iter().find(|u| u.username() == login).cloned()
    }

    pub fn update(&self, login: &str, pass: Option<&str>, names: Option<&str>, defblurb: Option<&str>, p: i32) -> User {
        let u = self.get_user(login).unwrap_or_else(|| {
            // Reuse the user object if the user was removed from the password file and then restored, so existing
            // sessions still refer to the same user.
            let u = match REMOVED.snapshot().iter().find(|u| u.username() == login) {
                Some(u) => {
                    REMOVED.set(REMOVED.snapshot().into_iter().filter(|other| other != u).collect());
                    u.clone()
                }
                None => User::new(login, pass, names, defblurb, p),
            };
            let mut users = USERS.snapshot();
            users.push_back(u.clone());
            USERS.set(users);
            u
        });
        u.set_password(pass.map(Text::new));
        u.set_reserved(names);
        u.set_blurb(defblurb.map(Text::new));
        u.set_priv_level(p);
        u
    }

    // Update all user entries from password file.
    pub fn update_all(&self) {
        // Skip update if password file is unchanged.
        let mtime = fs::metadata("passwd").map_or(0, |st| st.mtime());
        if mtime != 0 && mtime == self.0.last_update.load(Ordering::Relaxed) {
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
            let (users, gone): (Vec<User>, Vec<User>) = USERS.snapshot().into_iter().partition(|u| found.contains(u));
            USERS.set(users.into_iter().collect());
            for g in gone {
                let mut removed = REMOVED.snapshot();
                removed.push_back(g.clone());
                REMOVED.set(removed);

                // Close any detached sessions, which could never be reattached.  (Not immediately, since sessions may
                // be in use by the caller.)
                for s in g.sessions().iter().filter(|s| s.telnet().is_none()) {
                    s.removed_user_event();
                }
            }

            // Save modification time, unless the file could still be modified again within the same second.
            self.0.last_update.store(if mtime < Timestamp::now().time() { mtime } else { 0 }, Ordering::Relaxed);
        }

        // Create the "guest" account.
        #[cfg(feature = "guest-access")]
        self.update("guest", None, None, None, 0);
    }

    // Find the user (if any) with a reserved name matching the given name.
    pub fn find_reserved(&self, name: &str) -> Option<(Text, User)> {
        self.update_all(); // Update user accounts.

        let users = USERS.snapshot();
        for u in users.iter() {
            if let Some(reserved) = u.find_reserved(name) {
                return Some((reserved, u.clone()));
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
