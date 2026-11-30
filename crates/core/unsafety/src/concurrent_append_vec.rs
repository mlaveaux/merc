use std::array;
use std::cell::UnsafeCell;
use std::marker::PhantomData;
use std::mem::MaybeUninit;
use std::mem::needs_drop;
use std::ptr::null_mut;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::AtomicPtr;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;

use crossbeam_utils::CachePadded;

/// Fixed number of buckets. A `usize`-indexed pool never needs more, because the
/// buckets grow geometrically and the largest reachable block index lands well
/// inside this range (checked in [`bucket_of_block`]).
const NUM_BUCKETS: usize = usize::BITS as usize;

/// Number of blocks held by the first bucket, expressed as a shift. Later
/// buckets double in size, so this also fixes how quickly the geometric growth
/// kicks in.
const FIRST_BITS: u32 = 4;
const FIRST_BLOCKS: usize = 1 << FIRST_BITS;

/// An append-only, thread-safe vector whose [`push`](Self::push) returns the
/// index the element landed at. The indices are dense: `n` pushes return
/// exactly the indices `0..n`.
///
/// # Details
///
/// Every push takes its index from one shared counter with a single
/// `fetch_add`, writes the slot, and then publishes it through a per-slot flag,
/// in the style of `boxcar::Vec`. Storage lives in geometrically growing buckets
/// of `BLOCK`-sized blocks, so existing elements never move and references stay
/// valid while other threads push.
pub struct ConcurrentAppendVec<T, const BLOCK: usize = 256> {
    /// The next index to hand out, which is also the number of indices handed out.
    next: CachePadded<AtomicUsize>,
    /// Geometrically growing, lazily allocated storage buckets.
    buckets: [AtomicPtr<Bucket<T>>; NUM_BUCKETS],
    /// Marks `T` as owned so the auto `Send`/`Sync` derivation depends on it;
    /// the real bounds are supplied by the manual `unsafe impl`s below.
    _marker: PhantomData<*mut T>,
}

/// SAFETY: the vector owns its `T` values; moving it to another thread is sound
/// exactly when `T` may move between threads.
unsafe impl<T: Send, const BLOCK: usize> Send for ConcurrentAppendVec<T, BLOCK> {}

/// SAFETY: sharing `&self` lets threads push values (dropped or read by other
/// threads, needing `T: Send`) and obtain `&T` (needing `T: Sync`). Every index
/// is handed out once, so a slot has a single writer, and its write is published
/// through the slot's release/acquire flag, so no two accesses to a slot race.
unsafe impl<T: Send + Sync, const BLOCK: usize> Sync for ConcurrentAppendVec<T, BLOCK> {}

/// One storage bucket: a run of slots, each with a flag that publishes it.
struct Bucket<T> {
    /// The slots, written through `&self` so guarded by `UnsafeCell`.
    slots: Box<[UnsafeCell<MaybeUninit<T>>]>,
    /// Whether each slot has been written.
    written: Box<[AtomicBool]>,
}

impl<T> Bucket<T> {
    fn new(slot_count: usize) -> Bucket<T> {
        let slots = (0..slot_count)
            .map(|_| UnsafeCell::new(MaybeUninit::uninit()))
            .collect::<Vec<_>>()
            .into_boxed_slice();
        let written = (0..slot_count)
            .map(|_| AtomicBool::new(false))
            .collect::<Vec<_>>()
            .into_boxed_slice();
        Bucket { slots, written }
    }
}

impl<T> Drop for Bucket<T> {
    fn drop(&mut self) {
        if needs_drop::<T>() {
            for (slot, written) in self.slots.iter_mut().zip(self.written.iter_mut()) {
                if *written.get_mut() {
                    // SAFETY: a written slot was initialized and is uniquely owned
                    // here (`&mut self`), so dropping it once is sound.
                    unsafe {
                        slot.get_mut().assume_init_drop();
                    }
                }
            }
        }
    }
}

impl<T, const BLOCK: usize> ConcurrentAppendVec<T, BLOCK> {
    /// Base-two logarithm of `BLOCK`, valid because `BLOCK` is a power of two.
    const BLOCK_BITS: u32 = BLOCK.trailing_zeros();

    /// Creates a new empty vector.
    pub fn new() -> ConcurrentAppendVec<T, BLOCK> {
        const {
            assert!(
                BLOCK.is_power_of_two() && BLOCK >= 2,
                "BLOCK must be a power of two >= 2"
            )
        };
        ConcurrentAppendVec {
            next: CachePadded::new(AtomicUsize::new(0)),
            buckets: array::from_fn(|_| AtomicPtr::new(null_mut())),
            _marker: PhantomData,
        }
    }

    /// Appends `value` and returns the index it was stored at.
    pub fn push(&self, value: T) -> usize {
        let index = self.next.fetch_add(1, Ordering::Relaxed);
        let (bucket_index, slot) = Self::locate(index);
        let bucket = self.bucket_or_alloc(bucket_index);

        // SAFETY: `index` was handed out to this call only, so no other thread
        // writes this slot, and none reads it before the flag below publishes it.
        unsafe {
            (*bucket.slots[slot].get()).write(value);
        }

        // The release pairs with the acquire in `get` to expose the write.
        bucket.written[slot].store(true, Ordering::Release);
        index
    }

    /// Returns the element at `index`, or `None` if `index` was not written (yet).
    pub fn get(&self, index: usize) -> Option<&T> {
        let (bucket_index, slot) = Self::locate(index);
        // SAFETY: a bucket pointer is null or a `Box` we own and keep alive until
        // `&mut self` is taken; the acquire pairs with the allocating release.
        let bucket = unsafe { self.buckets[bucket_index].load(Ordering::Acquire).as_ref()? };
        if bucket.written[slot].load(Ordering::Acquire) {
            // SAFETY: the flag is set after the slot was written, and the acquire
            // synchronizes with that release, so the slot is initialized and,
            // being append-only, never mutated again.
            Some(unsafe { (*bucket.slots[slot].get()).assume_init_ref() })
        } else {
            None
        }
    }

    /// Returns the element at `index` without verifying that it was written.
    ///
    /// # Safety
    ///
    /// `index` must have been returned by a previous [`push`](Self::push) whose
    /// effect is visible to the caller through external synchronization (a lock,
    /// or joining the producing thread). Passing an index that was not written is
    /// undefined behavior. Skipping the flag load makes this cheaper than
    /// [`get`](Self::get) on hot read paths.
    pub unsafe fn get_unchecked(&self, index: usize) -> &T {
        let (bucket_index, slot) = Self::locate(index);
        let pointer = self.buckets[bucket_index].load(Ordering::Acquire);
        debug_assert!(!pointer.is_null(), "get_unchecked on an unallocated bucket");
        // SAFETY: by the contract `index` came from a published `push`, so its
        // bucket is allocated and the slot initialized, and that push
        // happens-before this read; reading the slot is therefore sound.
        unsafe {
            let bucket = &*pointer;
            (*bucket.slots[slot].get()).assume_init_ref()
        }
    }

    /// Returns the number of indices handed out. This is the number of elements
    /// once every push has returned, so it is a snapshot only when no push runs
    /// concurrently.
    pub fn len(&self) -> usize {
        self.next.load(Ordering::Relaxed)
    }

    /// Returns true if no index has been handed out.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Iterates the written elements in index order.
    pub fn iter(&self) -> impl Iterator<Item = &T> {
        (0..self.len()).filter_map(move |index| self.get(index))
    }

    /// Removes every element, invalidating all previously returned indices.
    pub fn clear(&mut self) {
        for bucket in &mut self.buckets {
            let pointer = *bucket.get_mut();
            if !pointer.is_null() {
                // SAFETY: `&mut self` is exclusive, so reclaiming the owned box
                // (which drops its initialized slots) cannot race.
                unsafe {
                    drop(Box::from_raw(pointer));
                }
                *bucket.get_mut() = null_mut();
            }
        }
        *self.next.get_mut() = 0;
    }

    /// Returns the bucket for `bucket_index`, allocating it on first use.
    fn bucket_or_alloc(&self, bucket_index: usize) -> &Bucket<T> {
        let slot = &self.buckets[bucket_index];
        let pointer = slot.load(Ordering::Acquire);
        if !pointer.is_null() {
            // SAFETY: non-null means a `Box` we allocated and still own.
            return unsafe { &*pointer };
        }

        let allocated = Box::into_raw(Box::new(Bucket::<T>::new(bucket_blocks(bucket_index) * BLOCK)));
        match slot.compare_exchange(null_mut(), allocated, Ordering::Release, Ordering::Acquire) {
            // SAFETY: we published `allocated`; it stays valid until `&mut self`.
            Ok(_) => unsafe { &*allocated },
            Err(winner) => {
                // SAFETY: another thread won the race; reclaim our unused
                // allocation and use the published one instead.
                unsafe {
                    drop(Box::from_raw(allocated));
                    &*winner
                }
            }
        }
    }

    /// Splits `index` into its bucket and its slot within the bucket.
    fn locate(index: usize) -> (usize, usize) {
        let block = index >> Self::BLOCK_BITS;
        let bucket_index = bucket_of_block(block);
        let slot = index - (bucket_start_blocks(bucket_index) << Self::BLOCK_BITS);
        (bucket_index, slot)
    }
}

impl<T, const BLOCK: usize> Default for ConcurrentAppendVec<T, BLOCK> {
    fn default() -> ConcurrentAppendVec<T, BLOCK> {
        ConcurrentAppendVec::new()
    }
}

impl<T, const BLOCK: usize> Drop for ConcurrentAppendVec<T, BLOCK> {
    fn drop(&mut self) {
        for bucket in &mut self.buckets {
            let pointer = *bucket.get_mut();
            if !pointer.is_null() {
                // SAFETY: at drop we hold exclusive access; the box drops its
                // initialized slots and frees its storage exactly once.
                unsafe {
                    drop(Box::from_raw(pointer));
                }
            }
        }
    }
}

/// Returns the bucket holding block `block`.
fn bucket_of_block(block: usize) -> usize {
    if block < FIRST_BLOCKS {
        0
    } else {
        (usize::BITS - (block >> FIRST_BITS).leading_zeros()) as usize
    }
}

/// Returns the first block index stored in bucket `bucket`.
fn bucket_start_blocks(bucket: usize) -> usize {
    if bucket == 0 { 0 } else { FIRST_BLOCKS << (bucket - 1) }
}

/// Returns the number of blocks stored in bucket `bucket`.
fn bucket_blocks(bucket: usize) -> usize {
    if bucket == 0 {
        FIRST_BLOCKS
    } else {
        FIRST_BLOCKS << (bucket - 1)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::collections::HashSet;
    use std::sync::Arc;
    use std::sync::Mutex;
    use std::sync::atomic::AtomicUsize;
    use std::sync::atomic::Ordering;

    use merc_utilities::random_test;
    use merc_utilities::random_test_threads;
    use rand::RngExt;

    use super::ConcurrentAppendVec;

    /// Pushes random values, checking that every returned index resolves to the
    /// value pushed, that the length matches the number of pushes, and that `iter`
    /// yields the values in index order.
    #[test]
    #[cfg_attr(miri, ignore)]
    fn random_push_get_len() {
        random_test(50, |rng| {
            // A small block size exercises many bucket boundaries.
            let vec: ConcurrentAppendVec<u64, 4> = ConcurrentAppendVec::new();
            let mut model: HashMap<usize, u64> = HashMap::new();

            for _ in 0..200 {
                let value = rng.random_range(0..1000u64);
                let index = vec.push(value);
                assert!(model.insert(index, value).is_none(), "indices are unique");
                assert_eq!(vec.get(index), Some(&value), "index resolves to its value");
            }

            assert_eq!(vec.len(), model.len(), "length counts written elements");
            for (&index, &value) in &model {
                assert_eq!(vec.get(index), Some(&value));
            }

            let mut expected: Vec<(usize, u64)> = model.into_iter().collect();
            expected.sort_unstable();
            let expected: Vec<u64> = expected.into_iter().map(|(_, value)| value).collect();
            let collected: Vec<u64> = vec.iter().copied().collect();
            assert_eq!(
                collected, expected,
                "iter visits every written element once, in index order"
            );
        });
    }

    /// Pushes return the indices `0..n` in order, and unwritten indices read back as `None`.
    #[test]
    fn indices_are_dense() {
        let vec: ConcurrentAppendVec<u64, 4> = ConcurrentAppendVec::new();
        for value in 0..10u64 {
            assert_eq!(vec.push(value * 10), value as usize);
        }
        assert_eq!(vec.get(9), Some(&90));
        assert_eq!(vec.get(10), None, "not written yet");
        assert_eq!(vec.get(1000), None, "out of range");
        assert_eq!(vec.len(), 10);
    }

    /// `get_unchecked` returns the same reference as `get` for written indices,
    /// across the block and bucket boundaries that a small `BLOCK` produces.
    #[test]
    fn get_unchecked_matches_get() {
        let vec: ConcurrentAppendVec<u64, 4> = ConcurrentAppendVec::new();
        let entries: Vec<(usize, u64)> = (0..40u64).map(|value| (vec.push(value * 7), value * 7)).collect();
        for (index, value) in entries {
            // SAFETY: `index` was just returned by `push` on this thread.
            assert_eq!(unsafe { vec.get_unchecked(index) }, &value);
            assert_eq!(vec.get(index), Some(&value));
        }
    }

    /// Pushes across many threads, then verifies after the join that every
    /// returned index still resolves and that the indices are exactly `0..n`.
    #[test]
    #[cfg_attr(miri, ignore)]
    fn random_concurrent_push() {
        let vec: Arc<ConcurrentAppendVec<u64>> = Arc::new(ConcurrentAppendVec::new());
        let results: Arc<Mutex<Vec<(usize, u64)>>> = Arc::new(Mutex::new(Vec::new()));

        random_test_threads(
            1000,
            8,
            || (Arc::clone(&vec), Arc::clone(&results)),
            move |rng, (vec, results)| {
                let value = rng.random_range(0..1_000_000u64);
                let index = vec.push(value);
                results.lock().unwrap().push((index, value));
            },
        );

        let results = results.lock().unwrap();
        let mut seen = HashSet::new();
        for &(index, value) in results.iter() {
            assert!(seen.insert(index), "indices are globally unique");
            assert_eq!(vec.get(index), Some(&value), "index resolves after the join");
        }
        assert_eq!(vec.len(), results.len(), "length counts every push");
        assert!(
            (0..results.len()).all(|index| seen.contains(&index)),
            "indices are dense"
        );
    }

    /// A small concurrent smoke test kept light enough for Miri's data-race
    /// detector: threads push and concurrently read back recorded indices,
    /// exercising the per-slot release/acquire publication and the bucket
    /// allocation race.
    #[test]
    fn concurrent_push_and_get() {
        let vec: Arc<ConcurrentAppendVec<u64, 4>> = Arc::new(ConcurrentAppendVec::new());
        let recorded: Arc<Mutex<Vec<(usize, u64)>>> = Arc::new(Mutex::new(Vec::new()));

        let threads: Vec<_> = (0..4u64)
            .map(|thread| {
                let vec = Arc::clone(&vec);
                let recorded = Arc::clone(&recorded);
                std::thread::spawn(move || {
                    for step in 0..25u64 {
                        let value = thread * 1000 + step;
                        let index = vec.push(value);
                        recorded.lock().unwrap().push((index, value));

                        // Read back an arbitrary already-recorded entry, which
                        // may belong to another thread.
                        let entry = {
                            let guard = recorded.lock().unwrap();
                            guard[(value as usize) % guard.len()]
                        };
                        assert_eq!(vec.get(entry.0), Some(&entry.1));
                    }
                })
            })
            .collect();
        for thread in threads {
            thread.join().unwrap();
        }

        let recorded = recorded.lock().unwrap();
        assert_eq!(vec.len(), recorded.len());
        for &(index, value) in recorded.iter() {
            assert_eq!(vec.get(index), Some(&value));
        }
    }

    /// Verifies that dropping (and clearing) the vector drops each written value
    /// exactly once, including in partially filled blocks.
    #[test]
    fn drops_each_written_value_once() {
        struct DropCounter(Arc<AtomicUsize>);
        impl Drop for DropCounter {
            fn drop(&mut self) {
                self.0.fetch_add(1, Ordering::Relaxed);
            }
        }

        let drops = Arc::new(AtomicUsize::new(0));

        {
            let vec: ConcurrentAppendVec<DropCounter, 4> = ConcurrentAppendVec::new();
            for _ in 0..10 {
                vec.push(DropCounter(Arc::clone(&drops)));
            }
            // Ten pushes over blocks of four leave the last block partially filled.
            assert_eq!(vec.len(), 10);
        }
        assert_eq!(
            drops.load(Ordering::Relaxed),
            10,
            "dropping frees every written value once"
        );

        drops.store(0, Ordering::Relaxed);
        let mut vec: ConcurrentAppendVec<DropCounter, 4> = ConcurrentAppendVec::new();
        for _ in 0..7 {
            vec.push(DropCounter(Arc::clone(&drops)));
        }
        vec.clear();
        assert_eq!(drops.load(Ordering::Relaxed), 7, "clear frees every written value once");
        assert_eq!(vec.len(), 0, "clear empties the vector");
        assert!(vec.get(0).is_none());

        // The cleared vector is reusable.
        assert_eq!(vec.push(DropCounter(Arc::clone(&drops))), 0);
    }
}
