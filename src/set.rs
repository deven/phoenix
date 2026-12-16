// -*- Rust -*-
//
// Set operations.
//
// Copyright 1992-2026 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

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

impl<T: Clone + PartialEq> Set<T> for imbl::Vector<T> {
    fn add(&mut self, item: T) {
        if !self.contains(&item) {
            self.push_back(item);
        }
    }
}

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
    fn test_set_vector() {
        let mut set = imbl::Vector::new();
        set.add("b");
        set.add("a");
        set.add("b");
        assert_eq!(set.iter().copied().collect::<Vec<_>>(), ["b", "a"]);
    }
}
