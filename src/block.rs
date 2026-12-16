// -*- Rust -*-
//
// Block class interface.
//
// Copyright 1992-2021 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

// Block in a data buffer.
#[derive(Debug)]
pub struct Block {
    pub data: usize,                         // start of data (not of allocated block)
    pub free: usize,                         // start of free area
    pub block: Box<[u8; Block::BLOCK_SIZE]>, // actual data block
}

impl Block {
    pub const BLOCK_SIZE: usize = 4096; // data size for block

    pub fn new() -> Self {
        Block { data: 0, free: 0, block: Box::new([0; Block::BLOCK_SIZE]) }
    }

    // Get the data in the block.
    pub fn data(&self) -> &[u8] {
        &self.block[self.data..self.free]
    }
}

impl Default for Block {
    fn default() -> Self {
        Self::new()
    }
}

const fn assert_send_sync_static<T: Send + Sync + 'static>() {}
const _: () = {
    assert_send_sync_static::<Block>();
};
