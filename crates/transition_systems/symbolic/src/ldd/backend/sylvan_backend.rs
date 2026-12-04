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
/// Sylvan keeps one global node table, so every [`SylvanBackend`] in a process shares the sets.
#[derive(Clone, Copy, Debug)]
pub struct SylvanBackend {
    sylvan: Sylvan,
}

impl SylvanBackend {
    /// Starts Sylvan with the given configuration, unless it is already running, in which case the
    /// configuration is ignored.
    pub fn new(config: &SylvanConfig) -> Self {
        Self {
            sylvan: Sylvan::initialise(config),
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

    fn relational_successors(&self, set: &Ldd, relation: &Ldd, meta: &Ldd) -> Result<Ldd, MercError> {
        Ok(set.relational_successors(relation, meta))
    }

    fn relational_predecessors(&self, set: &Ldd, relation: &Ldd, meta: &Ldd, universe: &Ldd) -> Result<Ldd, MercError> {
        Ok(set.relational_predecessors(relation, meta, universe))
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

    fn for_each_vector(&self, set: &Ldd, callback: &mut dyn FnMut(&[Value])) {
        // Sylvan can enumerate directly, which avoids referencing every node on the way.
        set.for_each_vector(callback);
    }
}

impl LddBackend for SylvanBackend {
    type LenCache = ();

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
