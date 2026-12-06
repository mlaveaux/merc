use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::AtomicU32;
use std::sync::atomic::Ordering;

use merc_sylvan::Ldd;
use merc_sylvan::Sylvan;
use merc_sylvan::SylvanConfig;
use merc_utilities::MercError;

use crate::SatCount;

use super::BackendRelationMeta;
use super::LddBackend;
use super::LddOps;
use super::Value;

/// The [`LddBackend`] that uses the multi-core library Sylvan, through the safe interface of `merc_sylvan`.
///
/// Sylvan keeps one global node table, so every [`SylvanBackend`] in a process shares the sets. Sylvan
/// stops, and joins its worker threads, when the last backend is dropped and no set is alive anymore.
///
/// It is also a [`BddBackend`](crate::BddBackend), whose BDDs live in the same Sylvan instance. Sylvan has no
/// variable objects, so every backend (and its clones) numbers the BDD variables it adds on its own.
#[derive(Clone, Debug)]
pub struct SylvanBackend {
    pub(crate) sylvan: Sylvan,

    /// The number of BDD variables that were added.
    pub(crate) bdd_vars: Arc<AtomicU32>,
}

impl SylvanBackend {
    /// Starts Sylvan with the given configuration, unless it is already running, in which case the
    /// configuration is ignored.
    pub fn new(config: &SylvanConfig) -> Self {
        Self {
            sylvan: Sylvan::initialise(config),
            bdd_vars: Arc::new(AtomicU32::new(0)),
        }
    }
}

impl LddOps for SylvanBackend {
    type Ldd = Ldd;

    fn empty_set(&self) -> Ldd {
        self.sylvan.empty_set()
    }

    fn empty_vector(&self) -> Ldd {
        self.sylvan.empty_vector()
    }

    fn singleton(&self, vector: &[Value]) -> Result<Ldd, MercError> {
        Ok(self.sylvan.singleton(vector))
    }

    fn union(&self, a: &Ldd, b: &Ldd) -> Result<Ldd, MercError> {
        Ok(a.union(b))
    }

    fn intersection(&self, a: &Ldd, b: &Ldd) -> Result<Ldd, MercError> {
        Ok(a.intersection(b))
    }

    fn difference(&self, a: &Ldd, b: &Ldd) -> Result<Ldd, MercError> {
        Ok(a.difference(b))
    }

    fn projection_meta(&self, keep: &[usize]) -> Result<Ldd, MercError> {
        Ok(self.sylvan.projection_meta(keep))
    }

    fn project(&self, set: &Ldd, meta: &Ldd) -> Result<Ldd, MercError> {
        Ok(set.project(meta))
    }

    fn relation_meta(&self, read: &[usize], write: &[usize]) -> Result<BackendRelationMeta<Ldd>, MercError> {
        let (meta, read_positions, write_positions) = self.sylvan.relation_meta(read, write);
        Ok(BackendRelationMeta {
            meta,
            read_positions,
            write_positions,
        })
    }

    fn labeled_relation_meta(&self, read: &[usize], write: &[usize]) -> Result<BackendRelationMeta<Ldd>, MercError> {
        let (meta, read_positions, write_positions) = self.sylvan.labeled_relation_meta(read, write);
        Ok(BackendRelationMeta {
            meta,
            read_positions,
            write_positions,
        })
    }

    fn relational_successors(&self, set: &Ldd, relation: &Ldd, meta: &Ldd) -> Result<Ldd, MercError> {
        Ok(set.relational_successors(relation, meta))
    }

    fn relational_predecessors(&self, set: &Ldd, relation: &Ldd, meta: &Ldd, universe: &Ldd) -> Result<Ldd, MercError> {
        Ok(set.relational_predecessors(relation, meta, universe))
    }

    fn num_workers(&self) -> usize {
        self.sylvan.workers().max(1)
    }

    fn on_each_worker(&self, f: &(dyn Fn() + Sync)) {
        self.sylvan.on_each_worker(f);
    }

    fn parallel_any(
        &self,
        count: usize,
        map: &(dyn Fn(usize) -> Result<bool, MercError> + Sync),
    ) -> Result<bool, MercError> {
        // The range is split over the Lace workers. Every `map(i)` is evaluated, since the callers use
        // it for its side effects (learning transitions); only after an error the rest is skipped.
        let found = AtomicBool::new(false);
        let failed = AtomicBool::new(false);
        let error: Mutex<Option<MercError>> = Mutex::new(None);
        self.sylvan.parallel_for(count, &|i| {
            if failed.load(Ordering::Relaxed) {
                return;
            }
            match map(i) {
                Ok(true) => found.store(true, Ordering::Relaxed),
                Ok(false) => {}
                Err(e) => {
                    error.lock().unwrap().get_or_insert(e);
                    failed.store(true, Ordering::Relaxed);
                }
            }
        });
        match error.into_inner().unwrap() {
            Some(e) => Err(e),
            None => Ok(found.load(Ordering::Relaxed)),
        }
    }

    fn parallel_union(
        &self,
        count: usize,
        map: &(dyn Fn(usize) -> Result<Ldd, MercError> + Sync),
    ) -> Result<Ldd, MercError> {
        // A parallel tree of unions, as `parallel_groups` of mCRL2 computes it.
        let failed = AtomicBool::new(false);
        let error: Mutex<Option<MercError>> = Mutex::new(None);
        let result = self.sylvan.parallel_union(count, &|i| {
            if failed.load(Ordering::Relaxed) {
                return self.sylvan.empty_set();
            }
            map(i).unwrap_or_else(|e| {
                error.lock().unwrap().get_or_insert(e);
                failed.store(true, Ordering::Relaxed);
                self.sylvan.empty_set()
            })
        });
        match error.into_inner().unwrap() {
            Some(e) => Err(e),
            None => Ok(result),
        }
    }

    fn is_empty(&self, set: &Ldd) -> bool {
        set.is_empty()
    }

    fn len(&self, set: &Ldd) -> f64 {
        set.len()
    }

    fn node(&self, set: &Ldd) -> Option<(Value, Ldd, Ldd)> {
        set.node()
    }

    fn make_node(&self, _level: usize, value: Value, down: &Ldd, right: &Ldd) -> Result<Ldd, MercError> {
        Ok(self.sylvan.make_node(value, down, right))
    }

    fn for_each_vector(&self, set: &Ldd, callback: &mut dyn FnMut(&[Value])) {
        // Sylvan can enumerate directly, which avoids referencing every node on the way.
        set.for_each_vector(callback);
    }
}

impl LddBackend for SylvanBackend {
    type LenCache = ();

    fn with_ops<R: Send>(&self, f: impl FnOnce(&dyn LddOps<Ldd = Ldd>) -> R + Send) -> R {
        // One entry into Lace for all the operations of `f`, which are then direct calls on a worker.
        self.sylvan.enter(|| f(self))
    }

    fn len_cached(&self, set: &Ldd, _cache: &mut ()) -> SatCount {
        // Sylvan counts in a double, which is exact up to 2^53.
        let count = set.len();
        if count < (1u64 << 53) as f64 {
            SatCount::Exact(count as u128)
        } else {
            SatCount::Approximate(count)
        }
    }

    fn scope<R: Send>(&self, f: impl FnOnce() -> R + Send) -> R {
        self.sylvan.enter(f)
    }
}
