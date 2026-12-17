// -*- Rust -*-
//
// User accounts, and the password file.
//
// Copyright 1992-2026 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

use crate::atomic::{AtomicBTreeSet, AtomicText, AtomicTextOption, AtomicVec};
use crate::session::{Session, SessionMsg};
use crate::text::{Text, TextStr};
use crate::timestamp::Timestamp;
use arc_swap::ArcSwap;
use argon2::Argon2;
use argon2::password_hash::rand_core::OsRng;
use argon2::password_hash::{self, PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use async_backtrace::framed;
use parking_lot::Mutex;
use std::collections::hash_map::Entry;
use std::collections::{BTreeSet, HashMap};
use std::error::Error;
use std::fmt;
use std::fs::{self, File, OpenOptions, Permissions};
use std::io::{self, ErrorKind, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt, fchown};
use std::path::Path;
use std::sync::atomic::{AtomicI32, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock};
use std::thread;
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, oneshot};
use tokio::time::{self, MissedTickBehavior};
use tracing::{instrument, warn};

// The user manager, which reads the users from the "passwd" file.
pub static USER_MANAGER: LazyLock<UserManager> = LazyLock::new(UserManager::new);

// How often to look for changes of the "passwd" file.
const PASSWD_CHECK_INTERVAL: Duration = Duration::from_secs(1);

// How long to wait for the "passwd" file to be complete.
const PASSWD_WAIT: Wait = Wait { usual: Duration::from_millis(20), doubtful: Duration::from_secs(1), limit: Duration::from_secs(3) };

// Size of a disk block.  (Larger ones are multiples of this.)
const BLOCK_SIZE: u64 = 512;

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
                let name = name.trim();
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
    logins: HashMap<Text, Account>, // accounts by name, in any case
    reserved: HashMap<Text, User>,  // users by reserved name, in any case; the first one, if several reserve the same name
    lines: Vec<String>,             // all lines of the file as they were read, to be able to write it again
}

// An account, and the line of the file it is from, if any.  (The last one, if there are several.)
#[derive(Clone, Debug)]
pub struct Account {
    user: User,
    line: Option<usize>,
}

impl Accounts {
    // Add a user from a line of the file, if any.  If there is one with the same account name, only the line is remembered.
    fn add(&mut self, user: &User, line: Option<usize>) {
        match self.logins.entry(user.username()) {
            Entry::Occupied(mut entry) => entry.get_mut().line = line.or(entry.get().line),
            Entry::Vacant(entry) => {
                entry.insert(Account { user: user.clone(), line });
                self.users.push(user.clone());
            }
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
    Reload(oneshot::Sender<()>),                     // read the password file again if it has changed, and reply when that is done
    Restore(oneshot::Sender<Result<(), UserError>>), // write the password file again if it is damaged
    Guests(bool),                                    // have a guest account from now on, or none
    ChangePassword(PasswordChange, oneshot::Sender<Result<(), UserError>>), // change a password in the password file
}

// Change of the password of an account.
#[derive(Debug)]
pub struct PasswordChange {
    username: Text, // account name
    old: Text,      // encrypted password before, which the user knew
    new: String,    // encrypted password from now on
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

// What a file looks like from outside.  If this is the same, the file wasn't changed, nor replaced by another.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FileStamp {
    inode: u64,
    size: u64,
    mtime: (i64, i64), // when it was last modified: seconds and nanoseconds
}

impl FileStamp {
    // Look at a file.
    fn of(path: &Path) -> io::Result<Self> {
        let st = fs::metadata(path)?;
        Ok(Self { inode: st.ino(), size: st.size(), mtime: (st.mtime(), st.mtime_nsec()) })
    }
}

// How long to wait for a file which may be being written.
#[derive(Clone, Copy, Debug)]
pub struct Wait {
    usual: Duration,    // how long it must stay the same
    doubtful: Duration, // how long it must stay the same if only a part of it seems to be there
    limit: Duration,    // when to give up
}

// Read a file, unless it is the one which was loaded already.  It may be being written, so it is only used if it is still the same
// after a while, and wasn't modified either.  (Both times, it could have been empty because it was just about to be written.)
//
// This takes longer if there may be more to come: if the file is smaller than the last one, if it doesn't end with a newline, or if
// its size is a number of whole blocks.  If it keeps changing up to the time limit, that is an error.
fn read_if_changed(path: &Path, loaded: Option<FileStamp>, last_size: u64, wait: Wait) -> io::Result<Option<(FileStamp, Vec<u8>)>> {
    let start = Instant::now();
    let stamp = FileStamp::of(path)?;
    if Some(stamp) == loaded {
        return Ok(None);
    }
    let mut before = (stamp, fs::read(path)?);
    let mut since = Instant::now();
    while start.elapsed() < wait.limit {
        thread::sleep(wait.usual);
        let stamp = FileStamp::of(path)?;
        let doubtful = before.0.size < last_size || before.0.size.is_multiple_of(BLOCK_SIZE) || !before.1.ends_with(b"\n");
        if doubtful && stamp == before.0 && since.elapsed() < wait.doubtful {
            continue;
        }
        let now = (stamp, fs::read(path)?);
        if now == before {
            return Ok(Some(now));
        }
        before = now;
        since = Instant::now();
    }
    Err(io::Error::new(ErrorKind::ResourceBusy, "File is still changing"))
}

// Write a file so that it is never there in part: write another one first, and only replace it when that has worked.  The file
// there was is kept as a backup.  (It belongs to the same user and has the same permissions, if possible.)
fn write_file(dir: &Path, name: &str, contents: &[u8]) -> io::Result<()> {
    let path = dir.join(name);
    let new = dir.join(format!(".{name}"));
    let backup = dir.join(format!("{name}.bak"));

    let st = fs::metadata(&path).ok();
    let write = || {
        if let Err(e) = fs::remove_file(&new)
            && e.kind() != ErrorKind::NotFound
        {
            return Err(e);
        }
        let mut file = OpenOptions::new().write(true).create_new(true).mode(0o600).open(&new)?;
        file.write_all(contents)?;
        if let Some(st) = st.as_ref().filter(|st| st.is_file()) {
            let _ = fchown(&file, Some(st.uid()), Some(st.gid())); // (Only root can give files away.)
            file.set_permissions(Permissions::from_mode(st.mode() & 0o777))?;
        }
        file.sync_all()
    };
    if let Err(e) = write() {
        let _ = fs::remove_file(&new);
        return Err(e);
    }

    if st.is_some() {
        fs::rename(&path, &backup)?;
    }
    if let Err(e) = fs::rename(&new, &path) {
        if st.is_some() {
            let _ = fs::rename(&backup, &path);
        }
        return Err(e);
    }
    let _ = File::open(dir).and_then(|dir| dir.sync_all()); // (The new file is in place, even if this fails.)
    Ok(())
}

// User manager actor: its task is the only one which changes the accounts.
#[derive(Debug)]
pub struct UserManagerObj {
    manager: UserManager,                        // handle of the user manager
    rx: mpsc::UnboundedReceiver<UserManagerMsg>, // mailbox of the user manager
    removed: HashMap<Text, User>,                // users removed from the password file, by account name
    guests: bool,                                // is there a guest account?
    loaded: Option<FileStamp>,                   // the password file read last, unless it could change without showing it
    complete: bool,                              // was that one complete?
    used: bool,                                  // was any file used yet?
    last_size: u64,                              // size of the password file read last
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
            tokio::spawn(
                UserManagerObj {
                    manager: self.clone(),
                    rx,
                    removed: HashMap::new(),
                    guests,
                    loaded: None,
                    complete: false,
                    used: false,
                    last_size: 0,
                    error: None,
                }
                .run(),
            );
        }
    }

    // Update all user entries from password file, if it has changed.
    #[framed]
    pub async fn update_all(&self) {
        let (reply, updated) = oneshot::channel();
        let _ = self.0.tx.send(UserManagerMsg::Reload(reply));
        let _ = updated.await;
    }

    // Have a guest account from now on, or none.  (Guests who are signed on stay.)
    pub fn set_guests(&self, guests: bool) {
        let _ = self.0.tx.send(UserManagerMsg::Guests(guests));
    }

    // Write the password file again, from the accounts as they were read last, if it is damaged or missing.
    #[instrument(level = "debug", skip_all)]
    #[framed]
    pub async fn restore(&self) -> Result<(), UserError> {
        let (reply, restored) = oneshot::channel();
        let _ = self.0.tx.send(UserManagerMsg::Restore(reply));
        restored.await.unwrap_or(Err(UserError::Stopped))
    }

    // Change the password of an account in the password file.  (Both are encrypted.  The old one must still be the same.)
    #[instrument(level = "debug", skip_all)]
    #[framed]
    pub async fn change_password(&self, username: Text, old: Text, new: String) -> Result<(), UserError> {
        let (reply, changed) = oneshot::channel();
        let _ = self.0.tx.send(UserManagerMsg::ChangePassword(PasswordChange { username, old, new }, reply));
        changed.await.unwrap_or(Err(UserError::Stopped))
    }

    // Encrypt a new password.  (This is slow on purpose, like checking one.)
    #[instrument(level = "debug", skip_all)]
    #[framed]
    pub async fn hash_password(&self, password: &str) -> Result<String, UserError> {
        let password = password.to_string();
        tokio::task::spawn_blocking(move || hash_password(&password)).await.unwrap_or(Err(UserError::Stopped))
    }

    // Check a password against an encrypted one.  (This is slow on purpose, so it is done on a thread of its own, and
    // not on one which other tasks are waiting for.)
    #[instrument(level = "debug", skip_all)]
    #[framed]
    pub async fn check_password(&self, input: &str, encrypted: &str) -> bool {
        let (input, encrypted) = (input.to_string(), encrypted.to_string());
        tokio::task::spawn_blocking(move || verify_password(&input, &encrypted)).await.unwrap_or(false)
    }

    pub fn get_user(&self, login: &str) -> Option<User> {
        self.0.accounts.load().logins.get(TextStr::new(login)).map(|account| account.user.clone())
    }

    // Find the user (if any) with a reserved name matching the given name.  (Update the user accounts first, if it
    // matters that they are up to date.)
    pub fn find_reserved(&self, name: &str) -> Option<(Text, User)> {
        self.0.accounts.load().reserved.get_key_value(TextStr::new(name)).map(|(reserved, u)| (reserved.clone(), u.clone()))
    }
}

impl UserManagerObj {
    // Act on the messages sent to the user manager, and look for changes of the password file meanwhile.
    #[framed]
    pub async fn run(mut self) {
        let mut timer = time::interval(PASSWD_CHECK_INTERVAL);
        timer.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                msg = self.rx.recv() => match msg {
                    Some(UserManagerMsg::Reload(reply)) => {
                        self.update_all().await;
                        let _ = reply.send(());
                    }
                    Some(UserManagerMsg::Guests(guests)) => self.set_guests(guests).await,
                    Some(UserManagerMsg::Restore(reply)) => {
                        let _ = reply.send(self.restore().await);
                    }
                    Some(UserManagerMsg::ChangePassword(change, reply)) => {
                        let _ = reply.send(self.change_password(change).await);
                    }
                    None => return,
                },
                // (This way, the accounts are usually up to date already when someone signs on.)
                _ = timer.tick() => self.update_all().await,
            }
        }
    }

    // Have a guest account from now on, or none.
    #[framed]
    async fn set_guests(&mut self, guests: bool) {
        self.guests = guests;
        self.loaded = None; // The file is read again, since it can have a "guest" account of its own.
        self.update_all().await;

        // If the file wasn't used, the account is still there.
        let accounts = self.manager.0.accounts.load_full();
        if !guests && let Some(Account { user: guest, line: None }) = accounts.logins.get(TextStr::new("guest")) {
            let mut new = Accounts { lines: accounts.lines.clone(), ..Accounts::default() };
            for user in accounts.users.iter().filter(|user| *user != guest) {
                new.add(user, accounts.logins.get(&user.username()).and_then(|account| account.line));
            }
            new.index_reserved();
            self.manager.0.accounts.store(Arc::new(new));
            self.removed.insert(guest.username(), guest.clone());
        }
    }

    // Write the password file again if it is damaged or missing.
    #[framed]
    async fn restore(&mut self) -> Result<(), UserError> {
        self.update_all().await;
        if self.error.is_none() && self.complete {
            return Err(UserError::NotDamaged);
        }
        let lines = self.manager.0.accounts.load().lines.concat();
        if lines.is_empty() {
            return Err(UserError::NotRead);
        }
        self.write(&lines).await
    }

    // Change a password.  Only this field of the line for the account is changed.
    #[framed]
    async fn change_password(&mut self, change: PasswordChange) -> Result<(), UserError> {
        let PasswordChange { username, old, new } = change;

        // (Any other changes of the file are read first, so they aren't undone.)
        self.update_all().await;
        if self.error.is_some() || !self.complete {
            return Err(UserError::Damaged);
        }
        let accounts = self.manager.0.accounts.load_full();
        let account = accounts.logins.get(&username).filter(|account| account.user.password() == Some(old));
        let Some(i) = account.and_then(|account| account.line) else { return Err(UserError::AccountChanged) };

        let mut lines = accounts.lines.clone();
        let mut fields = lines[i].splitn(3, ':');
        let (Some(username), Some(_), Some(rest)) = (fields.next(), fields.next(), fields.next()) else { return Err(UserError::AccountChanged) };
        lines[i] = format!("{username}:{new}:{rest}");
        self.write(&lines.concat()).await
    }

    // Write the password file, and read it again.
    #[framed]
    async fn write(&mut self, lines: &str) -> Result<(), UserError> {
        let contents = lines.chars().map(|c| c as u8).collect::<Vec<u8>>();
        self.last_size = contents.len() as u64;
        tokio::task::spawn_blocking(move || write_file(Path::new("."), "passwd", &contents))
            .await
            .unwrap_or_else(|e| Err(io::Error::other(e)))
            .map_err(UserError::Write)?;
        self.update_all().await;
        Ok(())
    }

    // Update a user, or create one, and add it to the accounts being read.
    #[expect(clippy::too_many_arguments)]
    fn update(&mut self, accounts: &mut Accounts, line: Option<usize>, login: &str, pass: Option<&str>, names: Option<&str>, defblurb: Option<&str>, p: i32) {
        // Reuse the user object if the user was removed from the password file and then restored, so existing sessions
        // still refer to the same user.
        let u = accounts
            .logins
            .get(TextStr::new(login))
            .map(|account| account.user.clone())
            .or_else(|| self.manager.get_user(login))
            .or_else(|| self.removed.remove(TextStr::new(login)))
            .unwrap_or_else(|| User::new(login, pass, names, defblurb, p));
        u.set_password(pass.map(Text::new));
        u.set_reserved(names);
        u.set_blurb(defblurb.map(Text::new));
        u.set_priv_level(p);
        accounts.add(&u, line);
    }

    // Update all user entries from password file.
    #[instrument(level = "debug", skip_all)]
    #[framed]
    async fn update_all(&mut self) {
        // Skip update if password file is unchanged.
        let (loaded, last_size) = (self.loaded, self.last_size);
        let file = tokio::task::spawn_blocking(move || read_if_changed(Path::new("passwd"), loaded, last_size, PASSWD_WAIT));
        let file = match file.await {
            Ok(Ok(None)) => {
                self.error = None;
                return;
            }
            Ok(file) => file,
            Err(_) => return,
        };

        // Report an error, once until it is gone or changes.  (All accounts stay as they are.)
        let error = file.as_ref().err().map(io::Error::kind);
        if let Err(e) = &file
            && error != self.error
        {
            warn!("Can't read the password file: {e}");
        }
        self.error = error;

        // If the file is empty, or ends without a newline, only a part of it was written, so it isn't used until it is complete,
        // however long that takes.  (A file with just a comment removes all accounts.)
        //
        // When the server starts, there are no accounts yet which could be kept.  Those which are in the file are better than
        // none, so it is used then, unless it is empty.
        let file = file.ok().flatten().filter(|(stamp, pw)| {
            let complete = pw.ends_with(b"\n");
            let used = complete || (!self.used && !pw.is_empty());
            if !complete {
                let problem = if pw.is_empty() { "is empty" } else { "doesn't end with a newline" };
                let result = if used { "accounts may be missing" } else { "accounts not changed" };
                warn!("The password file {problem}.  ({result})");
                self.loaded = Some(*stamp);
                self.complete = false;
            }
            self.used |= used;
            used
        });
        if file.is_none() && (!self.guests || self.manager.get_user("guest").is_some()) {
            return;
        }

        // Read all accounts before replacing the ones there are.
        let before = self.manager.0.accounts.load_full();
        let mut accounts = Accounts::default();

        if let Some((stamp, pw)) = file {
            // (Each line is read whole, however long it is.)
            for (i, line) in pw.split_inclusive(|&byte| byte == b'\n').enumerate() {
                let line: String = line.iter().map(|&byte| char::from(byte)).collect(); // (ISO Latin-1)

                let mut fields = line.splitn(4, ':');
                if !line.starts_with('#')
                    && let (Some(username), Some(password), Some(names), Some(privilege)) = (fields.next(), fields.next(), fields.next(), fields.next())
                {
                    // (There can be a comment after it, or further fields, which are ignored.  The field isn't logged: if the line is
                    // wrong, it could be part of the password.)
                    let privilege = privilege.split([':', '#']).next().unwrap_or_default().trim();
                    let level = privilege.parse().unwrap_or_else(|_| {
                        if !privilege.is_empty() {
                            warn!("The privilege level of \"{username}\" in the password file isn't a number.  (using 0)");
                        }
                        0
                    });
                    self.update(&mut accounts, Some(i), username, Some(password), Some(names), None, level);
                }
                accounts.lines.push(line);
            }

            // Remember the file, unless it could still be modified again within the same second.  (Not all file systems keep
            // more precise times.)
            self.complete = pw.ends_with(b"\n");
            if !self.complete {
                accounts.lines.clear(); // Don't write these again.
            }
            self.last_size = stamp.size;
            self.loaded = Some(stamp).filter(|stamp| stamp.mtime.0 < Timestamp::now().time());
        } else {
            accounts = Accounts { users: before.users.clone(), logins: before.logins.clone(), lines: before.lines.clone(), ..accounts };
        }

        // Create the "guest" account.
        if self.guests {
            self.update(&mut accounts, None, "guest", None, None, None, 0);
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
    Write(io::Error),                   // the password file can't be written
    NotDamaged,                         // the password file doesn't have to be restored
    NotRead,                            // no complete password file has been read, so it can't be restored
    Damaged,                            // the password file is damaged or missing, so it can't be changed
    AccountChanged,                     // the account was changed or removed by someone else meanwhile
    Stopped,                            // the user manager isn't running
}

impl Error for UserError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::PasswordHash(err) => Some(err),
            Self::Write(err) => Some(err),
            Self::NotDamaged | Self::NotRead | Self::Damaged | Self::AccountChanged | Self::Stopped => None,
        }
    }
}

impl fmt::Display for UserError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::PasswordHash(err) => write!(f, "Password hashing failed: {err}"),
            Self::Write(err) => {
                write!(f, "The password file can't be written: {err}")
            }
            Self::NotDamaged => write!(f, "The password file isn't damaged"),
            Self::NotRead => write!(f, "No complete password file has been read since the server started"),
            Self::Damaged => write!(f, "The password file is damaged or missing"),
            Self::AccountChanged => write!(f, "The account has been changed meanwhile"),
            Self::Stopped => write!(f, "The server is shutting down"),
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
    pwhash::unix::verify(input.chars().map(|c| c as u8).collect::<Vec<u8>>(), encrypted) // (ISO Latin-1)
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
    assert_send_sync_static::<Account>();
    assert_send_sync_static::<FileStamp>();
    assert_send_sync_static::<PasswordChange>();
    assert_send_sync_static::<User>();
    assert_send_sync_static::<UserError>();
    assert_send_sync_static::<UserInner>();
    assert_send_sync_static::<UserManager>();
    assert_send_sync_static::<UserManagerInner>();
    assert_send_sync_static::<UserManagerMsg>();
    assert_send_sync_static::<UserManagerObj>();
    assert_send_sync_static::<Wait>();
};

#[cfg(test)]
mod tests {
    use super::*;
    use nix::errno::Errno;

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

    // A file is only used when it is no longer being written.
    #[test]
    fn test_read_if_changed() {
        // (These are long, so that it doesn't matter if a thread has to wait for its turn.)
        const USUAL: Duration = Duration::from_millis(500);
        const WAIT: Wait = Wait { usual: USUAL, doubtful: USUAL, limit: Duration::from_secs(60) };

        let path = std::env::temp_dir().join(format!("phoenix-read-test-{}", std::process::id()));
        let new = path.with_extension("new");
        let read = |loaded, wait| loop {
            // (On a Windows drive, there is a moment without the file, or without its data, when it is replaced.)
            match read_if_changed(&path, loaded, 0, wait) {
                Err(e) if e.kind() == ErrorKind::NotFound || e.raw_os_error() == Some(Errno::ENODATA as i32) => {}
                result => break result.unwrap(),
            }
        };

        // One thread writes a line now and then, and at last replaces the file by another.
        fs::write(&path, "0\n").unwrap();
        let (stamp, data) = thread::scope(|scope| {
            scope.spawn(|| {
                for i in 1..20 {
                    thread::sleep(Duration::from_millis(20));
                    fs::write(&path, format!("{i}\n").repeat(i)).unwrap();
                }
                fs::write(&new, "new\n").unwrap();
                fs::rename(&new, &path).unwrap();
            });
            read(None, WAIT).unwrap()
        });
        assert_eq!(data, b"new\n");

        // It isn't read again unless it has changed.
        assert!(read(Some(stamp), WAIT).is_none());
        fs::write(&path, "changed\n").unwrap();
        assert_eq!(read(Some(stamp), WAIT).unwrap().1, b"changed\n");

        // It isn't used if it was empty twice, but was written in between.
        fs::write(&path, "").unwrap();
        let (_, data) = thread::scope(|scope| {
            scope.spawn(|| {
                thread::sleep(USUAL / 2);
                fs::write(&path, "some\n").unwrap();
                fs::write(&path, "").unwrap();
                thread::sleep(USUAL);
                fs::write(&path, "all\n").unwrap();
            });
            read(None, WAIT).unwrap()
        });
        assert_eq!(data, b"all\n");

        // If it doesn't stop changing, it isn't used.
        thread::scope(|scope| {
            let writer = scope.spawn(|| {
                for i in 0..100 {
                    fs::write(&path, "more\n".repeat(i)).unwrap();
                    thread::sleep(Duration::from_millis(20));
                }
            });
            assert!(read_if_changed(&path, None, 0, Wait { limit: USUAL * 2, ..WAIT }).is_err());
            assert!(!writer.is_finished());
        });

        fs::remove_file(&path).unwrap();
        assert!(read_if_changed(&path, None, 0, WAIT).is_err());
    }

    // A file is replaced as a whole, or not at all.
    #[test]
    fn test_write_file() {
        let dir = std::env::temp_dir().join(format!("phoenix-write-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let read = |name: &str| fs::read_to_string(dir.join(name)).ok();
        let mode = |name: &str| fs::metadata(dir.join(name)).unwrap().mode() & 0o777;

        // A new file can only be read by the server.  There is nothing to back up.
        write_file(&dir, "file", b"one\n").unwrap();
        assert_eq!((read("file").as_deref(), read("file.bak"), mode("file")), (Some("one\n"), None, 0o600));

        // The file there was is kept, and its permissions.  (A file left over from an attempt which failed doesn't matter.)
        fs::set_permissions(dir.join("file"), Permissions::from_mode(0o640)).unwrap();
        fs::write(dir.join(".file"), "left over").unwrap();
        write_file(&dir, "file", b"two\n").unwrap();
        assert_eq!((read("file").as_deref(), read("file.bak").as_deref(), mode("file")), (Some("two\n"), Some("one\n"), 0o640));
        assert_eq!(read(".file"), None);

        // If it can't be written, nothing is changed.
        fs::create_dir(dir.join(".file")).unwrap();
        assert!(write_file(&dir, "file", b"three\n").is_err());
        fs::remove_dir(dir.join(".file")).unwrap();
        assert_eq!((read("file").as_deref(), read("file.bak").as_deref()), (Some("two\n"), Some("one\n")));

        fs::remove_dir_all(&dir).unwrap();
    }

    // If there may be more to come, it takes longer until a file is used, unless the rest comes earlier.
    #[test]
    fn test_read_partial_file() {
        const WAIT: Wait = Wait { usual: Duration::from_millis(10), doubtful: Duration::from_secs(2), limit: Duration::from_secs(60) };

        let path = std::env::temp_dir().join(format!("phoenix-partial-test-{}", std::process::id()));
        let read = |contents: &str, last_size| {
            fs::write(&path, contents).unwrap();
            let start = Instant::now();
            let (_, data) = read_if_changed(&path, None, last_size, WAIT).unwrap().unwrap();
            assert_eq!(data, contents.as_bytes());
            start.elapsed()
        };

        assert!(read("one\ntwo\n", 8) < WAIT.doubtful);
        assert!(read("one\ntwo\n", 9) >= WAIT.doubtful); // smaller than before
        assert!(read("one\ntwo", 0) >= WAIT.doubtful); // incomplete line
        assert!(read("", 0) >= WAIT.doubtful);
        assert!(read(&"1234567\n".repeat(128), 0) >= WAIT.doubtful); // whole blocks
        assert!(read(&"1234567\n".repeat(129), 0) < WAIT.doubtful);

        // The rest is there after a short time.
        fs::write(&path, "one\ntw").unwrap();
        let start = Instant::now();
        let (_, data) = thread::scope(|scope| {
            scope.spawn(|| {
                thread::sleep(Duration::from_millis(200));
                fs::write(&path, "one\ntwo\n").unwrap();
            });
            read_if_changed(&path, None, 8, WAIT).unwrap().unwrap()
        });
        assert_eq!(data, b"one\ntwo\n");
        assert!(start.elapsed() < WAIT.doubtful);

        fs::remove_file(&path).unwrap();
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
        let encrypted = pwhash::unix_crypt::hash_with("ab", typed.chars().map(|c| c as u8).collect::<Vec<u8>>()).unwrap();
        assert!(verify_password(typed, &encrypted));
        assert!(!verify_password("cafe", &encrypted));
    }
}
