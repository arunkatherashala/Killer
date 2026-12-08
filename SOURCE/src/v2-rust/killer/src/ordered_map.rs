//! Insertion-ordered string-keyed map backing Killer dictionaries.
//!
//! Python, JavaScript and every JSON tool iterate and print a dictionary in the order its keys
//! were first inserted; a plain hash map would scramble that. Entries live in a vector (so
//! iteration is a straight walk) with a hash index for O(1) lookup. Removal leaves a tombstone
//! that is compacted away once tombstones outnumber live entries.
//!
//! The index (built once the map outgrows [`SMALL`]) is CPython's compact-dict layout: an open
//! addressing table of entry positions, 4 bytes per slot, linear probing, at most half full (so a
//! 200k-key dict has a 2 MB index that stays in the CPU's L2 cache). A lookup reads one index slot
//! and compares the key of the one entry it names; the key itself is stored only once, in
//! `entries`. (It used to be a `HashMap<KStr, usize>`: a second copy of every key, 32 bytes per
//! bucket, and one more random memory access per lookup, which dominated large-dict benchmarks.)

use crate::kstr::KStr;

/// Up to this many entries the map is a plain vector scanned linearly: no hash table, no second
/// copy of every key (a 4-key dictionary literal used to cost a table plus four extra strings).
const SMALL: usize = 8;

/// Index slot that was never used (ends a probe sequence).
const EMPTY: u32 = u32::MAX;
/// Index slot whose entry was removed (a probe continues past it).
const DELETED: u32 = u32::MAX - 1;

#[derive(Clone)]
pub struct OrderedMap<V> {
    entries: Vec<Option<(KStr, V)>>,
    /// Open-addressing table of positions in `entries`; empty while the map is small.
    /// Its length is a power of two, at least twice the number of used slots. (Positions are `u32`:
    /// 4 billion entries are far beyond the VM's memory caps.)
    index: Vec<u32>,
    /// Slots of `index` that are not `EMPTY` (live and `DELETED`).
    used: usize,
    /// Live entries (`entries` minus tombstones).
    live: usize,
    /// False while the map is small: then `entries` has no tombstones and `index` is empty.
    indexed: bool,
}

impl<V> Default for OrderedMap<V> {
    fn default() -> Self {
        OrderedMap {
            entries: Vec::new(),
            index: Vec::new(),
            used: 0,
            live: 0,
            indexed: false,
        }
    }
}

/// FNV-1a over the key bytes, folded to 32 bits (the same function the VM's other string maps use).
#[inline]
fn hash_key(key: &str) -> u32 {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in key.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    (h ^ (h >> 32)) as u32
}

impl<V> OrderedMap<V> {
    pub fn new() -> Self {
        Self::default()
    }

    /// An empty small map with room for exactly `n` entries (at most [`SMALL`]; #94: an object's
    /// field vector sized like the last object made by the same `new`, instead of the 4 entries a
    /// first push reserves).
    #[inline]
    pub fn with_capacity(n: usize) -> Self {
        OrderedMap {
            entries: Vec::with_capacity(n.min(SMALL)),
            ..Self::default()
        }
    }

    /// For an indexed map: `Ok((slot, position))` of `key`, or `Err(slot)`: the index slot a new
    /// key with hash `h` goes to (the first deleted slot on its probe path, else the empty one).
    #[inline]
    fn probe(&self, key: &str, h: u32) -> Result<(usize, usize), usize> {
        let mask = self.index.len() - 1;
        let mut i = h as usize & mask;
        let mut free: Option<usize> = None;
        loop {
            let pos = self.index[i];
            if pos == EMPTY {
                return Err(free.unwrap_or(i));
            }
            if pos == DELETED {
                free.get_or_insert(i);
            } else if let Some((k, _)) = &self.entries[pos as usize] {
                if k.as_str() == key {
                    return Ok((i, pos as usize));
                }
            }
            i = (i + 1) & mask;
        }
    }

    #[inline]
    fn find(&self, key: &str) -> Option<usize> {
        if self.indexed {
            self.probe(key, hash_key(key)).ok().map(|(_, pos)| pos)
        } else {
            self.entries.iter().position(|e| matches!(e, Some((k, _)) if k == key))
        }
    }

    /// Rebuild the index for the live entries with room for `want` of them.
    fn rebuild_index(&mut self, want: usize) {
        let cap = (want.max(SMALL) * 2).next_power_of_two();
        self.index.clear();
        self.index.resize(cap, EMPTY);
        let mask = cap - 1;
        for (p, e) in self.entries.iter().enumerate() {
            if let Some((k, _)) = e {
                let mut i = hash_key(k) as usize & mask;
                while self.index[i] != EMPTY {
                    i = (i + 1) & mask;
                }
                self.index[i] = p as u32;
            }
        }
        self.used = self.live;
        self.indexed = true;
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.live
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    #[inline]
    pub fn contains_key(&self, key: &str) -> bool {
        self.find(key).is_some()
    }

    #[inline]
    pub fn get(&self, key: &str) -> Option<&V> {
        let i = self.find(key)?;
        self.entries[i].as_ref().map(|(_, v)| v)
    }

    #[inline]
    pub fn get_mut(&mut self, key: &str) -> Option<&mut V> {
        let i = self.find(key)?;
        self.entries[i].as_mut().map(|(_, v)| v)
    }

    /// Insert or replace; a replaced key keeps its original position.
    pub fn insert<K: Into<KStr>>(&mut self, key: K, value: V) -> Option<V> {
        let key: KStr = key.into();
        if !self.indexed {
            if let Some(i) = self.find(&key) {
                if let Some((_, slot)) = self.entries[i].as_mut() {
                    return Some(std::mem::replace(slot, value));
                }
            }
            if self.entries.len() < SMALL {
                self.entries.push(Some((key, value)));
                self.live += 1;
                return None;
            }
            self.rebuild_index(self.entries.len() + 1);
        }
        let h = hash_key(&key);
        let slot = match self.probe(&key, h) {
            Ok((_, i)) => {
                return self.entries[i].as_mut().map(|(_, slot)| std::mem::replace(slot, value));
            }
            Err(slot) => slot,
        };
        if self.index[slot] == EMPTY {
            if (self.used + 1) * 2 > self.index.len() {
                // grow (or, with many deleted slots, just clean up) and find the slot again
                self.rebuild_index(self.live + 1);
                return self.insert_new(key, h, value);
            }
            self.used += 1;
        }
        self.index[slot] = self.entries.len() as u32;
        self.entries.push(Some((key, value)));
        self.live += 1;
        None
    }

    /// Add a key known to be absent to a freshly rebuilt index (which has free room).
    fn insert_new(&mut self, key: KStr, h: u32, value: V) -> Option<V> {
        let mask = self.index.len() - 1;
        let mut i = h as usize & mask;
        while self.index[i] != EMPTY {
            i = (i + 1) & mask;
        }
        self.index[i] = self.entries.len() as u32;
        self.used += 1;
        self.entries.push(Some((key, value)));
        self.live += 1;
        None
    }

    pub fn remove(&mut self, key: &str) -> Option<V> {
        if !self.indexed {
            let i = self.find(key)?;
            let (_, value) = self.entries.remove(i)?;
            self.live -= 1;
            return Some(value);
        }
        let (s, i) = self.probe(key, hash_key(key)).ok()?;
        self.index[s] = DELETED;
        let (_, value) = self.entries[i].take()?;
        self.live -= 1;
        // compact once the dead entries dominate, so a queue-like use stays O(1) amortised
        let dead = self.entries.len() - self.live;
        if dead > 32 && dead > self.live {
            self.compact();
        }
        Some(value)
    }

    fn compact(&mut self) {
        self.entries.retain(|e| e.is_some());
        self.rebuild_index(self.live);
    }

    /// Move every live value out (in insertion order), leaving the map empty.
    pub fn take_values(&mut self) -> Vec<V> {
        self.index = Vec::new();
        self.used = 0;
        self.live = 0;
        self.indexed = false;
        std::mem::take(&mut self.entries)
            .into_iter()
            .flatten()
            .map(|(_, v)| v)
            .collect()
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.index = Vec::new();
        self.used = 0;
        self.live = 0;
        self.indexed = false;
    }

    pub fn iter(&self) -> impl Iterator<Item = (&KStr, &V)> {
        self.entries.iter().flatten().map(|(k, v)| (k, v))
    }

    pub fn keys(&self) -> impl Iterator<Item = &KStr> {
        self.entries.iter().flatten().map(|(k, _)| k)
    }

    pub fn values(&self) -> impl Iterator<Item = &V> {
        self.entries.iter().flatten().map(|(_, v)| v)
    }

    pub fn extend<K: Into<KStr>, I: IntoIterator<Item = (K, V)>>(&mut self, iter: I) {
        let iter = iter.into_iter();
        // a small map's entries are its only storage: size them once (a `{..}` literal grew 0-1-2-4)
        if !self.indexed {
            self.entries.reserve(iter.size_hint().0.min(SMALL));
        }
        for (k, v) in iter {
            self.insert(k, v);
        }
    }
}

impl<V: PartialEq> PartialEq for OrderedMap<V> {
    /// Dictionaries are equal when they hold the same pairs, whatever the insertion order.
    fn eq(&self, other: &Self) -> bool {
        self.len() == other.len() && self.iter().all(|(k, v)| other.get(k) == Some(v))
    }
}

impl<V: std::fmt::Debug> std::fmt::Debug for OrderedMap<V> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_map().entries(self.iter()).finish()
    }
}

impl<V, K: Into<KStr>> FromIterator<(K, V)> for OrderedMap<V> {
    fn from_iter<I: IntoIterator<Item = (K, V)>>(iter: I) -> Self {
        let mut map = OrderedMap::new();
        map.extend(iter);
        map
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_insertion_order_and_replaces_in_place() {
        let mut m = OrderedMap::new();
        m.insert("z".to_string(), 1);
        m.insert("a".to_string(), 2);
        m.insert("m".to_string(), 3);
        assert_eq!(m.insert("a".to_string(), 9), Some(2));
        let keys: Vec<&str> = m.keys().map(|k| k.as_str()).collect();
        assert_eq!(keys, ["z", "a", "m"]);
        assert_eq!(m.get("a"), Some(&9));
        assert_eq!(m.len(), 3);
    }

    #[test]
    fn removal_keeps_order_and_compaction_keeps_lookups_valid() {
        let mut m = OrderedMap::new();
        for i in 0..200 {
            m.insert(format!("k{i}"), i);
        }
        for i in 0..150 {
            assert_eq!(m.remove(&format!("k{i}")), Some(i));
        }
        assert_eq!(m.len(), 50);
        assert_eq!(m.get("k199"), Some(&199));
        assert_eq!(m.get("k3"), None);
        let first: Vec<&str> = m.keys().take(2).map(|k| k.as_str()).collect();
        assert_eq!(first, ["k150", "k151"]);
        m.insert("k3".to_string(), 3);
        assert_eq!(m.keys().last().map(|k| k.as_str()), Some("k3"));
    }

    /// Random inserts, overwrites, removals and lookups against a plain reference (a vector of
    /// pairs in insertion order), across the small/indexed switch, index growth, deleted-slot reuse
    /// and compaction.
    #[test]
    fn randomized_against_a_reference() {
        let mut seed: u64 = 0x9E37_79B9_7F4A_7C15;
        let mut next = |m: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % m
        };
        for round in 0..40 {
            let keyspace = [4u64, 12, 60, 700][round % 4];
            let mut m: OrderedMap<u64> = OrderedMap::new();
            let mut reference: Vec<(String, u64)> = Vec::new();
            for step in 0..3000u64 {
                let k = format!("k{}", next(keyspace));
                match next(10) {
                    0..=4 => {
                        let old = m.insert(k.clone(), step);
                        let r = reference.iter_mut().find(|(rk, _)| *rk == k);
                        match r {
                            Some((_, v)) => assert_eq!(old, Some(std::mem::replace(v, step))),
                            None => {
                                assert_eq!(old, None);
                                reference.push((k, step));
                            }
                        }
                    }
                    5..=7 => {
                        let got = m.remove(&k);
                        let at = reference.iter().position(|(rk, _)| *rk == k);
                        assert_eq!(got, at.map(|i| reference.remove(i).1));
                    }
                    _ => {
                        let want = reference.iter().find(|(rk, _)| *rk == k).map(|(_, v)| v);
                        assert_eq!(m.get(&k), want);
                        assert_eq!(m.contains_key(&k), want.is_some());
                    }
                }
                assert_eq!(m.len(), reference.len());
            }
            let keys: Vec<&str> = m.keys().map(|k| k.as_str()).collect();
            let want: Vec<&str> = reference.iter().map(|(k, _)| k.as_str()).collect();
            assert_eq!(keys, want, "round {round}");
            for (k, v) in &reference {
                assert_eq!(m.get(k), Some(v));
            }
        }
    }

    #[test]
    fn small_map_removes_in_place_and_grows_into_an_index() {
        let mut m = OrderedMap::new();
        for i in 0..6 {
            m.insert(format!("k{i}"), i);
        }
        assert_eq!(m.remove("k2"), Some(2));
        assert_eq!(m.remove("nope"), None);
        let keys: Vec<&str> = m.keys().map(|k| k.as_str()).collect();
        assert_eq!(keys, ["k0", "k1", "k3", "k4", "k5"]);
        assert_eq!(m.len(), 5);
        for i in 10..30 {
            m.insert(format!("k{i}"), i);
        }
        assert_eq!(m.len(), 25);
        assert_eq!(m.get("k3"), Some(&3));
        assert_eq!(m.get("k29"), Some(&29));
        assert_eq!(m.get("k2"), None);
        assert_eq!(m.remove("k0"), Some(0));
        assert_eq!(m.keys().next().map(|k| k.as_str()), Some("k1"));
        m.clear();
        m.insert("z".to_string(), 1);
        assert_eq!(m.get("z"), Some(&1));
    }
}
