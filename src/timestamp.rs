// -*- Rust -*-
//
// Timestamp class interface and implementation.
//
// Copyright 1992-2026 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

use chrono::{DateTime, Local, TimeZone};
use std::ops::Sub;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Timestamp {
    pub time: i64,
}

impl Timestamp {
    pub const MAX_FORMATTED_LENGTH: usize = 24; // maximum length when formatted

    // A zero time means the current time.
    pub fn new(t: i64) -> Self {
        Timestamp { time: if t != 0 { t } else { Local::now().timestamp() } }
    }

    pub fn now() -> Self {
        Self::new(0)
    }

    pub fn time(self) -> i64 {
        self.time
    }

    pub fn localtime(self) -> DateTime<Local> {
        Local.timestamp_opt(self.time, 0).earliest().unwrap_or_default()
    }

    // Get part of date string.
    pub fn date(self, start: usize, len: usize) -> String {
        // Format date string like ctime(), without the newline.
        let buf = self.localtime().format("%a %b %e %H:%M:%S %Y").to_string();
        let mut end = Self::MAX_FORMATTED_LENGTH;
        if len > 0 && len < Self::MAX_FORMATTED_LENGTH {
            end = start + len; // Truncate further if requested.
        }
        buf.chars().take(end).skip(start).collect() // Return (sub)string.
    }

    // Return short timestamp string.
    pub fn stamp(self) -> String {
        let now = Timestamp::now();

        // Check for different year or future timestamp.
        if self > now || now.date(20, 4) != self.date(20, 4) {
            // Different year or future timestamp, return "Mmm dd yyyy hh:mm" format.
            return self.date(4, 7) + &self.date(20, 4) + &self.date(10, 6);
        }

        // Check for different week.
        let lastweek = Timestamp::new(now.time - 604800);
        if self < lastweek && lastweek.date(4, 6) != self.date(4, 6) {
            // Same year, not in past week, return "Mmm dd hh:mm" format.
            return self.date(4, 12);
        }

        // Check for different day.
        if now.date(4, 6) != self.date(4, 6) {
            // Different day, within past week, return "Ddd hh:mm" format.
            return self.date(0, 4) + &self.date(11, 5);
        }

        // Same day, return "hh:mm" format.
        self.date(11, 5)
    }
}

impl Default for Timestamp {
    fn default() -> Self {
        Self::now()
    }
}

impl Sub for Timestamp {
    type Output = i64;

    fn sub(self, other: Timestamp) -> i64 {
        self.time - other.time
    }
}

const fn assert_send_sync_static<T: Send + Sync + 'static>() {}
const _: () = {
    assert_send_sync_static::<Timestamp>();
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_date() {
        let t = Timestamp::new(86400 * 365);
        let date = t.date(0, 0);
        assert_eq!(date.len(), Timestamp::MAX_FORMATTED_LENGTH);
        assert_eq!(t.date(4, 15), &date[4..19]);
        assert_eq!(t.date(11, 5), &date[11..16]);
        assert_eq!(t.date(20, 4), &date[20..24]);
        assert!(date.ends_with("1970") || date.ends_with("1971"));
    }

    #[test]
    fn test_stamp() {
        let now = Timestamp::now();
        assert_eq!(now.stamp(), now.date(11, 5));
        let old = Timestamp::new(86400 * 365);
        assert_eq!(old.stamp(), old.date(4, 7) + &old.date(20, 4) + &old.date(10, 6));
        assert_eq!(old.stamp().len(), 17);
        assert_eq!(now - Timestamp::new(now.time() - 60), 60);
    }
}
