//! The query's stamp (`0xce04c4`): each doodad and game object answers a facet query once, however
//! many chunks and groups list it. The client stamps the def (`def+0x2c`) with the query's number;
//! this keeps the defs met by their address.

use std::collections::HashSet;
use std::hash::{BuildHasherDefault, Hasher};

/// The defs one facet query has met, a set so a query over a thousand doodads stays linear.
#[derive(Debug, Default)]
pub struct Visited(HashSet<usize, BuildHasherDefault<AddressHasher>>);

impl Visited {
    /// Whether the def at `p` is stamped already.
    pub fn has<T>(&self, p: *const T) -> bool {
        self.0.contains(&(p as usize))
    }

    /// Stamps the def at `p`.
    pub fn stamp<T>(&mut self, p: *const T) {
        self.0.insert(p as usize);
    }
}

/// Hashes an address by one multiply: the keys are distinct heap addresses.
#[derive(Default)]
struct AddressHasher(u64);

impl Hasher for AddressHasher {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = (self.0.rotate_left(8) ^ u64::from(b)).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        }
    }

    fn write_usize(&mut self, n: usize) {
        self.0 = (n as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A def answers once: stamped, it is met; another def is not.
    #[test]
    fn a_stamped_def_is_met_and_no_other() {
        let (a, b) = (1u32, 2u32);
        let mut v = Visited::default();
        assert!(!v.has(&a));
        v.stamp(&a);
        assert!(v.has(&a));
        assert!(!v.has(&b));
    }
}
