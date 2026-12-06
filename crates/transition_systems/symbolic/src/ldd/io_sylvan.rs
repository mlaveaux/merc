use std::fmt;
use std::io::Read;

use crate::LddBackend;
use crate::LddOps;
use crate::OxiddBackend;
use crate::RawLddTable;
use crate::SymbolicLPS;
use crate::TransitionGroup;
use crate::Value;
use log::info;
use merc_utilities::MercError;

/// Returns the (initial state, transitions) read from the file in Sylvan's format.
pub fn read_sylvan<B: LddBackend, R: Read>(manager: &B, stream: &mut R) -> Result<SylvanLts<B>, MercError> {
    info!("Reading symbolic LTS in Sylvan format...");
    let mut reader = SylvanReader::new();

    let vector_length = read_u32(stream)?;

    // The relations and their meta-LDDs are the longest vectors: a read and a write value per position.
    manager.reserve_levels(2 * vector_length as usize);

    let _unused = read_u32(stream)?; // This is called 'k' in Sylvan's ldd2bdd.c, but unused.
    let initial_state = reader.read_ldd(manager, stream)?;
    let num_transitions: usize = read_u32(stream)? as usize;
    let mut groups: Vec<SylvanTransitionGroup<B>> = Vec::new();

    // Read all the transition groups.
    for _ in 0..num_transitions {
        let (read_proj, write_proj) = read_projection(stream)?;

        let positions = |indices: &[Value]| indices.iter().map(|i| *i as usize).collect::<Vec<_>>();
        let meta = manager
            .relation_meta(&positions(&read_proj), &positions(&write_proj))?
            .meta;
        groups.push(SylvanTransitionGroup::new(
            manager.empty_set(),
            meta,
            read_proj,
            write_proj,
        ));
    }

    for transition in groups.iter_mut().take(num_transitions) {
        transition.relation = reader.read_ldd(manager, stream)?;
    }

    Ok(SylvanLts::new(initial_state, groups))
}

/// Reads the read and write projections from the given stream.
pub fn read_projection<R: Read>(file: &mut R) -> Result<(Vec<Value>, Vec<Value>), MercError> {
    let num_read = read_u32(file)?;
    let num_write = read_u32(file)?;

    // Read num_read integers for the read parameters.
    let mut read_proj: Vec<Value> = Vec::new();
    for _ in 0..num_read {
        let value = read_u32(file)?;
        read_proj.push(value as Value);
    }

    // Read num_write integers for the write parameters.
    let mut write_proj: Vec<Value> = Vec::new();
    for _ in 0..num_write {
        let value = read_u32(file)?;
        write_proj.push(value as Value);
    }

    Ok((read_proj, write_proj))
}

/// A symbolic labelled transition system read from a Sylvan file.
pub struct SylvanLts<B: LddBackend = OxiddBackend> {
    initial_state: B::Ldd,
    transition_groups: Vec<SylvanTransitionGroup<B>>,
}

impl<B: LddBackend> SylvanLts<B> {
    /// Creates a new Sylvan LTS.
    pub fn new(initial_state: B::Ldd, transition_groups: Vec<SylvanTransitionGroup<B>>) -> Self {
        Self {
            initial_state,
            transition_groups,
        }
    }
}

impl<B: LddBackend> SymbolicLPS for SylvanLts<B> {
    type Backend = B;
    type Group = SylvanTransitionGroup<B>;
    type Learner<'a>
        = crate::NoLearner
    where
        Self: 'a;

    fn initial_state(&self) -> &B::Ldd {
        &self.initial_state
    }

    fn transition_groups(&self) -> &[Self::Group] {
        &self.transition_groups
    }

    fn group_learner<'a>(&'a self, _storage: &'a B) -> Option<crate::NoLearner> {
        None
    }
}

/// A transition group read from a Sylvan file.
pub struct SylvanTransitionGroup<B: LddBackend = OxiddBackend> {
    relation: B::Ldd,
    meta: B::Ldd,
    read_proj: Vec<u32>,
    write_proj: Vec<u32>,
}

impl<B: LddBackend> SylvanTransitionGroup<B> {
    /// Creates a new Sylvan transition group.
    pub fn new(relation: B::Ldd, meta: B::Ldd, read_proj: Vec<u32>, write_proj: Vec<u32>) -> Self {
        Self {
            relation,
            meta,
            read_proj,
            write_proj,
        }
    }
}

impl<B: LddBackend> TransitionGroup<B> for SylvanTransitionGroup<B> {
    fn relation(&self) -> &B::Ldd {
        &self.relation
    }

    fn read_indices(&self) -> &[u32] {
        &self.read_proj
    }

    fn write_indices(&self) -> &[u32] {
        &self.write_proj
    }

    fn action_label_index(&self) -> Option<usize> {
        None
    }

    fn meta(&self) -> &B::Ldd {
        &self.meta
    }
}

impl<B: LddBackend> fmt::Debug for SylvanTransitionGroup<B> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SylvanTransitionGroup")
            .field("read_proj", &self.read_proj)
            .field("write_proj", &self.write_proj)
            .finish()
    }
}

/// A reader for LDDs in the Sylvan .ldd format.
pub struct SylvanReader<L> {
    /// Assigns nodes to every index, where Sylvan also uses 0 and 1 for the terminals.
    nodes: RawLddTable<L>,
}

impl<L: Clone + Eq + std::hash::Hash> SylvanReader<L> {
    pub fn new() -> Self {
        Self {
            nodes: RawLddTable::new(),
        }
    }

    /// Returns an LDD read from the given stream in the Sylvan format.
    pub fn read_ldd<O: LddOps<Ldd = L> + ?Sized, R: Read>(
        &mut self,
        manager: &O,
        stream: &mut R,
    ) -> Result<L, MercError> {
        let count = read_u64(stream)?;

        for _ in 0..count {
            // Read a single MDD node. It has the following structure: u64 | u64
            // RmRR RRRR RRRR VVVV | VVVV DcDD DDDD DDDD (little endian)
            // Every character is 4 bits, V = value, D = down, R = right, m = marked, c = copy.
            let a = read_u64(stream)?;
            let b = read_u64(stream)?;
            let right = (a & 0x0000ffffffffffff) >> 1;
            let down = b >> 17;

            let mut bytes: [u8; 4] = Default::default();
            bytes[0..2].copy_from_slice(&a.to_le_bytes()[6..8]);
            bytes[2..4].copy_from_slice(&b.to_le_bytes()[0..2]);
            let value = u32::from_le_bytes(bytes);

            let copy = right & 0x10000;
            if copy != 0 {
                return Err("Sylvan copy nodes are not supported".into());
            }

            // The level of a node is only known once it is used by an output LDD.
            self.nodes.push(value as Value, down as usize, right as usize)?;
        }

        let result = read_u64(stream)?;
        self.nodes.build(manager, result as usize)
    }
}

impl<L: Clone + Eq + std::hash::Hash> Default for SylvanReader<L> {
    fn default() -> Self {
        Self::new()
    }
}

/// Returns a single u32 read from the given stream.
pub fn read_u32<R: Read>(stream: &mut R) -> Result<u32, MercError> {
    let mut buffer: [u8; 4] = Default::default();
    stream.read_exact(&mut buffer)?;

    Ok(u32::from_le_bytes(buffer))
}

/// Returns a single u64 read from the given stream.
pub fn read_u64<R: Read>(stream: &mut R) -> Result<u64, MercError> {
    let mut buffer: [u8; 8] = Default::default();
    stream.read_exact(&mut buffer)?;

    Ok(u64::from_le_bytes(buffer))
}

#[cfg(test)]
mod test {
    use merc_utilities::Timing;

    use crate::LddBackend;
    use crate::reachability;
    use crate::test_backends::backend_tests;

    use super::read_sylvan;

    backend_tests!(test_load_anderson_4 => check_load_anderson_4);

    fn check_load_anderson_4<B: LddBackend>(backend: &B) {
        let bytes = include_bytes!("../../../../../examples/ldd/anderson.4.ldd");
        let lts = read_sylvan(backend, &mut &bytes[..]).expect("Loading should work correctly");
        reachability(backend, &lts, &Timing::new()).expect("Reachability should work correctly");
    }

    #[test]
    #[cfg_attr(miri, ignore)] // Miri is too slow
    #[cfg_attr(windows, ignore)] // collision.4.ldd's reachability recursion overflows Windows' smaller default stack
    #[cfg(not(debug_assertions))]
    fn test_load_collision_4() {
        use crate::LDD_CACHE_CAPACITY;
        use crate::LDD_NODE_CAPACITY;

        let ldd_manager = oxidd::ldd::new_manager(LDD_NODE_CAPACITY * 20, LDD_CACHE_CAPACITY * 20, 1);
        let bytes = include_bytes!("../../../../../examples/ldd/collision.4.ldd");
        let lts = read_sylvan(&ldd_manager, &mut &bytes[..]).expect("Loading should work correctly");
        reachability(&ldd_manager, &lts, &Timing::new()).expect("Reachability should work correctly");
    }
}
