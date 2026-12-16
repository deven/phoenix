// -*- Rust -*-
//
// EventQueue class interface and implementation.
//
// Copyright 1992-2021 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

use crate::event::Event;
use crate::timestamp::Timestamp;
use parking_lot::Mutex;
use std::sync::Arc;
use std::time::Duration;

#[derive(Debug)]
pub struct EventQueue {
    queue: Mutex<Vec<Arc<dyn Event>>>,
}

impl EventQueue {
    pub const fn new() -> Self {
        EventQueue { queue: Mutex::new(Vec::new()) }
    }

    // Enqueue event in order of time, after any events for the same time.
    pub fn enqueue(&self, event: Arc<dyn Event>) -> usize {
        let mut queue = self.queue.lock();
        let pos = queue.iter().position(|other| event.time() < other.time()).unwrap_or(queue.len());
        queue.insert(pos, event);
        pos + 1
    }

    pub fn dequeue(&self, event: &Arc<dyn Event>) {
        self.queue.lock().retain(|other| !std::ptr::addr_eq(Arc::as_ptr(other), Arc::as_ptr(event)));
    }

    pub fn requeue(&self, event: &Arc<dyn Event>) {
        self.dequeue(event);
        self.enqueue(event.clone());
    }

    // Execute all events which are due, return time until next event, if any.
    pub fn execute(&self) -> Option<Duration> {
        loop {
            let event = self.queue.lock().first().cloned()?;
            let now = Timestamp::now();

            if event.time() <= now.time() {
                self.dequeue(&event);
                if event.execute() {
                    self.enqueue(event);
                }
            } else {
                return Some(Duration::from_secs((event.time() - now.time()) as u64));
            }
        }
    }
}

impl Default for EventQueue {
    fn default() -> Self {
        Self::new()
    }
}
