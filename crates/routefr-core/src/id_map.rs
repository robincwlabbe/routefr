//! A map from node or edge ids to values, sized to what a search touches.
//!
//! A search on a large graph touches a small part of it: a route across
//! France settles a few thousand of its 17.9 million states. Arrays sized
//! to the graph would cost hundreds of megabytes per search state, and
//! filling them as much time as the search itself. This table grows with
//! what is touched: open addressing with linear probing, at most half
//! full, emptied in constant time by changing the stamp that marks its
//! live slots. Emptied after a large search, it shrinks back, so that one
//! long isochrone does not keep its memory.

/// Slots kept when the table is emptied; a larger table shrinks back to
/// [`INITIAL`] slots.
const KEPT: usize = 1 << 20;
const INITIAL: usize = 1 << 10;

/// A map from `u32` ids to `V`, emptied in constant time.
#[derive(Debug, Clone)]
pub struct IdMap<V> {
    slots: Vec<Slot<V>>,
    /// Slots of the current contents are those with this stamp.
    stamp: u32,
    len: usize,
}

#[derive(Debug, Clone, Copy)]
struct Slot<V> {
    stamp: u32,
    id: u32,
    value: V,
}

impl<V: Copy + Default> Default for IdMap<V> {
    fn default() -> Self {
        Self::new()
    }
}

impl<V: Copy + Default> IdMap<V> {
    /// An empty map.
    pub fn new() -> Self {
        Self {
            slots: empty(INITIAL),
            stamp: 1,
            len: 0,
        }
    }

    /// Number of ids in the map.
    pub fn len(&self) -> usize {
        self.len
    }

    /// Whether no id has been added.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// The value of `id`, if it is in the map.
    pub fn get(&self, id: u32) -> Option<V> {
        let s = &self.slots[self.position(id)];
        (s.stamp == self.stamp).then_some(s.value)
    }

    /// The value of `id`, if it is in the map, to change it.
    pub fn get_mut(&mut self, id: u32) -> Option<&mut V> {
        let i = self.position(id);
        let s = &mut self.slots[i];
        (s.stamp == self.stamp).then_some(&mut s.value)
    }

    /// The value of `id`, put in the map as `value` if it was not there.
    pub fn get_or_insert(&mut self, id: u32, value: V) -> &mut V {
        if 2 * (self.len + 1) > self.slots.len() {
            self.grow();
        }
        let i = self.position(id);
        let stamp = self.stamp;
        let s = &mut self.slots[i];
        if s.stamp != stamp {
            *s = Slot { stamp, id, value };
            self.len += 1;
        }
        &mut s.value
    }

    /// Empties the map, in constant time unless it has grown beyond
    /// 2²⁰ slots, in which case it shrinks back.
    pub fn clear(&mut self) {
        self.len = 0;
        if self.slots.len() > KEPT {
            self.slots = empty(INITIAL);
            self.stamp = 1;
            return;
        }
        self.stamp = self.stamp.wrapping_add(1);
        if self.stamp == 0 {
            self.slots.iter_mut().for_each(|s| s.stamp = 0);
            self.stamp = 1;
        }
    }

    /// Where `id` is, or would go.
    fn position(&self, id: u32) -> usize {
        let mask = self.slots.len() - 1;
        let mut i = (u64::from(id).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 32) as usize & mask;
        loop {
            let s = &self.slots[i];
            if s.stamp != self.stamp || s.id == id {
                return i;
            }
            i = (i + 1) & mask;
        }
    }

    fn grow(&mut self) {
        let larger = empty(2 * self.slots.len());
        let old = std::mem::replace(&mut self.slots, larger);
        let stamp = std::mem::replace(&mut self.stamp, 1);
        for s in old.into_iter().filter(|s| s.stamp == stamp) {
            let i = self.position(s.id);
            self.slots[i] = Slot { stamp: 1, ..s };
        }
    }
}

fn empty<V: Copy + Default>(n: usize) -> Vec<Slot<V>> {
    vec![
        Slot {
            stamp: 0,
            id: 0,
            value: V::default(),
        };
        n
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::Rng;
    use std::collections::HashMap;

    #[test]
    fn behaves_like_a_hash_map_across_growth_and_clearing() {
        let mut rng = Rng(0x2545_F491_4F6C_DD1D);
        let mut map: IdMap<u64> = IdMap::new();
        let mut shrunk = 0;
        for round in 0..40 {
            let mut reference = HashMap::new();
            // Two rounds grow past KEPT slots, to shrink on clearing.
            let (ops, range) = if round % 20 == 19 {
                (2_000_000, 4_000_000)
            } else {
                (
                    rng.below(3000) as usize,
                    1 + rng.below(if round % 3 == 0 { 50 } else { 4_000_000 }),
                )
            };
            for _ in 0..ops {
                let id = rng.below(range) as u32;
                let value = rng.below(1000);
                match rng.below(3) {
                    0 => {
                        let got = *map.get_or_insert(id, value);
                        assert_eq!(got, *reference.entry(id).or_insert(value));
                    }
                    1 => {
                        if let Some(v) = map.get_mut(id) {
                            *v += 1;
                        }
                        if let Some(v) = reference.get_mut(&id) {
                            *v += 1;
                        }
                    }
                    _ => assert_eq!(map.get(id), reference.get(&id).copied()),
                }
                assert_eq!(map.len(), reference.len());
            }
            for (&id, &value) in &reference {
                assert_eq!(map.get(id), Some(value));
            }
            let before = map.slots.len();
            map.clear();
            assert!(map.is_empty());
            if before > KEPT {
                assert_eq!(map.slots.len(), INITIAL);
                shrunk += 1;
            }
            for &id in reference.keys() {
                assert_eq!(map.get(id), None);
            }
        }
        assert_eq!(shrunk, 2);
    }

    #[test]
    fn stamps_wrap_around() {
        let mut map: IdMap<u8> = IdMap::new();
        map.stamp = u32::MAX - 1;
        for round in 0..5u8 {
            *map.get_or_insert(7, round) += 1;
            *map.get_or_insert(u32::MAX, round) += 2;
            assert_eq!(map.get(7), Some(round + 1));
            assert_eq!(map.get(u32::MAX), Some(round + 2));
            assert_eq!(map.get(8), None);
            map.clear();
            assert_eq!(map.get(7), None);
        }
    }
}
