//! One copy of each distinct file name while the arena is packed (`Index::compact`).

/// Where each distinct name is in the arena that is being packed: an open hash table of (offset, length), length 0 = free.
#[derive(Default)]
pub(super) struct Names {
    slots: Vec<(u32, u16)>,
    used: usize,
    hash: std::hash::RandomState,
}

impl Names {
    /// The offset of `name` in `arena`, added at its end when it is new.
    pub(super) fn place(&mut self, arena: &mut Vec<u8>, name: &[u8]) -> u32 {
        if self.used * 4 >= self.slots.len() * 3 {
            let old = std::mem::take(&mut self.slots);
            self.slots = vec![(0, 0); (old.len() * 2).max(1 << 10)];
            for s in old.into_iter().filter(|s| s.1 > 0) {
                let at = self.find(arena, &arena[s.0 as usize..][..s.1 as usize]);
                self.slots[at] = s;
            }
        }
        let at = self.find(arena, name);
        if self.slots[at].1 == 0 {
            self.slots[at] = (u32::try_from(arena.len()).expect("live arena fits in u32"), name.len() as u16);
            self.used += 1;
            arena.extend_from_slice(name);
        }
        self.slots[at].0
    }

    /// The slot that holds `name`, or the free one it belongs in. The table is never full.
    fn find(&self, arena: &[u8], name: &[u8]) -> usize {
        use std::hash::BuildHasher;
        let mask = self.slots.len() - 1;
        let mut at = self.hash.hash_one(name) as usize & mask;
        loop {
            let (off, len) = self.slots[at];
            if len == 0 || (len as usize == name.len() && &arena[off as usize..][..len as usize] == name) { return at; }
            at = (at + 1) & mask;
        }
    }
}
