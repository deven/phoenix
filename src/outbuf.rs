// -*- Rust -*-
//
// OutputBuffer class interface.
//
// Copyright 1992-2026 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

use crate::block::Block;
use crate::string::from_latin1;
use std::collections::VecDeque;

// Output buffer consisting of a queue of output blocks.
#[derive(Debug)]
pub struct OutputBuffer {
    pub blocks: VecDeque<Block>,
}

impl OutputBuffer {
    pub const fn new() -> Self {
        OutputBuffer { blocks: VecDeque::new() }
    }

    // Get first data block, if any.
    pub fn head(&mut self) -> Option<&mut Block> {
        self.blocks.front_mut()
    }

    // Remove first data block.
    pub fn remove_head(&mut self) {
        self.blocks.pop_front();
    }

    pub fn is_empty(&self) -> bool {
        self.blocks.is_empty()
    }

    // Free any remaining blocks in queue.
    pub fn reset(&mut self) {
        self.blocks.clear();
    }

    // Save buffer in string and erase.
    pub fn get_data(&mut self) -> Option<String> {
        let len: usize = self.blocks.iter().map(|block| block.free - block.data).sum();
        if len == 0 {
            return None;
        }
        let mut buf = String::with_capacity(len);
        for block in self.blocks.drain(..) {
            buf.push_str(&from_latin1(block.data()));
        }
        Some(buf)
    }

    // Output one or more bytes together in one block, return if new.
    pub fn out(&mut self, bytes: &[u8]) -> bool {
        let select = self.blocks.is_empty();
        if select || self.blocks.back().is_some_and(|tail| tail.free + bytes.len() > Block::BLOCK_SIZE) {
            self.blocks.push_back(Block::new());
        }
        if let Some(tail) = self.blocks.back_mut() {
            tail.block[tail.free..tail.free + bytes.len()].copy_from_slice(bytes);
            tail.free += bytes.len();
        }
        select
    }
}

impl Default for OutputBuffer {
    fn default() -> Self {
        Self::new()
    }
}

const fn assert_send_sync_static<T: Send + Sync + 'static>() {}
const _: () = {
    assert_send_sync_static::<OutputBuffer>();
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_output_buffer() {
        let mut buf = OutputBuffer::new();
        assert!(buf.get_data().is_none());
        assert!(buf.out(b"a"));
        assert!(!buf.out(b"bc"));
        assert!(!buf.out(&[0xe9]));
        assert_eq!(buf.get_data().as_deref(), Some("abc\u{e9}"));
        assert!(buf.is_empty());
        assert!(buf.out(b"x"));
    }

    #[test]
    fn test_block_boundary() {
        let mut buf = OutputBuffer::new();
        for _ in 0..Block::BLOCK_SIZE - 1 {
            buf.out(b"x");
        }
        buf.out(b"abc");
        assert_eq!(buf.head().unwrap().data().len(), Block::BLOCK_SIZE - 1);
        buf.remove_head();
        assert_eq!(buf.head().unwrap().data(), b"abc");
    }
}
