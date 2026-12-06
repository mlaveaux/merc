use std::collections::BTreeMap;
use std::fmt;
use std::io::Read;

use rustc_hash::FxHashMap;
use rustc_hash::FxHashSet;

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
///
/// Sylvan marks a write-only position of a transition that leaves the variable unchanged with a copy node.
/// Such a group is split into one group per set of copied positions, which does not write them. Copy nodes
/// in any other position mean "any value" or "the value read", which cannot be expressed without copy
/// nodes, so those files are rejected.
pub fn read_sylvan<B: LddBackend, R: Read>(manager: &B, stream: &mut R) -> Result<SylvanLts<B>, MercError> {
    info!("Reading symbolic LTS in Sylvan format...");
    let mut reader = SylvanReader::new();

    let vector_length = read_u32(stream)?;

    // The relations and their meta-LDDs are the longest vectors: a read and a write value per position.
    manager.reserve_levels(2 * vector_length as usize);

    let _unused = read_u32(stream)?; // This is called 'k' in Sylvan's ldd2bdd.c, but unused.
    let initial_state = reader.read_ldd(manager, stream)?;
    let num_transitions: usize = read_u32(stream)? as usize;

    let projections = (0..num_transitions)
        .map(|_| read_projection(stream))
        .collect::<Result<Vec<_>, _>>()?;

    let positions = |indices: &[Value]| indices.iter().map(|i| *i as usize).collect::<Vec<_>>();
    let mut groups: Vec<SylvanTransitionGroup<B>> = Vec::new();
    for (read_proj, write_proj) in projections {
        // The layers of a relation, see `relation_meta`: for every variable in increasing order its read
        // and then its write layer, when it has them.
        let mut variables: Vec<Value> = read_proj.iter().chain(&write_proj).copied().collect();
        variables.sort_unstable();
        variables.dedup();
        let mut layers = Vec::new();
        for variable in variables {
            let read = read_proj.contains(&variable);
            if read {
                layers.push(Layer::Read);
            }
            if write_proj.contains(&variable) {
                layers.push(if read { Layer::Write } else { Layer::WriteOnly(variable) });
            }
        }

        for (copied, relation) in reader.read_relation(manager, stream, &layers)? {
            let write_proj: Vec<Value> = write_proj
                .iter()
                .copied()
                .filter(|variable| !copied.contains(variable))
                .collect();
            let meta = manager
                .relation_meta(&positions(&read_proj), &positions(&write_proj))?
                .meta;
            groups.push(SylvanTransitionGroup::new(
                relation,
                meta,
                read_proj.clone(),
                write_proj,
            ));
        }
    }

    Ok(SylvanLts::new(initial_state, groups))
}

/// The kind of a layer of a relation.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Layer {
    /// Reads a variable.
    Read,
    /// Writes a variable that is also read.
    Write,
    /// Writes the given variable, which is not read.
    WriteOnly(Value),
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

/// The sets that copy-free LDDs split into, keyed by the sorted copied layers, see [SylvanReader::split].
type Split = BTreeMap<Vec<usize>, usize>;

/// A reader for LDDs in the Sylvan .ldd format.
pub struct SylvanReader<L> {
    /// Assigns nodes to every index, where Sylvan also uses 0 and 1 for the terminals. The value of a copy
    /// node is meaningless.
    nodes: RawLddTable<L>,

    /// The indices of the copy nodes.
    copies: FxHashSet<usize>,
}

impl<L: Clone + Eq + std::hash::Hash> SylvanReader<L> {
    pub fn new() -> Self {
        Self {
            nodes: RawLddTable::new(),
            copies: FxHashSet::default(),
        }
    }

    /// Returns an LDD read from the given stream in the Sylvan format, which must not contain copy nodes.
    pub fn read_ldd<O: LddOps<Ldd = L> + ?Sized, R: Read>(
        &mut self,
        manager: &O,
        stream: &mut R,
    ) -> Result<L, MercError> {
        let mut relations = self.read_relation(manager, stream, &[])?;
        Ok(match relations.pop() {
            Some((_, ldd)) => ldd,
            None => manager.empty_set(),
        })
    }

    /// Reads a relation with the given layers from the stream in the Sylvan format. Returns the relation
    /// split by the variables that its transitions copy, see [read_sylvan]: for every set of copied
    /// variables the transitions that copy exactly those, without the copied layers. The empty relation
    /// is returned as a single empty relation that copies nothing.
    pub fn read_relation<O: LddOps<Ldd = L> + ?Sized, R: Read>(
        &mut self,
        manager: &O,
        stream: &mut R,
        layers: &[Layer],
    ) -> Result<Vec<(Vec<Value>, L)>, MercError> {
        let root = self.read_nodes(stream)?;

        let mut out = RawLddTable::new();
        let split = self.split(root, 0, layers, &mut FxHashMap::default(), &mut out)?;
        if split.is_empty() {
            return Ok(vec![(Vec::new(), manager.empty_set())]);
        }

        split
            .into_iter()
            .map(|(copied, index)| {
                let variables = copied
                    .iter()
                    .map(|&layer| match layers[layer] {
                        Layer::WriteOnly(variable) => variable,
                        _ => unreachable!("only write-only layers are copied"),
                    })
                    .collect();
                Ok((variables, out.build(manager, index)?))
            })
            .collect()
    }

    /// Returns the LDD at `index`, residing at `layer`, split into copy-free LDDs in `out`: for every set of
    /// copied layers the index of the vectors whose paths copy exactly those layers, with those layers
    /// removed. Empty sets are left out.
    ///
    /// No unions are needed: in a chain, the copy node contributes only to sets that copy this layer and
    /// the other nodes only to sets that do not, and the latter keep the order of their values.
    fn split(
        &self,
        index: usize,
        layer: usize,
        layers: &[Layer],
        memo: &mut FxHashMap<(usize, usize), Split>,
        out: &mut RawLddTable<L>,
    ) -> Result<Split, MercError> {
        match index {
            0 => return Ok(Split::new()),
            1 => return Ok(Split::from([(Vec::new(), 1)])),
            _ => {}
        }
        if let Some(result) = memo.get(&(index, layer)) {
            return Ok(result.clone());
        }

        let mut result = Split::new();
        let mut chain = Vec::new();
        let mut current = index;
        while current >= 2 {
            let (value, down, right) = self.nodes.node(current);
            let below = self.split(down, layer + 1, layers, memo, out)?;
            if self.copies.contains(&current) {
                if !matches!(layers.get(layer), Some(Layer::WriteOnly(_))) {
                    return Err("Sylvan copy nodes are only supported in write-only positions of a relation".into());
                }
                for (copied, set) in below {
                    // The layers below are larger, so the result stays sorted.
                    result.insert([layer].into_iter().chain(copied).collect(), set);
                }
            } else {
                chain.push((value, below));
            }
            current = right;
        }

        let keys: FxHashSet<&Vec<usize>> = chain.iter().flat_map(|(_, below)| below.keys()).collect();
        for copied in keys {
            let mut right = 0;
            for (value, below) in chain.iter().rev() {
                if let Some(&down) = below.get(copied) {
                    let node = out.len();
                    out.push(*value, down, right)?;
                    right = node;
                }
            }
            result.insert(copied.clone(), right);
        }

        memo.insert((index, layer), result.clone());
        Ok(result)
    }

    /// Reads the nodes of an LDD from the stream, and returns the index of its root.
    fn read_nodes<R: Read>(&mut self, stream: &mut R) -> Result<usize, MercError> {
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

            if b & 0x10000 != 0 {
                self.copies.insert(self.nodes.len());
            }

            // The level of a node is only known once it is used by an output LDD.
            self.nodes.push(value as Value, down as usize, right as usize)?;
        }

        let root = read_u64(stream)? as usize;
        if root >= self.nodes.len() {
            return Err(format!("Read invalid ldd index {root}, length {}", self.nodes.len()).into());
        }
        Ok(root)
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

    use crate::SymbolicLPS;
    use crate::TransitionGroup;

    backend_tests!(
        test_load_anderson_4 => check_load_anderson_4,
        test_copy_nodes => check_copy_nodes,
        test_copy_nodes_outside_write_only => check_copy_nodes_outside_write_only,
    );

    /// Appends the Sylvan encoding of an LDD with the given `(value, down, right, copy)` nodes and root.
    fn push_ldd(bytes: &mut Vec<u8>, nodes: &[(u32, u64, u64, bool)], root: u64) {
        bytes.extend((nodes.len() as u64).to_le_bytes());
        for &(value, down, right, copy) in nodes {
            let a = ((value as u64 & 0xffff) << 48) | (right << 1);
            let b = (value as u64 >> 16) | ((copy as u64) << 16) | (down << 17);
            bytes.extend(a.to_le_bytes());
            bytes.extend(b.to_le_bytes());
        }
        bytes.extend(root.to_le_bytes());
    }

    /// A file over two variables with initial state `[1, 5]` and one group that reads variable 0 and
    /// writes variables 0 and 1, whose relation is given by `relation` (nodes from index 4) and its root.
    fn copy_file(relation: &[(u32, u64, u64, bool)], root: u64, write: &[u32]) -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend(2u32.to_le_bytes());
        bytes.extend(0u32.to_le_bytes());
        push_ldd(&mut bytes, &[(5, 1, 0, false), (1, 2, 0, false)], 3);
        bytes.extend(1u32.to_le_bytes());
        bytes.extend(1u32.to_le_bytes());
        bytes.extend((write.len() as u32).to_le_bytes());
        bytes.extend(0u32.to_le_bytes());
        for variable in write {
            bytes.extend(variable.to_le_bytes());
        }
        push_ldd(&mut bytes, relation, root);
        bytes
    }

    /// A copy node in a write-only position leaves the variable unchanged, as in Sylvan's `lddmc_relprod`.
    fn check_copy_nodes<B: LddBackend>(backend: &B) {
        // Reads 1 for variable 0 and writes 2, and then either copies variable 1 or writes 7 to it.
        let relation = [
            (7, 1, 0, false), // 4: write 7
            (0, 1, 4, true),  // 5: copy, or write 7
            (2, 5, 0, false), // 6: write 2
            (1, 6, 0, false), // 7: read 1
        ];
        let bytes = copy_file(&relation, 7, &[0, 1]);
        let lts = read_sylvan(backend, &mut &bytes[..]).expect("Loading should work correctly");

        // The group is split into the transitions that copy variable 1, and those that write it.
        let groups = lts.transition_groups();
        assert_eq!(groups.len(), 2);
        let mut writes: Vec<&[u32]> = groups.iter().map(|group| group.write_indices()).collect();
        writes.sort();
        assert_eq!(writes, [&[0][..], &[0, 1][..]]);

        let states = reachability(backend, &lts, &Timing::new()).expect("Reachability should work correctly");
        let mut vectors = backend.vectors(&states);
        vectors.sort();
        assert_eq!(vectors, [vec![1, 5], vec![2, 5], vec![2, 7]]);
    }

    /// A copy node in a read position means "any value", which cannot be expressed without copy nodes.
    fn check_copy_nodes_outside_write_only<B: LddBackend>(backend: &B) {
        let relation = [
            (2, 1, 0, false), // 4: write 2
            (0, 4, 0, true),  // 5: read any value
        ];
        let bytes = copy_file(&relation, 5, &[0]);
        assert!(read_sylvan(backend, &mut &bytes[..]).is_err());
    }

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
