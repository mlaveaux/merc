use std::sync::atomic::AtomicU32;
use std::sync::atomic::Ordering;

use oxidd::Function;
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
use oxidd_rules_ldd::LDDTerminal;
use rustc_hash::FxBuildHasher;

use merc_utilities::MercError;

use crate::LddLenCache;
use crate::SatCount;
use crate::ldd::LddManager;
use crate::ldd_len;
use crate::node_of;
use crate::parallel_map_reduce;
use crate::relevel;

use super::BackendRelationMeta;
use super::LddBackend;
use super::LddOps;
use super::ProgressCallback;
use super::RelationCallback;
use super::SaturationEvent;
use super::Value;

/// The epoch of the next saturation call. The results of a call are memoized under its epoch and
/// depend on the relations, so every call gets a new one; the counter is shared by the whole process,
/// so that explorations sharing a manager (with different relations) never share an epoch either.
static NEXT_EPOCH: AtomicU32 = AtomicU32::new(0);

/// Converts positions to OxiDD levels.
fn levels(positions: &[usize]) -> Vec<LevelNo> {
    positions.iter().map(|i| *i as LevelNo).collect()
}

fn into_usize(positions: Vec<LevelNo>) -> Vec<usize> {
    positions.into_iter().map(|i| i as usize).collect()
}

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

fn check_levels(manager: &LddManager<'_>, needed: usize) -> Result<(), MercError> {
    if (manager.num_levels() as usize) < needed {
        return Err(format!(
            "the manager has {} levels, but {needed} are needed: call LddBackend::reserve_levels before with_ops",
            manager.num_levels()
        )
        .into());
    }
    Ok(())
}

/// The operations with the manager acquired once, using the `_edge` operations of OxiDD that do not lock
/// the manager again. See [`LddBackend::with_ops`].
struct OxiddOps<'a, 'id: 'a> {
    manager: &'a LddManager<'id>,
    backend: &'a LDDManagerRef,
}

impl LddOps for OxiddOps<'_, '_> {
    type Ldd = LDDFunction;

    fn empty_set(&self) -> LDDFunction {
        LDDFunction::empty_set(self.manager)
    }

    fn empty_vector(&self) -> LDDFunction {
        LDDFunction::empty_vector(self.manager)
    }

    fn singleton(&self, vector: &[Value]) -> Result<LDDFunction, MercError> {
        check_levels(self.manager, vector.len())?;
        Ok(LDDFunction::singleton(self.manager, vector)?)
    }

    fn num_workers(&self) -> usize {
        self.backend.workers().current_num_threads()
    }

    fn union_cube(&self, set: &LDDFunction, cube: &[Value]) -> Result<LDDFunction, MercError> {
        check_levels(self.manager, cube.len())?;
        Ok(set.union_cube(cube)?)
    }

    fn on_each_worker(&self, f: &(dyn Fn() + Sync)) {
        self.backend.workers().broadcast(|_| f());
    }

    fn union(&self, a: &LDDFunction, b: &LDDFunction) -> Result<LDDFunction, MercError> {
        let m = self.manager;
        Ok(LDDFunction::union_edge(m, 0, a.as_edge(m), b.as_edge(m))?)
    }

    fn intersection(&self, a: &LDDFunction, b: &LDDFunction) -> Result<LDDFunction, MercError> {
        let m = self.manager;
        Ok(LDDFunction::intsec_edge(m, 0, a.as_edge(m), b.as_edge(m))?)
    }

    fn difference(&self, a: &LDDFunction, b: &LDDFunction) -> Result<LDDFunction, MercError> {
        let m = self.manager;
        Ok(LDDFunction::diff_edge(m, 0, a.as_edge(m), b.as_edge(m))?)
    }

    fn projection_meta(&self, keep: &[usize]) -> Result<LDDFunction, MercError> {
        check_levels(self.manager, keep.iter().max().map_or(0, |max| max + 1))?;
        Ok(LDDFunction::projection_meta(self.manager, &levels(keep))?)
    }

    fn project(&self, set: &LDDFunction, meta: &LDDFunction) -> Result<LDDFunction, MercError> {
        let m = self.manager;
        Ok(LDDFunction::project_edge(m, set.as_edge(m), meta.as_edge(m))?)
    }

    fn relation_meta(&self, read: &[usize], write: &[usize]) -> Result<BackendRelationMeta<LDDFunction>, MercError> {
        check_levels(self.manager, read.iter().chain(write).max().map_or(0, |max| max + 1))?;
        let RelationMeta {
            meta,
            read_positions,
            write_positions,
        } = LDDFunction::relation_meta(self.manager, &levels(read), &levels(write))?;

        Ok(BackendRelationMeta {
            meta,
            read_positions: into_usize(read_positions),
            write_positions: into_usize(write_positions),
        })
    }

    fn relational_successors(
        &self,
        set: &LDDFunction,
        relation: &LDDFunction,
        meta: &LDDFunction,
    ) -> Result<LDDFunction, MercError> {
        let m = self.manager;
        Ok(LDDFunction::relational_successors_edge(
            m,
            0,
            set.as_edge(m),
            relation.as_edge(m),
            meta.as_edge(m),
        )?)
    }

    fn relational_predecessors(
        &self,
        set: &LDDFunction,
        relation: &LDDFunction,
        meta: &LDDFunction,
        universe: &LDDFunction,
    ) -> Result<LDDFunction, MercError> {
        let m = self.manager;
        Ok(LDDFunction::relational_predecessors_edge(
            m,
            0,
            set.as_edge(m),
            relation.as_edge(m),
            meta.as_edge(m),
            universe.as_edge(m),
        )?)
    }

    fn is_empty(&self, set: &LDDFunction) -> bool {
        let m = self.manager;
        m.get_node(set.as_edge(m)).is_terminal(&LDDTerminal::Empty)
    }

    fn len(&self, set: &LDDFunction) -> f64 {
        set.len::<F64, FxBuildHasher>(&mut SatCountCache::default()).0
    }

    fn node(&self, set: &LDDFunction) -> Option<(Value, LDDFunction, LDDFunction)> {
        node_of(self.manager, set)
    }

    fn make_node(
        &self,
        level: usize,
        value: Value,
        down: &LDDFunction,
        right: &LDDFunction,
    ) -> Result<LDDFunction, MercError> {
        // OxiDD's `make_node` does not apply the reduction rule.
        if self.is_empty(down) {
            return Ok(right.clone());
        }
        check_levels(self.manager, level + 1)?;
        Ok(LDDFunction::make_node(
            self.manager,
            level as LevelNo,
            value,
            down,
            right,
        )?)
    }

    fn relevel(&self, set: &LDDFunction, level: usize) -> Result<LDDFunction, MercError> {
        check_levels(self.manager, level + self.height(set))?;
        Ok(relevel(self.manager, set, level as LevelNo)?)
    }

    fn parallel_any(
        &self,
        count: usize,
        map: &(dyn Fn(usize) -> Result<bool, MercError> + Sync),
    ) -> Result<bool, MercError> {
        let workers = self.backend.workers();
        workers.install(|| parallel_map_reduce(workers, 0..count, &|i| map(i), &|a, b| Ok(a || b)))
    }

    fn parallel_union(
        &self,
        count: usize,
        map: &(dyn Fn(usize) -> Result<LDDFunction, MercError> + Sync),
    ) -> Result<LDDFunction, MercError> {
        let workers = self.backend.workers();
        workers.install(|| parallel_map_reduce(workers, 0..count, &|i| map(i), &|a, b| self.union(&a, &b)))
    }

    fn supports_saturation(&self) -> bool {
        true
    }

    fn saturate(
        &self,
        set: &LDDFunction,
        events: &[SaturationEvent<LDDFunction>],
        relation: &RelationCallback<'_, LDDFunction>,
        progress: Option<&ProgressCallback<'_, LDDFunction>>,
    ) -> Result<LDDFunction, MercError> {
        let events: Vec<_> = events
            .iter()
            .map(|event| oxidd::ldd::SaturationEvent::new(&event.meta, event.top as LevelNo))
            .collect();
        let epoch = NEXT_EPOCH.fetch_add(1, Ordering::Relaxed);

        let report = progress.map(|progress| move |_level: LevelNo, node: &LDDFunction| progress(node));
        LDDFunction::saturate_edge(
            self.manager,
            0,
            set,
            &events,
            epoch,
            |_, event, node| relation(event, node),
            report
                .as_ref()
                .map(|report| (0, report as &(dyn Fn(LevelNo, &LDDFunction) + Sync))),
        )
    }
}

/// The backend itself: every operation acquires the manager, which is what code that does not apply many
/// operations wants. Algorithms use [`LddBackend::with_ops`].
impl LddOps for LDDManagerRef {
    type Ldd = LDDFunction;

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

    fn num_workers(&self) -> usize {
        self.workers().current_num_threads()
    }

    fn union_cube(&self, set: &LDDFunction, cube: &[Value]) -> Result<LDDFunction, MercError> {
        reserve_levels(self, cube.len());
        Ok(set.union_cube(cube)?)
    }

    fn on_each_worker(&self, f: &(dyn Fn() + Sync)) {
        self.workers().broadcast(|_| f());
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
        Ok(self.with_manager_shared(|m| LDDFunction::projection_meta(m, &levels(keep)))?)
    }

    fn project(&self, set: &LDDFunction, meta: &LDDFunction) -> Result<LDDFunction, MercError> {
        Ok(set.project(meta)?)
    }

    fn relation_meta(&self, read: &[usize], write: &[usize]) -> Result<BackendRelationMeta<LDDFunction>, MercError> {
        // A parameter that is both read and written takes two levels in the relation.
        reserve_levels(self, 2 * read.iter().chain(write).max().map_or(0, |max| max + 1));
        let RelationMeta {
            meta,
            read_positions,
            write_positions,
        } = self.with_manager_shared(|m| LDDFunction::relation_meta(m, &levels(read), &levels(write)))?;

        Ok(BackendRelationMeta {
            meta,
            read_positions: into_usize(read_positions),
            write_positions: into_usize(write_positions),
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

    fn node_count(&self, set: &LDDFunction) -> usize {
        set.node_count()
    }

    fn node(&self, set: &LDDFunction) -> Option<(Value, LDDFunction, LDDFunction)> {
        set.node()
    }

    fn make_node(
        &self,
        level: usize,
        value: Value,
        down: &LDDFunction,
        right: &LDDFunction,
    ) -> Result<LDDFunction, MercError> {
        reserve_levels(self, level + 1);
        self.with_ops(|ops| ops.make_node(level, value, down, right))
    }

    fn relevel(&self, set: &LDDFunction, level: usize) -> Result<LDDFunction, MercError> {
        reserve_levels(self, level + self.height(set));
        self.with_ops(|ops| ops.relevel(set, level))
    }

    // Saturation and the parallel helpers hold the manager for their whole duration anyway.
    fn parallel_any(
        &self,
        count: usize,
        map: &(dyn Fn(usize) -> Result<bool, MercError> + Sync),
    ) -> Result<bool, MercError> {
        self.with_ops(|ops| ops.parallel_any(count, map))
    }

    fn parallel_union(
        &self,
        count: usize,
        map: &(dyn Fn(usize) -> Result<LDDFunction, MercError> + Sync),
    ) -> Result<LDDFunction, MercError> {
        self.with_ops(|ops| ops.parallel_union(count, map))
    }

    fn supports_saturation(&self) -> bool {
        true
    }

    fn saturate(
        &self,
        set: &LDDFunction,
        events: &[SaturationEvent<LDDFunction>],
        relation: &RelationCallback<'_, LDDFunction>,
        progress: Option<&ProgressCallback<'_, LDDFunction>>,
    ) -> Result<LDDFunction, MercError> {
        self.with_ops(|ops| ops.saturate(set, events, relation, progress))
    }
}

impl LddBackend for LDDManagerRef {
    type LenCache = LddLenCache;

    fn len_cached(&self, set: &LDDFunction, cache: &mut LddLenCache) -> SatCount {
        ldd_len(set, cache)
    }

    fn reserve_levels(&self, levels: usize) {
        reserve_levels(self, levels);
    }

    fn with_ops<R: Send>(&self, f: impl FnOnce(&dyn LddOps<Ldd = LDDFunction>) -> R + Send) -> R {
        self.with_manager_shared(|manager| f(&OxiddOps { manager, backend: self }))
    }

    fn log_statistics(&self) {
        #[cfg(feature = "metrics")]
        {
            let nodes = self.with_manager_shared(|m| m.num_inner_nodes());
            log::info!("manager has {} inner node(s)", merc_io::LargeFormatter(nodes));
            oxidd::ldd::print_stats();
        }
    }
}
