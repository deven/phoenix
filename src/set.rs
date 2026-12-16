// -*- Rust -*-
//
// Set operations.
//
// Copyright 1992-2026 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

use std::collections::HashSet;
use std::hash::Hash;
use std::ops::Deref;

// The C++ List and Set classes are replaced by the standard Vec type, since
// the order in which objects were added is significant.  This trait adds the
// one operation a set needs which Vec lacks.
pub trait Set<T> {
    // Add an object to the set, unless it is already a member.
    fn add(&mut self, item: T);
}

impl<T: PartialEq> Set<T> for Vec<T> {
    fn add(&mut self, item: T) {
        if !self.contains(&item) {
            self.push(item);
        }
    }
}

// Set which keeps the order in which objects were added, for sets which can be large.  (Adding an object to a Vec compares it
// with all the others, so building a large set that way takes time with the square of its size.)
#[derive(Clone, Debug)]
pub struct OrderedSet<T> {
    items: Vec<T>,     // objects, in order
    index: HashSet<T>, // the same objects, to find them
}

impl<T> Default for OrderedSet<T> {
    fn default() -> Self {
        OrderedSet { items: Vec::new(), index: HashSet::new() }
    }
}

impl<T> OrderedSet<T> {
    pub fn new() -> Self {
        Self::default()
    }

    // Get the objects, in order.
    pub fn into_vec(self) -> Vec<T> {
        self.items
    }

    pub fn clear(&mut self) {
        self.items.clear();
        self.index.clear();
    }
}

impl<T: Clone + Eq + Hash> Set<T> for OrderedSet<T> {
    fn add(&mut self, item: T) {
        if self.index.insert(item.clone()) {
            self.items.push(item);
        }
    }
}

impl<T> Deref for OrderedSet<T> {
    type Target = [T];

    fn deref(&self) -> &[T] {
        &self.items
    }
}

const fn assert_send_sync_static<T: Send + Sync + 'static>() {}
const _: () = {
    assert_send_sync_static::<OrderedSet<u8>>();
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_set() {
        let mut set = Vec::new();
        set.add("b");
        set.add("a");
        set.add("b");
        assert_eq!(set, vec!["b", "a"]);
    }

    #[test]
    fn test_ordered_set() {
        let mut set = OrderedSet::new();
        for item in ["b", "a", "b", "c", "a"] {
            set.add(item);
        }
        assert_eq!(*set, ["b", "a", "c"]);
        set.clear();
        assert!(set.is_empty());
        set.add("a");
        assert_eq!(*set, ["a"]);
        assert_eq!(set.into_vec(), ["a"]);
    }
}
