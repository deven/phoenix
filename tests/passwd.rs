// -*- Rust -*-
//
// Test that an unreadable or incomplete password file is reported, and that the accounts are kept.
//
// Copyright 1992-2026 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

use phoenix_cmc::logging::open_log;
use phoenix_cmc::user::{UserError, UserManager};
use std::fs;

// Errors reported in the log so far.
fn errors() -> Vec<String> {
    let log = fs::read_to_string("log").unwrap();
    // (Each one starts with one of these words, after the time and the level.)
    let start = |line: &str| ["Can't ", "The "].iter().filter_map(|word| line.find(word)).min();
    log.lines().filter(|line| line.contains("password file")).filter_map(|line| start(line).map(|i| line[i..].to_string())).collect()
}

#[tokio::test]
async fn unreadable_password_file() {
    const MISSING: &str = "Can't read the password file: No such file or directory (os error 2)";
    const DIRECTORY: &str = "Can't read the password file: Is a directory (os error 21)";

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

    // Nothing is known yet to write one.
    assert!(matches!(manager.restore().await, Err(UserError::NotRead)));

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
    const EMPTY: &str = "The password file is empty.  (accounts not changed)";
    fs::remove_dir("passwd").unwrap();
    fs::write("passwd", "").unwrap();
    manager.update_all().await;
    manager.update_all().await;
    assert!(manager.get_user("alice").is_some());
    assert_eq!(errors(), [MISSING, MISSING, MISSING, DIRECTORY, EMPTY]);

    // The same if the last line is incomplete.
    const INCOMPLETE: &str = "The password file doesn't end with a newline.  (accounts not changed)";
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

    // It can be written again from the accounts if it is damaged or missing, but not otherwise.
    assert!(matches!(manager.restore().await, Err(UserError::NotDamaged)));
    let restored = "bob:x:Bob:0\ncarol:x:Carol:50\n";
    fs::write("passwd", "bob:x:B").unwrap();
    manager.restore().await.unwrap();
    assert_eq!(fs::read_to_string("passwd").unwrap(), restored);
    assert_eq!(fs::read_to_string("passwd.bak").unwrap(), "bob:x:B");
    fs::remove_file("passwd").unwrap();
    manager.restore().await.unwrap();
    assert_eq!(fs::read_to_string("passwd").unwrap(), restored);
    assert_eq!(manager.get_user("carol").unwrap().priv_level(), 50);
    assert!(matches!(manager.restore().await, Err(UserError::NotDamaged)));

    // Every line is written as it was read: also comments, lines which aren't accounts, and further fields.
    let contents =
        b"# Comm\xe9nt: a:b:c\n\nren\xe9:$argon2id$v=19$m=8,t=1$c2FsdA$aGFzaA:Ren\xe9 D., R. :-5:rene@example.com:Ren\xe9\n  broken:x\nBOB:::0\nbob:::1\n";
    fs::write("passwd", contents).unwrap();
    manager.update_all().await;
    fs::remove_file("passwd").unwrap();
    manager.restore().await.unwrap();
    assert_eq!(fs::read("passwd").unwrap(), contents);
    assert_eq!(manager.get_user("ren\u{e9}").unwrap().priv_level(), -5);
    let logged = errors();

    // A privilege level which isn't a number is reported, without what is in the field, which could be part of the password.
    // There can be a comment after it.
    fs::write("passwd", "amy:x:Amy:50 # admin: yes\nben:x:Ben: 10 \ncal:x:Cal:# none\ndan:a:$argon2id$x:Dan:50\neve:x:Eve:50x\n").unwrap();
    manager.update_all().await;
    let level = |name| manager.get_user(name).unwrap().priv_level();
    assert_eq!(["amy", "ben", "cal", "dan", "eve"].map(level), [50, 10, 0, 0, 0]);
    let wrong = |name| format!("The privilege level of \"{name}\" in the password file isn't a number.  (using 0)");
    assert_eq!(errors()[logged.len()..], [wrong("dan"), wrong("eve")]);
    let logged = errors();

    // All accounts can still be removed.
    fs::write("passwd", "# No accounts.\n").unwrap();
    manager.update_all().await;
    assert!(manager.get_user("bob").is_none());
    assert!(matches!(manager.restore().await, Err(UserError::NotDamaged)));
    fs::remove_file("passwd").unwrap();
    manager.restore().await.unwrap();
    assert_eq!(fs::read_to_string("passwd").unwrap(), "# No accounts.\n");
    assert_eq!(errors().len(), logged.len() + 1);

    fs::remove_dir_all(&dir).unwrap();
}
