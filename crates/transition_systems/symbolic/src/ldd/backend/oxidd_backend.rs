use oxidd::LevelNo;
use oxidd::Manager;
use oxidd::ManagerRef;
use oxidd::ldd::LDDFunction;
use oxidd::ldd::LDDManagerRef;
use oxidd::ldd::RelationMeta;
use oxidd::util::SatCountCache;
use oxidd_core::util::num::F64;
use rustc_hash::FxBuildHasher;

use merc_utilities::MercError;

use super::BackendRelationMeta;
use super::LddBackend;
use super::Value;

/// The [`LddBackend`] that uses the OxiDD library.
#[derive(Clone)]
pub struct OxiddBackend {
    manager: LDDManagerRef,
}

impl OxiddBackend {
    /// Creates a backend that uses the given manager.
    pub fn new(manager: LDDManagerRef) -> Self {
        Self { manager }
    }

    /// OxiDD stores the nodes per level and only has the levels that were added, whereas Sylvan has no
    /// notion of levels, so levels are reserved as vectors get longer.
    fn reserve_levels(&self, levels: usize) {
        self.manager
            .with_manager_exclusive(|m| m.add_vars((levels as LevelNo).saturating_sub(m.num_levels())));
    }

    /// Returns the underlying manager, for the algorithms that are not yet backend independent.
    pub fn manager(&self) -> &LDDManagerRef {
        &self.manager
    }
}

impl LddBackend for OxiddBackend {
    type Ldd = LDDFunction;

    fn empty_set(&self) -> LDDFunction {
        self.manager.with_manager_shared(|m| LDDFunction::empty_set(m))
    }

    fn empty_vector(&self) -> LDDFunction {
        self.manager.with_manager_shared(|m| LDDFunction::empty_vector(m))
    }

    fn singleton(&self, vector: &[Value]) -> Result<LDDFunction, MercError> {
        self.reserve_levels(vector.len());
        Ok(self
            .manager
            .with_manager_shared(|m| LDDFunction::singleton(m, vector))?)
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
        self.reserve_levels(keep.iter().max().map_or(0, |max| max + 1));
        let keep: Vec<_> = keep.iter().map(|i| *i as LevelNo).collect();
        Ok(self
            .manager
            .with_manager_shared(|m| LDDFunction::projection_meta(m, &keep))?)
    }

    fn project(&self, set: &LDDFunction, meta: &LDDFunction) -> Result<LDDFunction, MercError> {
        Ok(set.project(meta)?)
    }

    fn relation_meta(&self, read: &[usize], write: &[usize]) -> Result<BackendRelationMeta<LDDFunction>, MercError> {
        // A parameter that is both read and written takes two levels in the relation.
        self.reserve_levels(2 * read.iter().chain(write).max().map_or(0, |max| max + 1));
        let read: Vec<_> = read.iter().map(|i| *i as LevelNo).collect();
        let write: Vec<_> = write.iter().map(|i| *i as LevelNo).collect();

        let RelationMeta {
            meta,
            read_positions,
            write_positions,
        } = self
            .manager
            .with_manager_shared(|m| LDDFunction::relation_meta(m, &read, &write))?;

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
}
