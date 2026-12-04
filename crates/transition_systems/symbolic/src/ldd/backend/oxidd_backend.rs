use oxidd::HasWorkers;
use oxidd::LevelNo;
use oxidd::Manager;
use oxidd::ManagerRef;
use oxidd::WorkerPool;
use oxidd::ldd::LDDFunction;
use oxidd::ldd::LDDManagerRef;
use oxidd::ldd::RelationMeta;
use oxidd::util::SatCountCache;
use oxidd_core::util::num::F64;
use rustc_hash::FxBuildHasher;
use std::sync::atomic::AtomicU32;
use std::sync::atomic::Ordering;

use merc_utilities::MercError;

use crate::LddLenCache;
use crate::SatCount;
use crate::ldd_len;
use crate::parallel_map_reduce;

use super::BackendRelationMeta;
use super::LddBackend;
use super::SaturationEvent;
use super::Value;

/// Reserves the levels that vectors of length `levels` need. OxiDD stores the nodes per level and only has the
/// levels that were added, whereas Sylvan has no notion of levels, so levels are reserved as vectors get longer.
///
/// Exclusive access to the manager is only taken when levels are missing: inside an operation such as
/// saturation, which holds the manager shared, that would never finish. The levels of an exploration are
/// reserved before it starts.
fn reserve_levels(manager: &LDDManagerRef, levels: usize) {
    if (manager.with_manager_shared(|m| m.num_levels()) as usize) < levels {
        manager.with_manager_exclusive(|m| m.add_vars((levels as LevelNo).saturating_sub(m.num_levels())));
    }
}

impl LddBackend for LDDManagerRef {
    type Ldd = LDDFunction;
    type LenCache = LddLenCache;

    fn empty_set(&self) -> LDDFunction {
        self.with_manager_shared(|m| LDDFunction::empty_set(m))
    }

    fn empty_vector(&self) -> LDDFunction {
        self.with_manager_shared(|m| LDDFunction::empty_vector(m))
    }

    fn singleton(&self, vector: &[Value]) -> Result<LDDFunction, MercError> {
        reserve_levels(self, vector.len());
        Ok(self.with_manager_shared(|m| LDDFunction::singleton(m, vector))?)
    }

    fn union(&self, a: &LDDFunction, b: &LDDFunction) -> Result<LDDFunction, MercError> {
        Ok(a.union(b)?)
    }

    fn intersection(&self, a: &LDDFunction, b: &LDDFunction) -> Result<LDDFunction, MercError> {
        Ok(a.intsec(b)?)
    }

    fn difference(&self, a: &LDDFunction, b: &LDDFunction) -> Result<LDDFunction, MercError> {
        Ok(a.diff(b)?)
    }

    fn projection_meta(&self, keep: &[usize]) -> Result<LDDFunction, MercError> {
        reserve_levels(self, keep.iter().max().map_or(0, |max| max + 1));
        let keep: Vec<_> = keep.iter().map(|i| *i as LevelNo).collect();
        Ok(self.with_manager_shared(|m| LDDFunction::projection_meta(m, &keep))?)
    }

    fn project(&self, set: &LDDFunction, meta: &LDDFunction) -> Result<LDDFunction, MercError> {
        Ok(set.project(meta)?)
    }

    fn relation_meta(&self, read: &[usize], write: &[usize]) -> Result<BackendRelationMeta<LDDFunction>, MercError> {
        // A parameter that is both read and written takes two levels in the relation.
        reserve_levels(self, 2 * read.iter().chain(write).max().map_or(0, |max| max + 1));
        let read: Vec<_> = read.iter().map(|i| *i as LevelNo).collect();
        let write: Vec<_> = write.iter().map(|i| *i as LevelNo).collect();

        let RelationMeta {
            meta,
            read_positions,
            write_positions,
        } = self.with_manager_shared(|m| LDDFunction::relation_meta(m, &read, &write))?;

        Ok(BackendRelationMeta {
            meta,
            read_positions: read_positions.into_iter().map(|i| i as usize).collect(),
            write_positions: write_positions.into_iter().map(|i| i as usize).collect(),
        })
    }

    fn relational_successors(
        &self,
        set: &LDDFunction,
        relation: &LDDFunction,
        meta: &LDDFunction,
    ) -> Result<LDDFunction, MercError> {
        Ok(set.relational_successors(relation, meta)?)
    }

    fn relational_predecessors(
        &self,
        set: &LDDFunction,
        relation: &LDDFunction,
        meta: &LDDFunction,
        universe: &LDDFunction,
    ) -> Result<LDDFunction, MercError> {
        Ok(set.relational_predecessors(relation, meta, universe)?)
    }

    fn is_empty(&self, set: &LDDFunction) -> bool {
        set.is_empty()
    }

    fn len(&self, set: &LDDFunction) -> f64 {
        set.len::<F64, FxBuildHasher>(&mut SatCountCache::default()).0
    }

    fn node(&self, set: &LDDFunction) -> Option<(Value, LDDFunction, LDDFunction)> {
        set.node()
    }

    fn len_cached(&self, set: &LDDFunction, cache: &mut LddLenCache) -> SatCount {
        ldd_len(set, cache)
    }

    fn log_statistics(&self) {
        #[cfg(feature = "metrics")]
        {
            let nodes = self.with_manager_shared(|m| m.num_inner_nodes());
            log::info!("manager has {} inner node(s)", merc_io::LargeFormatter(nodes));
            oxidd::ldd::print_stats();
        }
    }

    fn parallel_map_reduce<T: Send>(
        &self,
        count: usize,
        map: &(dyn Fn(usize) -> Result<T, MercError> + Sync),
        reduce: &(dyn Fn(T, T) -> Result<T, MercError> + Sync),
    ) -> Result<T, MercError> {
        let workers = self.workers();
        workers.install(|| parallel_map_reduce(workers, 0..count, &|i| map(i), &|a, b| reduce(a, b)))
    }

    fn supports_saturation(&self) -> bool {
        true
    }

    fn saturate(
        &self,
        set: &LDDFunction,
        events: &[SaturationEvent<LDDFunction>],
        relation: &(dyn Fn(usize, &LDDFunction) -> Result<LDDFunction, MercError> + Sync),
        progress: Option<&(dyn Fn(&LDDFunction) + Sync)>,
    ) -> Result<LDDFunction, MercError> {
        let events: Vec<_> = events
            .iter()
            .map(|event| oxidd::ldd::SaturationEvent::new(&event.meta, event.top as LevelNo))
            .collect();
        let epoch = NEXT_EPOCH.fetch_add(1, Ordering::Relaxed);

        match progress {
            Some(progress) => set.saturate_with_progress(
                &events,
                epoch,
                |_, event, node| relation(event, node),
                0,
                |_, _, node| progress(node),
            ),
            None => set.saturate(&events, epoch, |_, event, node| relation(event, node)),
        }
    }
}

/// The epoch of the next saturation call. The results of a call are memoized under its epoch and
/// depend on the relations, so every call gets a new one; the counter is shared by the whole process,
/// so that explorations sharing a manager (with different relations) never share an epoch either.
static NEXT_EPOCH: AtomicU32 = AtomicU32::new(0);
