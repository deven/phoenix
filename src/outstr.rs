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

// Queue of output objects, with how far each step has got.  The objects which have been acknowledged are at the front
// of the queue, followed by the rest of those which have been sent, and then those which haven't.
#[derive(Debug)]
pub struct OutputQueue {
    pub objects: VecDeque<OutputStreamObject>, // queue of output objects
    pub acknowledged: usize,                   // count of acknowledged objects in queue
    pub sent: usize,                           // count of sent objects in queue
}

// Output stream.  (The queue and its counts are locked together, since output can be acknowledged while more of it is
// being queued.)
#[derive(Debug)]
pub struct OutputStream(pub Mutex<OutputQueue>);

impl OutputStream {
    // constructor
    pub const fn new() -> Self {
        OutputStream(Mutex::new(OutputQueue { objects: VecDeque::new(), acknowledged: 0, sent: 0 }))
    }

    // Free any remaining output in queue.
    pub fn reset(&self) {
        *self.0.lock() = OutputQueue { objects: VecDeque::new(), acknowledged: 0, sent: 0 };
    }

    // Take over the queue of another output stream, with its counts, leaving it empty.  (A session takes over the
    // output of the login which created it.)
    pub fn take_over(&self, other: &OutputStream) {
        let queue = std::mem::replace(&mut *other.0.lock(), OutputQueue { objects: VecDeque::new(), acknowledged: 0, sent: 0 });
        *self.0.lock() = queue;
    }

    // Acknowledge a block of output.
    pub fn acknowledge(&self) {
        let mut queue = self.0.lock();
        if queue.acknowledged < queue.sent {
            queue.acknowledged += 1;
        }
    }

    // Acknowledge all of the output sent.  (A connection which doesn't acknowledge output does this when the output
    // has been written.)
    pub fn acknowledge_all(&self) {
        let mut queue = self.0.lock();
        queue.acknowledged = queue.sent;
    }

    // Review detached output.
    pub fn attach(&self, editor: Option<&Editor>) {
        {
            let mut queue = self.0.lock();
            queue.acknowledged = 0;
            queue.sent = 0;
        }
        self.send(editor);
    }

    // Enqueue output.  (Output is sent as soon as it is queued; nothing waits for earlier output to be acknowledged.)
    pub fn enqueue(&self, editor: Option<&Editor>, out: Arc<Output>) {
        self.0.lock().objects.push_back(OutputStreamObject::new(out));
        self.send(editor);
    }

    // Enqueue output which the editor already has: the response to an input line, which goes home to the editor with
    // its terminal.
    pub fn enqueue_sent(&self, out: Arc<Output>) {
        let mut queue = self.0.lock();
        queue.objects.push_back(OutputStreamObject::new(out));
        queue.sent += 1;
    }

    // Send all of the output which hasn't been sent, to the editor, which displays it when it can.  (It is counted as
    // sent before the editor gets any of it, so an acknowledgement can't arrive too early to be counted.)
    pub fn send(&self, editor: Option<&Editor>) {
        let Some(editor) = editor else { return };
        let mut queue = self.0.lock();
        let sent = queue.sent;
        queue.sent = queue.objects.len();
        for output in queue.objects.iter().skip(sent).filter_map(|node| node.output.clone()) {
            editor.deliver(output);
        }
    }

    // Remove an output object from the queue: that very object, as the C++ compares pointers.
    pub fn unenqueue(&self, out: &Arc<Output>) {
        for node in self.0.lock().objects.iter_mut() {
            if node.output.as_ref().is_some_and(|output| Arc::ptr_eq(output, out)) {
                node.output = None;
            }
        }
    }

    // Dequeue all acknowledged output.
    pub fn dequeue(&self) {
        let mut queue = self.0.lock();
        let acknowledged = std::mem::take(&mut queue.acknowledged);
        queue.objects.drain(..acknowledged);
        queue.sent -= acknowledged;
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
    assert_send_sync_static::<OutputQueue>();
    assert_send_sync_static::<OutputStream>();
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::output::TextOutput;
    use std::sync::Weak;

    // Get the length of the queue, and the counts of objects sent and acknowledged.
    fn counts(stream: &OutputStream) -> (usize, usize, usize) {
        let queue = stream.0.lock();
        (queue.objects.len(), queue.sent, queue.acknowledged)
    }

    // A session takes over the output of the login which created it: the queue and both counts move, and the login's
    // stream is left empty.
    #[test]
    fn test_take_over() {
        let login = OutputStream::new();
        login.enqueue_sent(TextOutput::new("one").into());
        login.enqueue_sent(TextOutput::new("two").into());
        login.acknowledge();

        let session = OutputStream::new();
        session.take_over(&login);
        assert_eq!(counts(&session), (2, 2, 1));
        assert_eq!(counts(&login), (0, 0, 0));

        // Acknowledged output is dequeued from the stream which took it over.
        session.acknowledge();
        session.dequeue();
        assert_eq!(counts(&session), (0, 0, 0));
    }

    #[test]
    fn test_acknowledge() {
        let stream = OutputStream::new();
        let editor = Editor::new(Weak::new());

        // Output is only queued while detached, and there is nothing to acknowledge.
        stream.enqueue(None, TextOutput::new("one").into());
        stream.acknowledge();
        assert_eq!(counts(&stream), (1, 0, 0));

        // Sending covers everything queued.  Only as much as was sent can be acknowledged.
        stream.enqueue(Some(&editor), TextOutput::new("two").into());
        assert_eq!(counts(&stream), (2, 2, 0));
        stream.enqueue(None, TextOutput::new("three").into());
        for _ in 0..5 {
            stream.acknowledge();
        }
        assert_eq!(counts(&stream), (3, 2, 2));

        // What was acknowledged is dequeued.  The rest is sent again for review when attached again.
        stream.dequeue();
        assert_eq!(counts(&stream), (1, 0, 0));
        stream.attach(Some(&editor));
        assert_eq!(counts(&stream), (1, 1, 0));
    }
}
