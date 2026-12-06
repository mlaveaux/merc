use std::fmt;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;

/// A concurrent, open-addressing table of indices into storage kept elsewhere, in the style of
/// Sylvan's unique table.
///
/// Every bucket is one `u64`: some bits of the key's hash (the tag) and the index plus one, so
/// that zero means empty. The keys themselves live in the storage the indices point into, so a
/// lookup compares tags in the buckets and only reads the storage when a tag matches.
///
/// Lookups only load buckets, and an insert claims an empty bucket with one compare-and-swap, so
/// neither writes memory that other lookups read, except the bucket it claims. The table does not
/// grow by itself: [`IndexTable::find_or_insert`] refuses inserts beyond [`IndexTable::is_full`],
/// and the owner grows it through `&mut self` with [`IndexTable::grow`], for example under the
/// exclusive side of a `BfSharedMutex`.
pub(crate) struct IndexTable {
    /// The buckets, a power of two of them.
    buckets: Box<[AtomicU64]>,
    /// The number of occupied buckets.
    len: AtomicUsize,
}

/// The number of bits for the index (plus one) in a bucket.
const INDEX_BITS: u32 = 40;
const INDEX_MASK: u64 = (1 << INDEX_BITS) - 1;

/// The tag is the remaining bits of a bucket.
const TAG_SHIFT: u32 = INDEX_BITS;

/// The number of buckets a table starts with, as a power of two.
const MIN_BITS: u32 = 12;

/// Multiplier for Fibonacci hashing, see [`IndexTable::start`].
const FIBONACCI: u64 = 0x9E37_79B9_7F4A_7C15;

/// [`IndexTable::find_or_insert`] did not insert, because the table is too full.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TableFull;

impl IndexTable {
    /// Creates an empty table with the minimum number of buckets.
    pub(crate) fn new() -> IndexTable {
        IndexTable::with_bits(MIN_BITS)
    }

    /// Creates an empty table with `1 << bits` buckets.
    fn with_bits(bits: u32) -> IndexTable {
        IndexTable {
            buckets: (0..1usize << bits).map(|_| AtomicU64::new(0)).collect(),
            len: AtomicUsize::new(0),
        }
    }

    /// Returns the number of indices in the table.
    pub(crate) fn len(&self) -> usize {
        self.len.load(Ordering::Relaxed)
    }

    /// Returns true if the table should grow: it is more than three quarters full.
    pub(crate) fn should_grow(&self) -> bool {
        self.len() > self.buckets.len() / 4 * 3
    }

    /// Returns true if the table refuses inserts: it is more than seven eighths full. The gap to
    /// a completely full table leaves room for the inserts that are racing past this check, one
    /// per thread, so a probe always finds an empty bucket.
    pub(crate) fn is_full(&self) -> bool {
        self.len() > self.buckets.len() / 8 * 7
    }

    /// Returns the index for which `eq` holds, inserting the index returned by `make` if there
    /// is none. Returns the index and whether it was inserted.
    ///
    /// `hash` must be the hash of the key that `eq` compares with. `make` runs at most once and
    /// must return a fresh index, at which the key is already stored and published (with release
    /// ordering), so that threads that find the index can read the key. When another thread
    /// inserts an equal key at the same time, its index is returned and the index from `make` is
    /// left unused.
    #[inline]
    pub(crate) fn find_or_insert(
        &self,
        hash: u64,
        eq: impl Fn(usize) -> bool,
        make: impl FnOnce() -> usize,
    ) -> Result<(usize, bool), TableFull> {
        let mask = self.buckets.len() - 1;
        let tag = hash << TAG_SHIFT;
        let mut slot = self.start(hash);
        let mut make = Some(make);
        let mut made = None;

        loop {
            let bucket = &self.buckets[slot];
            let mut value = bucket.load(Ordering::Acquire);

            if value == 0 {
                let index = match made {
                    Some(index) => index,
                    None => {
                        if self.is_full() {
                            return Err(TableFull);
                        }
                        let index = (make.take().expect("make runs at most once"))();
                        debug_assert!((index as u64) < INDEX_MASK, "index does not fit in a bucket");
                        made = Some(index);
                        index
                    }
                };

                match bucket.compare_exchange(0, tag | (index as u64 + 1), Ordering::AcqRel, Ordering::Acquire) {
                    Ok(_) => {
                        self.len.fetch_add(1, Ordering::Relaxed);
                        return Ok((index, true));
                    }
                    // Another thread claimed this bucket first, check whether it inserted our key.
                    Err(actual) => value = actual,
                }
            }

            if value & !INDEX_MASK == tag {
                let index = ((value & INDEX_MASK) - 1) as usize;
                if eq(index) {
                    return Ok((index, false));
                }
            }

            slot = (slot + 1) & mask;
        }
    }

    /// Doubles the number of buckets, until the table no longer [`IndexTable::should_grow`].
    /// `hash` must return the hash of the key stored at an index.
    pub(crate) fn grow(&mut self, hash: impl Fn(usize) -> u64) {
        let mut bits = self.buckets.len().trailing_zeros();
        while self.len() > (1usize << bits) / 4 * 3 {
            bits += 1;
        }
        if bits == self.buckets.len().trailing_zeros() {
            return;
        }

        let old = std::mem::replace(self, IndexTable::with_bits(bits));
        let mask = self.buckets.len() - 1;
        for bucket in old.buckets.iter() {
            let value = bucket.load(Ordering::Relaxed);
            if value != 0 {
                let hash = hash(((value & INDEX_MASK) - 1) as usize);
                let mut slot = self.start(hash);
                while *self.buckets[slot].get_mut() != 0 {
                    slot = (slot + 1) & mask;
                }
                *self.buckets[slot].get_mut() = (hash << TAG_SHIFT) | (value & INDEX_MASK);
            }
        }
        *self.len.get_mut() = old.len();
    }

    /// Removes every index, and shrinks the table back to its initial size.
    pub(crate) fn clear(&mut self) {
        *self = IndexTable::new();
    }

    /// Returns the first bucket to probe for `hash`.
    #[inline]
    fn start(&self, hash: u64) -> usize {
        // Fibonacci hashing takes the high bits of the product, which depend on all bits of the
        // hash. The tag is taken from the low bits of the hash, so the two are mostly independent.
        let bits = self.buckets.len().trailing_zeros();
        (hash.wrapping_mul(FIBONACCI) >> (u64::BITS - bits)) as usize
    }
}

impl Default for IndexTable {
    fn default() -> IndexTable {
        IndexTable::new()
    }
}

impl fmt::Debug for IndexTable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IndexTable")
            .field("len", &self.len())
            .field("buckets", &self.buckets.len())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use std::hash::BuildHasher;
    use std::sync::Mutex;

    use rustc_hash::FxBuildHasher;

    use super::IndexTable;
    use super::TableFull;

    #[test]
    fn test_index_table_insert_and_grow() {
        let keys: Mutex<Vec<u64>> = Mutex::new(Vec::new());
        let hash = |key: u64| FxBuildHasher.hash_one(key);
        let mut table = IndexTable::new();

        let insert = |table: &IndexTable, key: u64| {
            table.find_or_insert(
                hash(key),
                |index| keys.lock().unwrap()[index] == key,
                || {
                    let mut keys = keys.lock().unwrap();
                    keys.push(key);
                    keys.len() - 1
                },
            )
        };

        for key in 0..10_000u64 {
            match insert(&table, key) {
                Ok((index, inserted)) => {
                    assert!(inserted);
                    assert_eq!(keys.lock().unwrap()[index], key);
                }
                Err(TableFull) => {
                    let stored = keys.lock().unwrap().clone();
                    table.grow(|index| hash(stored[index]));
                    assert!(insert(&table, key).unwrap().1);
                }
            }
            if table.should_grow() {
                let stored = keys.lock().unwrap().clone();
                table.grow(|index| hash(stored[index]));
            }
        }

        assert_eq!(table.len(), 10_000);
        for key in 0..10_000u64 {
            let (index, inserted) = insert(&table, key).unwrap();
            assert!(!inserted);
            assert_eq!(keys.lock().unwrap()[index], key);
        }
    }
}
