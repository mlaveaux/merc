#![forbid(unsafe_code)]

use std::sync::Arc;

use merc_unsafety::ConcurrentIndexedSet;
use rustc_hash::FxHashMap;

use crate::ProtectedReadGuard;
use crate::ProtectedSend;
use crate::Term;
use crate::aterm::ATermRef;

/// An append-only set of terms that several threads fill at the same time, and that gives every
/// distinct term a dense and stable index.
///
/// The set protects all its terms with a single root, instead of a protection per term. Cloning it
/// gives another reference to the same set.
#[derive(Clone, Default)]
pub struct ConcurrentTermSet {
    terms: Arc<ProtectedSend<ConcurrentIndexedSet<ATermRef<'static>>>>,
}

impl ConcurrentTermSet {
    /// Creates an empty set.
    pub fn new() -> Self {
        Self::default()
    }

    /// Gives access to the terms by their index. This prevents garbage collection for as long as the
    /// guard exists, so it should be short-lived.
    pub fn read(&self) -> ProtectedReadGuard<'_, ConcurrentIndexedSet<ATermRef<'static>>> {
        self.terms.read()
    }

    /// Returns a writer for the current thread.
    pub fn writer(&self) -> ConcurrentTermSetWriter {
        ConcurrentTermSetWriter {
            set: self.clone(),
            indices: FxHashMap::default(),
        }
    }
}

/// Inserts terms into a [ConcurrentTermSet], and remembers the indices of the terms that it has seen
/// so that the threads do not contend for the shared set.
pub struct ConcurrentTermSetWriter {
    set: ConcurrentTermSet,

    /// The index of a term by its address. The set keeps its terms alive and never removes one, so
    /// the address of a term in the set is never reused, and the term needs no protection here.
    indices: FxHashMap<usize, usize>,
}

impl ConcurrentTermSetWriter {
    /// The set that this writer inserts into.
    pub fn set(&self) -> &ConcurrentTermSet {
        &self.set
    }

    /// Inserts `term` if the set does not contain it yet, and returns its index.
    pub fn insert<'a, 'b, T: Term<'a, 'b>>(&mut self, term: &'b T) -> usize {
        let address = term.shared().erased().as_ptr() as usize;
        *self
            .indices
            .entry(address)
            .or_insert_with(|| self.set.read().insert(term.copy()).0)
    }
}

#[cfg(test)]
mod tests {
    use std::thread;

    use merc_utilities::random_test;
    use rand::RngExt;

    use crate::ATerm;
    use crate::ATermInt;
    use crate::ConcurrentTermSet;
    use crate::Symbol;
    use crate::Term;
    use crate::storage::THREAD_TERM_POOL;

    /// The term `f(value)`.
    fn term(value: usize) -> ATerm {
        ATerm::with_args(&Symbol::new("f", 1), &[ATermInt::new(value)]).protect()
    }

    /// Inserts `values` from every thread, with a garbage collection after every `interval` values, and
    /// checks that equal terms have equal indices in all threads, and that an index gives its term.
    fn check_concurrent_inserts(values: &[Vec<usize>], interval: usize) {
        let set = ConcurrentTermSet::new();
        let indices: Vec<Vec<usize>> = thread::scope(|scope| {
            let threads: Vec<_> = values
                .iter()
                .map(|values| {
                    let set = &set;
                    scope.spawn(move || {
                        let mut writer = set.writer();
                        values
                            .iter()
                            .enumerate()
                            .map(|(position, &value)| {
                                if position % interval == 0 {
                                    THREAD_TERM_POOL.with(|tp| tp.force_collect_garbage());
                                }
                                // Only the set protects the term after this.
                                writer.insert(&term(value))
                            })
                            .collect()
                    })
                })
                .collect();
            threads.into_iter().map(|thread| thread.join().unwrap()).collect()
        });

        let mut distinct: Vec<usize> = values.iter().flatten().copied().collect();
        distinct.sort();
        distinct.dedup();
        assert_eq!(set.read().len(), distinct.len(), "every distinct term has one index");
        for (values, indices) in values.iter().zip(&indices) {
            for (&value, &index) in values.iter().zip(indices) {
                assert_eq!(set.read().get_by_index(index).unwrap().protect(), term(value));
            }
        }
    }

    #[test]
    #[cfg_attr(miri, ignore)] // This test runs too slow under miri.
    fn test_random_concurrent_inserts() {
        random_test(20, |rng| {
            let values: Vec<Vec<usize>> = (0..4)
                .map(|_| (0..200).map(|_| rng.random_range(0..100)).collect())
                .collect();
            check_concurrent_inserts(&values, 20);
        });
    }

    /// A small version of [test_random_concurrent_inserts] for miri.
    #[test]
    fn test_concurrent_inserts() {
        check_concurrent_inserts(&[vec![0, 1, 0, 2], vec![2, 0, 3, 2]], 2);
    }
}
