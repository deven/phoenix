// -*- Rust -*-
//
// OutputStream class interface and implementation.
//
// Copyright 1992-2021 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

use crate::output::Output;
use crate::telnet::Telnet;
use crossbeam_utils::atomic::AtomicCell;
use parking_lot::Mutex;
use std::collections::VecDeque;
use std::sync::Arc;

#[derive(Debug)]
pub struct OutputStreamObject {
    pub output: Option<Arc<Output>>,
}

impl OutputStreamObject {
    // constructor
    pub fn new(out: Arc<Output>) -> Self {
        OutputStreamObject { output: Some(out) }
    }
}

#[derive(Debug)]
pub struct OutputStream {
    pub queue: Mutex<VecDeque<OutputStreamObject>>, // queue of output objects
    pub acknowledged: AtomicCell<usize>,            // count of acknowledged objects in queue
    pub sent: AtomicCell<usize>,                    // count of sent objects in queue
}

impl OutputStream {
    // constructor
    pub const fn new() -> Self {
        OutputStream { queue: Mutex::new(VecDeque::new()), acknowledged: AtomicCell::new(0), sent: AtomicCell::new(0) }
    }

    // Free any remaining output in queue.
    pub fn reset(&self) {
        self.queue.lock().clear();
        self.acknowledged.store(0);
        self.sent.store(0);
    }

    // Acknowledge a block of output.
    pub fn acknowledge(&self) {
        if self.acknowledged.load() < self.sent.load() {
            self.acknowledged.store(self.acknowledged.load() + 1);
        }
    }

    // Review detached output.
    pub fn attach(&self, telnet: Option<&Telnet>) {
        self.acknowledged.store(0);
        self.sent.store(0);
        if telnet.is_some_and(|telnet| telnet.acknowledge()) {
            while self.send_next(telnet) {}
        }
    }

    // Enqueue output.
    pub fn enqueue(&self, telnet: Option<&Telnet>, out: Arc<Output>) {
        self.queue.lock().push_back(OutputStreamObject::new(out));
        let Some(telnet) = telnet else { return };
        if telnet.acknowledge() {
            while self.send_next(Some(telnet)) {}
        } else if telnet.output_buffer().is_empty() {
            self.send_next(Some(telnet));
        }
    }

    // Remove an output object from the queue: that very object, as the C++
    // compares pointers.
    pub fn unenqueue(&self, out: &Arc<Output>) {
        for node in self.queue.lock().iter_mut() {
            if node.output.as_ref().is_some_and(|output| Arc::ptr_eq(output, out)) {
                node.output = None;
            }
        }
    }

    // Dequeue all acknowledged output.
    pub fn dequeue(&self) {
        let mut queue = self.queue.lock();

        if self.acknowledged.load() != 0 {
            while self.acknowledged.load() != 0 && self.sent.load() != 0 && queue.pop_front().is_some() {
                self.acknowledged.store(self.acknowledged.load() - 1);
                self.sent.store(self.sent.load() - 1);
            }
            if queue.is_empty() {
                self.acknowledged.store(0);
                self.sent.store(0);
            }
        }
    }

    // Send next output.
    pub fn send_next(&self, telnet: Option<&Telnet>) -> bool {
        let Some(telnet) = telnet else { return false };
        let sent = self.sent.load();

        // The objects already sent are at the front of the queue.
        let next = self.queue.lock().get(sent).map(|node| node.output.clone());
        match next {
            None if sent == 0 => false,
            None => {
                telnet.redraw_input();
                false
            }
            Some(output) => {
                telnet.undraw_input();
                // Output object.
                if let Some(output) = output {
                    output.output(telnet);
                    telnet.timing_mark();
                }
                self.sent.store(sent + 1);
                true
            }
        }
    }
}

impl Default for OutputStream {
    fn default() -> Self {
        Self::new()
    }
}

const fn assert_send_sync_static<T: Send + Sync + 'static>() {}
const _: () = {
    assert_send_sync_static::<OutputStreamObject>();
    assert_send_sync_static::<OutputStream>();
};
