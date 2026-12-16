// -*- Rust -*-
//
// Test that an unreadable or incomplete password file is reported, and that the accounts are kept.
//
// Copyright 1992-2026 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

use phoenix_cmc::logging::open_log;
use phoenix_cmc::user::UserManager;
use std::fs;

// Errors reported in the log so far.
fn errors() -> Vec<String> {
    let log = fs::read_to_string("log").unwrap();
    log.lines().filter_map(|line| line.split_once("UserManager::update_all(): passwd: ")).map(|(_, error)| error.to_string()).collect()
}

#[tokio::test]
async fn unreadable_password_file() {
    const MISSING: &str = "No such file or directory";
    const DIRECTORY: &str = "Is a directory";

    let dir = std::env::temp_dir().join(format!("phoenix-passwd-test-{}", std::process::id()));
    fs::create_dir_all(dir.join("logs")).unwrap();
    std::env::set_current_dir(&dir).unwrap();
    open_log("info".parse().unwrap()).unwrap();

    let manager = UserManager::new();
    manager.spawn(true);

    // There is no password file.  This is reported once, however often the file is looked for.
    manager.update_all().await;
    manager.update_all().await;
    assert_eq!(errors(), [MISSING]);

    // Once there is one, it is used.  (It is an old one, so it isn't read again unless it changes.)
    fs::write("passwd", "alice:x:Alice:0\n").unwrap();
    let file = fs::File::options().write(true).open("passwd").unwrap();
    file.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000)).unwrap();
    manager.update_all().await;
    assert!(manager.get_user("alice").is_some());
    assert_eq!(errors(), [MISSING]);

    // If it is gone again, that is reported again, and the accounts are kept.
    fs::rename("passwd", "passwd.old").unwrap();
    manager.update_all().await;
    manager.update_all().await;
    assert!(manager.get_user("alice").is_some());
    assert_eq!(errors(), [MISSING, MISSING]);

    // The same after the same file was put back.
    fs::rename("passwd.old", "passwd").unwrap();
    manager.update_all().await;
    fs::remove_file("passwd").unwrap();
    manager.update_all().await;
    assert_eq!(errors(), [MISSING, MISSING, MISSING]);

    // A different error is reported too.
    fs::create_dir("passwd").unwrap();
    manager.update_all().await;
    manager.update_all().await;
    assert!(manager.get_user("alice").is_some());
    assert_eq!(errors(), [MISSING, MISSING, MISSING, DIRECTORY]);

    // An empty file is reported, and the accounts are kept.
    const EMPTY: &str = "File is empty.  (accounts not changed)";
    fs::remove_dir("passwd").unwrap();
    fs::write("passwd", "").unwrap();
    manager.update_all().await;
    manager.update_all().await;
    assert!(manager.get_user("alice").is_some());
    assert_eq!(errors(), [MISSING, MISSING, MISSING, DIRECTORY, EMPTY]);

    // The same if the last line is incomplete.
    const INCOMPLETE: &str = "Newline missing at end of file.  (accounts not changed)";
    fs::write("passwd", "bob:x:Bob:0\ncarol:x:Carol:5").unwrap();
    manager.update_all().await;
    manager.update_all().await;
    assert!(manager.get_user("alice").is_some());
    assert!(manager.get_user("bob").is_none());
    assert_eq!(errors(), [MISSING, MISSING, MISSING, DIRECTORY, EMPTY, INCOMPLETE]);

    // Once it is complete, it is used.
    fs::write("passwd", "bob:x:Bob:0\ncarol:x:Carol:50\n").unwrap();
    manager.update_all().await;
    assert!(manager.get_user("alice").is_none());
    assert!(manager.get_user("bob").is_some());
    assert_eq!(manager.get_user("carol").unwrap().priv_level(), 50);

    // All accounts can still be removed.
    fs::write("passwd", "# No accounts.\n").unwrap();
    manager.update_all().await;
    assert!(manager.get_user("bob").is_none());
    assert_eq!(errors(), [MISSING, MISSING, MISSING, DIRECTORY, EMPTY, INCOMPLETE]);

    fs::remove_dir_all(&dir).unwrap();
}
