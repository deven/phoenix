// -*- Rust -*-
//
// Test that accounts are found by account name and by reserved name, also after the password file has changed.
//
// Copyright 1992-2026 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

use phoenix_cmc::user::{User, UserError, UserManager};
use std::fs;
use std::time::{Duration, Instant, UNIX_EPOCH};
use tokio::time;

// Write a password file, modified at a time of its own, and read it.
async fn read(manager: &UserManager, time: u64, passwd: &str) {
    fs::write("passwd", passwd).unwrap();
    let file = fs::File::options().write(true).open("passwd").unwrap();
    file.set_modified(UNIX_EPOCH + Duration::from_secs(1_000_000_000 + time)).unwrap();
    manager.update_all().await;
}

// Who has reserved a name, and how is it written?
fn reserved(manager: &UserManager, name: &str) -> Option<(String, User)> {
    manager.find_reserved(name).map(|(name, user)| (name.to_string(), user))
}

#[tokio::test]
async fn accounts() {
    let dir = std::env::temp_dir().join(format!("phoenix-accounts-test-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    std::env::set_current_dir(&dir).unwrap();

    let manager = UserManager::new();
    manager.spawn(true);

    // Names are found in any case.  If two accounts reserve a name, the first one has it.
    read(&manager, 1, "# Comment\nalice:a:Alice, Al :0\nbroken\nbob:b:Bob,AL:50\n").await;
    let alice = manager.get_user("ALICE").unwrap();
    let bob = manager.get_user("bob").unwrap();
    let guest = manager.get_user("guest").unwrap();
    assert_eq!(bob.priv_level(), 50);
    assert_eq!(reserved(&manager, "al"), Some(("Al".to_string(), alice.clone())));
    assert_eq!(reserved(&manager, "BOB"), Some(("Bob".to_string(), bob.clone())));
    assert_eq!(reserved(&manager, "guest"), None);
    assert!(manager.get_user("broken").is_none());

    // An account which is gone gives up its names.  The others are still the same users.
    read(&manager, 2, "bob:b:Robert,AL:10\n").await;
    assert!(manager.get_user("alice").is_none());
    assert_eq!(manager.get_user("bob"), Some(bob.clone()));
    assert_eq!(manager.get_user("guest"), Some(guest.clone()));
    assert_eq!(bob.priv_level(), 10);
    assert_eq!(reserved(&manager, "Alice"), None);
    assert_eq!(reserved(&manager, "Bob"), None);
    assert_eq!(reserved(&manager, "al"), Some(("AL".to_string(), bob.clone())));

    // If it is restored, it is the same user as before.  The last line for an account counts.
    read(&manager, 3, "bob:b:Bob,Al:50\nalice:a:Alice,Al:0\nBOB:c:Bobby:20\n").await;
    assert_eq!(manager.get_user("alice"), Some(alice.clone()));
    assert_eq!(manager.get_user("bob"), Some(bob.clone()));
    assert_eq!(bob.priv_level(), 20);
    assert_eq!(reserved(&manager, "Bob"), None);
    assert_eq!(reserved(&manager, "bobby"), Some(("Bobby".to_string(), bob)));
    assert_eq!(reserved(&manager, "al"), Some(("Al".to_string(), alice)));

    // A file of another size is read, even if it was modified at the same time.
    read(&manager, 3, "bob:b:Bob:50\n").await;
    assert!(manager.get_user("alice").is_none());

    // A change is noticed without asking.
    fs::write("passwd", "carol:c:Carol:0\n").unwrap();
    let start = Instant::now();
    while manager.get_user("carol").is_none() {
        assert!(start.elapsed() < Duration::from_secs(10));
        time::sleep(Duration::from_millis(50)).await;
    }
    assert!(manager.get_user("bob").is_none());

    // When the server starts, there are no accounts yet, so even an incomplete file is used.  It isn't a copy to restore, though.
    let manager = UserManager::new();
    fs::write("passwd", "dave:d:Dave:0\nerin:e:Eri").unwrap();
    manager.spawn(true);
    manager.update_all().await;
    assert_eq!(reserved(&manager, "dave"), Some(("Dave".to_string(), manager.get_user("dave").unwrap())));
    assert!(manager.get_user("erin").is_none());
    assert!(matches!(manager.restore().await, Err(UserError::NotRead)));

    // After that, it isn't used while it is incomplete.
    fs::write("passwd", "erin:e:Erin:").unwrap();
    manager.update_all().await;
    assert!(manager.get_user("dave").is_some());
    fs::write("passwd", "erin:e:Erin:0\n").unwrap();
    manager.update_all().await;
    assert!(manager.get_user("dave").is_none());
    assert!(manager.get_user("erin").is_some());

    // The guest account can be turned off and on, also while there is no file.
    let guest = manager.get_user("guest").unwrap();
    for missing in [false, true] {
        if missing {
            fs::remove_file("passwd").unwrap();
        }
        manager.set_guests(false);
        manager.update_all().await;
        assert!(manager.get_user("guest").is_none());
        assert!(manager.get_user("erin").is_some() && reserved(&manager, "erin").is_some());
        manager.set_guests(true);
        manager.update_all().await;
        assert_eq!(manager.get_user("guest").as_ref(), Some(&guest));
        assert!(manager.get_user("erin").is_some());
    }

    fs::remove_dir_all(&dir).unwrap();
}
