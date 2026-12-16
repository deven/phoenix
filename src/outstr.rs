// -*- Rust -*-
//
// OutputStream class interface and implementation.
//
// Copyright 1992-2026 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

use crate::editor::Editor;
use crate::output::Output;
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

    // Take over the queue of another output stream, with its counts, leaving it empty.  (A session takes over the
    // output of the login which created it.)
    pub fn take_over(&self, other: &OutputStream) {
        *self.queue.lock() = std::mem::take(&mut *other.queue.lock());
        self.acknowledged.store(other.acknowledged.swap(0));
        self.sent.store(other.sent.swap(0));
    }

    // Acknowledge a block of output.
    pub fn acknowledge(&self) {
        if self.acknowledged.load() < self.sent.load() {
            self.acknowledged.store(self.acknowledged.load() + 1);
        }
    }

    // Acknowledge all of the output sent.  (A connection which doesn't acknowledge output does this when the output
    // has been written.)
    pub fn acknowledge_all(&self) {
        self.acknowledged.store(self.sent.load());
    }

    // Review detached output.
    pub fn attach(&self, editor: Option<&Editor>) {
        self.acknowledged.store(0);
        self.sent.store(0);
        self.send(editor);
    }

    // Enqueue output.  (Output is sent as soon as it is queued; nothing waits for earlier output to be acknowledged.)
    pub fn enqueue(&self, editor: Option<&Editor>, out: Arc<Output>) {
        self.queue.lock().push_back(OutputStreamObject::new(out));
        self.send(editor);
    }

    // Enqueue output which the editor already has: the response to an input line, which goes home to the editor with
    // its terminal.
    pub fn enqueue_sent(&self, out: Arc<Output>) {
        self.queue.lock().push_back(OutputStreamObject::new(out));
        self.sent.store(self.sent.load() + 1);
    }

    // Send all of the output which hasn't been sent.
    pub fn send(&self, editor: Option<&Editor>) {
        let Some(editor) = editor else { return };
        if editor.can_display() {
            while self.send_next(Some(editor)) {}
        } else {
            // The editor can't display anything until its terminal comes home, so it keeps the output until then.
            let sent = self.sent.load();
            let unsent: Vec<Arc<Output>> = self.queue.lock().iter().skip(sent).filter_map(|node| node.output.clone()).collect();
            let len = self.queue.lock().len();
            for output in unsent {
                editor.queue_output(output);
            }
            self.sent.store(len);
        }
    }

    // Remove an output object from the queue: that very object, as the C++ compares pointers.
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
    pub fn send_next(&self, editor: Option<&Editor>) -> bool {
        let Some(editor) = editor else { return false };
        let sent = self.sent.load();

        // The objects already sent are at the front of the queue.
        let next = self.queue.lock().get(sent).map(|node| node.output.clone());
        match next {
            None if sent == 0 => false,
            None => {
                editor.redraw_input();
                false
            }
            Some(output) => {
                editor.undraw_input();
                // Output object.
                if let Some(output) = output {
                    output.output(editor);
                    editor.timing_mark();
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::output::TextOutput;

    // A session takes over the output of the login which created it: the queue and both counts move, and the login's
    // stream is left empty.
    #[test]
    fn test_take_over() {
        let login = OutputStream::new();
        login.enqueue(None, TextOutput::new("one").into());
        login.enqueue(None, TextOutput::new("two").into());
        login.sent.store(2);
        login.acknowledged.store(1);

        let session = OutputStream::new();
        session.take_over(&login);
        assert_eq!(session.queue.lock().len(), 2);
        assert_eq!(session.sent.load(), 2);
        assert_eq!(session.acknowledged.load(), 1);
        assert!(login.queue.lock().is_empty());
        assert_eq!(login.sent.load(), 0);
        assert_eq!(login.acknowledged.load(), 0);

        // Acknowledged output is dequeued from the stream which took it over.
        session.acknowledge();
        session.dequeue();
        assert!(session.queue.lock().is_empty());
    }
}
