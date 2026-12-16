// -*- Rust -*-
//
// User class interface and implementation.
//
// Copyright 1992-2026 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

use crate::atomic::{AtomicBTreeSet, AtomicText, AtomicTextOption, AtomicVec};
use crate::session::{Session, SessionMsg};
use crate::string::{atoi, from_latin1, isspace, latin1, strerror};
use crate::text::{Text, TextStr};
use crate::timestamp::Timestamp;
use arc_swap::ArcSwap;
use argon2::Argon2;
use argon2::password_hash::rand_core::OsRng;
use argon2::password_hash::{self, PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use parking_lot::Mutex;
use std::collections::hash_map::Entry;
use std::collections::{BTreeSet, HashMap};
use std::error::Error;
use std::fmt;
use std::fs;
use std::io::{self, ErrorKind};
use std::os::unix::fs::MetadataExt;
use std::sync::atomic::{AtomicI32, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock};
use tokio::sync::{mpsc, oneshot};
use tracing::{instrument, warn};

// The user manager, which reads the users from the "passwd" file.
pub static USER_MANAGER: LazyLock<UserManager> = LazyLock::new(UserManager::new);

static USER_COUNTER: AtomicUsize = AtomicUsize::new(1); // Next user ID.

// User handle.  (This is cheap to clone; all clones refer to the same user.)
#[derive(Clone, Debug)]
pub struct User(pub Arc<UserInner>);

// Data about a particular user.
#[derive(Debug)]
pub struct UserInner {
    pub id: usize,                         // user ID, unique while the server runs
    pub sessions: AtomicBTreeSet<Session>, // sessions for this user
    pub username: AtomicText,              // account name
    pub password: AtomicTextOption,        // password for this account
    pub reserved: AtomicVec<Text>,         // reserved user names (pseudos)
    pub blurb: AtomicTextOption,           // default blurb
    pub priv_level: AtomicI32,             // privilege level
}

// Users are compared by identity, and ordered and hashed by ID.  (It comes to the same, since each has an ID of its own, but
// a long list can be searched without looking at any of the users in it.)
impl PartialEq for User {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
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
            sessions: AtomicBTreeSet::empty(),
            username: AtomicText::new(Text::new(login)),
            password: AtomicTextOption::new(pass.map(Text::new)),
            reserved: AtomicVec::empty(),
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
        let mut reserved = Vec::new();
        if let Some(names) = names {
            for name in names.split(',') {
                // Add a reserved name (trimmed), unless it's empty.
                let name = name.trim_matches(isspace);
                if !name.is_empty() {
                    reserved.push(Text::new(name));
                }
            }
        }
        self.0.reserved.set(reserved);
    }

    pub fn add_session(&self, session: Session) {
        self.0.sessions.insert(session);
    }

    pub fn remove_session(&self, session: &Session) {
        self.0.sessions.remove(session);
    }

    // Get the password, which may be an empty one.
    pub fn password(&self) -> Option<Text> {
        self.0.password.snapshot()
    }

    pub fn set_password(&self, value: Option<Text>) {
        self.0.password.set(value);
    }

    pub fn sessions(&self) -> Arc<BTreeSet<Session>> {
        self.0.sessions.snapshot()
    }

    pub fn username(&self) -> Text {
        self.0.username.snapshot()
    }

    pub fn reserved(&self) -> Arc<Vec<Text>> {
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

    // Check if the user has been removed from the password file.  (Update the user accounts first, if it matters that
    // they are up to date.)
    pub fn removed(&self) -> bool {
        USER_MANAGER.get_user(&self.username()).as_ref() != Some(self)
    }
}

// The users in the system, in the order they appear in the "passwd" file, with the "guest" account after them (unless it is in
// the file).  This never changes: when the file is read again, it is replaced as a whole.
#[derive(Debug, Default)]
pub struct Accounts {
    users: Vec<User>,
    logins: HashMap<Text, User>,   // users by account name, in any case
    reserved: HashMap<Text, User>, // users by reserved name, in any case; the first one, if several reserve the same name
}

impl Accounts {
    // Add a user, unless there is one with the same account name.
    fn add(&mut self, user: &User) {
        if let Entry::Vacant(entry) = self.logins.entry(user.username()) {
            entry.insert(user.clone());
            self.users.push(user.clone());
        }
    }

    // Find the users by their reserved names, once these are known.
    fn index_reserved(&mut self) {
        self.reserved.clear();
        for user in &self.users {
            for name in user.reserved().iter() {
                self.reserved.entry(name.clone()).or_insert_with(|| user.clone());
            }
        }
    }
}

// Messages to the user manager.
#[derive(Debug)]
pub enum UserManagerMsg {
    Reload(oneshot::Sender<()>), // read the password file again if it has changed, and reply when that is done
}

// User manager handle: the users in the system, which are read from the password file.  (These are static members of
// the C++ User class.)
#[derive(Clone, Debug)]
pub struct UserManager(pub Arc<UserManagerInner>);

#[derive(Debug)]
pub struct UserManagerInner {
    pub tx: mpsc::UnboundedSender<UserManagerMsg>,                  // mailbox of the user manager
    pub rx: Mutex<Option<mpsc::UnboundedReceiver<UserManagerMsg>>>, // receiver for the mailbox, until the task starts
    pub accounts: ArcSwap<Accounts>,                                // the users in the system
}

// User manager actor: its task is the only one which changes the accounts.
#[derive(Debug)]
pub struct UserManagerObj {
    manager: UserManager,                        // handle of the user manager
    rx: mpsc::UnboundedReceiver<UserManagerMsg>, // mailbox of the user manager
    removed: HashMap<Text, User>,                // users removed from the password file, by account name
    guests: bool,                                // is there a guest account?
    last_update: i64,                            // when the password file read last was modified
    error: Option<ErrorKind>,                    // error from reading the password file last, if any
}

impl UserManager {
    pub fn new() -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        UserManager(Arc::new(UserManagerInner { tx, rx: Mutex::new(Some(rx)), accounts: ArcSwap::default() }))
    }

    // Start the task of the user manager.
    pub fn spawn(&self, guests: bool) {
        let rx = self.0.rx.lock().take();
        if let Some(rx) = rx {
            tokio::spawn(UserManagerObj { manager: self.clone(), rx, removed: HashMap::new(), guests, last_update: 0, error: None }.run());
        }
    }

    // Update all user entries from password file, if it has changed.
    pub async fn update_all(&self) {
        let (reply, updated) = oneshot::channel();
        let _ = self.0.tx.send(UserManagerMsg::Reload(reply));
        let _ = updated.await;
    }

    // Check a password against an encrypted one.  (This is slow on purpose, so it is done on a thread of its own, and
    // not on one which other tasks are waiting for.)
    #[instrument(level = "debug", skip_all)]
    pub async fn check_password(&self, input: &str, encrypted: &str) -> bool {
        let (input, encrypted) = (input.to_string(), encrypted.to_string());
        tokio::task::spawn_blocking(move || verify_password(&input, &encrypted)).await.unwrap_or(false)
    }

    pub fn get_user(&self, login: &str) -> Option<User> {
        self.0.accounts.load().logins.get(TextStr::new(login)).cloned()
    }

    // Find the user (if any) with a reserved name matching the given name.  (Update the user accounts first, if it
    // matters that they are up to date.)
    pub fn find_reserved(&self, name: &str) -> Option<(Text, User)> {
        self.0.accounts.load().reserved.get_key_value(TextStr::new(name)).map(|(reserved, u)| (reserved.clone(), u.clone()))
    }
}

impl UserManagerObj {
    // Act on the messages sent to the user manager.
    pub async fn run(mut self) {
        while let Some(msg) = self.rx.recv().await {
            match msg {
                UserManagerMsg::Reload(reply) => {
                    self.update_all().await;
                    let _ = reply.send(());
                }
            }
        }
    }

    // Update a user, or create one, and add it to the accounts being read.
    fn update(&mut self, accounts: &mut Accounts, login: &str, pass: Option<&str>, names: Option<&str>, defblurb: Option<&str>, p: i32) {
        // Reuse the user object if the user was removed from the password file and then restored, so existing sessions
        // still refer to the same user.
        let u = accounts
            .logins
            .get(TextStr::new(login))
            .cloned()
            .or_else(|| self.manager.get_user(login))
            .or_else(|| self.removed.remove(TextStr::new(login)))
            .unwrap_or_else(|| User::new(login, pass, names, defblurb, p));
        u.set_password(pass.map(Text::new));
        u.set_reserved(names);
        u.set_blurb(defblurb.map(Text::new));
        u.set_priv_level(p);
        accounts.add(&u);
    }

    // Update all user entries from password file.
    #[instrument(level = "debug", skip_all)]
    async fn update_all(&mut self) {
        // Skip update if password file is unchanged.
        let last_update = self.last_update;
        let file = tokio::task::spawn_blocking(move || {
            let mtime = fs::metadata("passwd").map_or(0, |st| st.mtime());
            if mtime != 0 && mtime == last_update { None } else { Some((mtime, fs::read("passwd"))) }
        });
        let (mtime, pw) = match file.await {
            Ok(Some(file)) => file,
            Ok(None) => {
                self.error = None;
                return;
            }
            Err(_) => return,
        };

        // Report an error, once until it is gone or changes.  (All accounts stay as they are.)
        let error = pw.as_ref().err().map(io::Error::kind);
        if let Err(e) = &pw
            && error != self.error
        {
            let strerror = strerror(e);
            warn!("UserManager::update_all(): passwd: {strerror}");
        }
        self.error = error;

        // Read all accounts before replacing the ones there are.
        let before = self.manager.0.accounts.load_full();
        let mut accounts = Accounts::default();

        if let Ok(pw) = pw {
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
                self.update(&mut accounts, username, Some(password), Some(names), None, atoi(privilege));
            }

            // Save modification time, unless the file could still be modified again within the same second.
            self.last_update = if mtime < Timestamp::now().time() { mtime } else { 0 };
        } else {
            before.users.iter().for_each(|u| accounts.add(u));
        }

        // Create the "guest" account.
        if self.guests {
            self.update(&mut accounts, "guest", None, None, None, 0);
        }

        accounts.index_reserved();
        let accounts = Arc::new(accounts);
        self.manager.0.accounts.store(accounts.clone());

        // Remember any users no longer in the password file.
        for u in before.users.iter().filter(|u| !accounts.logins.contains_key(&u.username())) {
            self.removed.insert(u.username(), u.clone());

            // Close any detached sessions, which could never be reattached.  (Not immediately, since sessions may be in
            // use by the caller.)
            for s in u.sessions().iter().filter(|s| s.editor().is_none()) {
                s.send(SessionMsg::UserRemoved);
            }
        }
    }
}

impl Default for UserManager {
    fn default() -> Self {
        Self::new()
    }
}

// Error from this module.
#[derive(Debug)]
pub enum UserError {
    PasswordHash(password_hash::Error), // a new password can't be hashed
}

impl Error for UserError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::PasswordHash(err) => Some(err),
        }
    }
}

impl fmt::Display for UserError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::PasswordHash(err) => write!(f, "Password hashing failed: {err}"),
        }
    }
}

impl From<password_hash::Error> for UserError {
    fn from(err: password_hash::Error) -> Self {
        Self::PasswordHash(err)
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
    // This supports various crypt formats including DES, MD5, SHA-256, SHA-512, etc.  The password is checked as it was
    // typed, in ISO Latin-1.
    pwhash::unix::verify(latin1(input), encrypted)
}

// Password hashing for new passwords
pub fn hash_password(password: &str) -> Result<String, UserError> {
    let salt = SaltString::generate(&mut OsRng);
    let argon2 = Argon2::default();
    let password_hash = argon2.hash_password(password.as_bytes(), &salt)?;
    Ok(password_hash.to_string())
}

const fn assert_send_sync_static<T: Send + Sync + 'static>() {}
const _: () = {
    assert_send_sync_static::<Accounts>();
    assert_send_sync_static::<User>();
    assert_send_sync_static::<UserError>();
    assert_send_sync_static::<UserInner>();
    assert_send_sync_static::<UserManager>();
    assert_send_sync_static::<UserManagerInner>();
    assert_send_sync_static::<UserManagerMsg>();
    assert_send_sync_static::<UserManagerObj>();
};

#[cfg(test)]
mod tests {
    use super::*;

    // A password is checked on a thread of its own, so that other tasks carry on meanwhile, even with a single thread
    // to run them.
    #[tokio::test]
    async fn test_check_password() {
        let manager = UserManager::new();
        let hash = hash_password("secret").unwrap();
        let mut check = std::pin::pin!(manager.check_password("secret", &hash));
        let mut turns = 0;
        let correct = loop {
            tokio::select! {
                biased;
                correct = &mut check => break correct,
                () = tokio::task::yield_now() => turns += 1,
            }
        };
        assert!(correct);
        assert!(turns > 0);
        assert!(!manager.check_password("wrong", &hash).await);
        assert!(!manager.check_password("secret", "").await);
    }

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
