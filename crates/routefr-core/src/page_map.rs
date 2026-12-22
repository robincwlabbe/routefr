//! A map from node ids to values, by pages of neighboring ids.
//!
//! For searches that reach most of an area, on a graph whose close nodes
//! have close ids: a value is found without hashing, next to those of its
//! neighbors, and only the pages of the area take memory. An
//! [`crate::id_map::IdMap`] is better for ids all over the graph.

/// Ids per page.
const PAGE: usize = 1 << 10;
const NO_PAGE: u32 = u32::MAX;

/// A map from ids below a bound to `V`, where `empty` stands for no value.
#[derive(Debug, Clone)]
pub(crate) struct PageMap<V> {
    empty: V,
    /// Page of each run of [`PAGE`] ids.
    page_of: Vec<u32>,
    pages: Vec<V>,
}

impl<V: Copy + PartialEq> PageMap<V> {
    /// A map for ids below `ids`, all with the value `empty`.
    pub fn new(ids: usize, empty: V) -> Self {
        Self {
            empty,
            page_of: vec![NO_PAGE; ids.div_ceil(PAGE)],
            pages: Vec::new(),
        }
    }

    /// Gives every id the empty value again.
    pub fn clear(&mut self) {
        self.page_of.fill(NO_PAGE);
        self.pages.clear();
    }

    /// The value of `id`.
    pub fn get(&self, id: u32) -> V {
        match self.page_of[id as usize / PAGE] {
            NO_PAGE => self.empty,
            page => self.pages[page as usize * PAGE + id as usize % PAGE],
        }
    }

    /// The value of `id`, to change it.
    pub fn get_mut(&mut self, id: u32) -> &mut V {
        let page = &mut self.page_of[id as usize / PAGE];
        if *page == NO_PAGE {
            *page = (self.pages.len() / PAGE) as u32;
            self.pages.resize(self.pages.len() + PAGE, self.empty);
        }
        &mut self.pages[*page as usize * PAGE + id as usize % PAGE]
    }

    /// The ids that have a value, in increasing order, and their values.
    pub fn iter(&self) -> impl Iterator<Item = (u32, V)> + '_ {
        let used = (0..).zip(&self.page_of).filter(|&(_, &p)| p != NO_PAGE);
        used.flat_map(|(k, &page)| {
            let start = page as usize * PAGE;
            (k * PAGE as u32..).zip(self.pages[start..start + PAGE].iter().copied())
        })
        .filter(|&(_, v)| v != self.empty)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::Rng;
    use std::collections::BTreeMap;

    #[test]
    fn behaves_like_a_sorted_map_across_clearing() {
        let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
        // The last page is not whole.
        let ids = 5 * PAGE + 17;
        let mut map = PageMap::new(ids, u64::MAX);
        for _ in 0..60 {
            let mut reference = BTreeMap::new();
            let range = 1 + rng.below(ids as u64);
            for _ in 0..rng.below(3000) {
                let id = (ids as u64 - 1 - rng.below(range)) as u32;
                if rng.below(2) == 0 {
                    let value = rng.below(1000);
                    *map.get_mut(id) = value;
                    reference.insert(id, value);
                }
                let expected = reference.get(&id).copied().unwrap_or(u64::MAX);
                assert_eq!(map.get(id), expected);
            }
            assert!(map.iter().eq(reference.iter().map(|(&id, &v)| (id, v))));
            map.clear();
            assert_eq!(map.iter().count(), 0);
        }
    }
}
