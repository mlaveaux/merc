use oxidd::BooleanFunction;
use oxidd::Function;
use oxidd::Manager;
use oxidd::ManagerRef;
use oxidd::VarNo;
use oxidd::bdd::BDDFunction;
use oxidd::bdd::BDDManagerRef;
use oxidd::util::OptBool;
use oxidd::util::OutOfMemory;
use oxidd::util::Ref;
use oxidd_core::function::EdgeOfFunc;
use oxidd_core::function::OwnEdgeOfFunc;
use oxidd_core::util::EdgeDropGuard;
use oxidd_rules_bdd::simple::BDDTerminal;
use rustc_hash::FxHashMap;

use merc_utilities::MercError;

use crate::LddBackend;
use crate::LddOps;
use crate::Value;
use crate::height;

/// Converts an LDD representing a set of vectors into a BDD representing the
/// same set by bitblasting the vector elements using the given variables as
/// bits.
///
/// # Details
///
/// The `bits_per_layer` should be a singleton LDD containing the result of
/// [compute_bits]. The conversion works recursively by processing the LDD node
/// by node, and introducing bit number of BDD variables (given by
/// `bit_variables`) for each layer in the LDD. These variables *must* already
/// exist in the given BDD manager.
pub fn ldd_to_bdd<O: LddOps + ?Sized>(
    ldd_ops: &O,
    bdd_manager_ref: &BDDManagerRef,
    ldd: &O::Ldd,
    bits_per_layer: &O::Ldd,
    bit_variables: &[VarNo],
) -> Result<BDDFunction, OutOfMemory> {
    // For LDDs we can assume that nodes in one layer are unique, so we don't
    // need the bits_per_layer and bit_variables in the cache.
    let mut cache = FxHashMap::default();

    bdd_manager_ref.with_manager_shared(|bdd_manager| -> Result<BDDFunction, OutOfMemory> {
        Ok(BDDFunction::from_edge(
            bdd_manager,
            ldd_to_bdd_edge(ldd_ops, bdd_manager, &mut cache, ldd, bits_per_layer, bit_variables)?,
        ))
    })
}

/// Recursive implementation of [ldd_to_bdd].
pub fn ldd_to_bdd_edge<'id, O: LddOps + ?Sized>(
    ldd_ops: &O,
    bdd_manager: &<BDDFunction as Function>::Manager<'id>,
    cache: &mut FxHashMap<O::Ldd, BDDFunction>,
    ldd: &O::Ldd,
    bits_per_layer: &O::Ldd,
    bit_variables: &[VarNo],
) -> Result<OwnEdgeOfFunc<'id, BDDFunction>, OutOfMemory> {
    // Base cases
    let Some((value, down, right)) = ldd_ops.node(ldd) else {
        return bdd_manager.get_terminal(if ldd_ops.is_empty(ldd) {
            BDDTerminal::False
        } else {
            BDDTerminal::True
        });
    };

    if let Some(cached) = cache.get(ldd) {
        return Ok(bdd_manager.clone_edge(cached.as_edge(bdd_manager)));
    }

    let (bits_value, bits_down, _bits_right) = ldd_ops.node(bits_per_layer).expect("bits_per_layer is an inner node");

    // Right branch does not consume variables at this layer
    let right_bdd = EdgeDropGuard::new(
        bdd_manager,
        ldd_to_bdd_edge(ldd_ops, bdd_manager, cache, &right, bits_per_layer, bit_variables)?,
    );

    let needed_bits = bits_value as usize;
    assert!(
        bit_variables.len() >= needed_bits,
        "Insufficient variables: need {needed_bits}, have {} for current layer",
        bit_variables.len()
    );

    // Recurse on down with the remaining variables after consuming this layer
    let mut down_bdd = EdgeDropGuard::new(
        bdd_manager,
        ldd_to_bdd_edge(
            ldd_ops,
            bdd_manager,
            cache,
            &down,
            &bits_down,
            &bit_variables[needed_bits..],
        )?,
    );

    // Encode current value using the variables for this layer (MSB to LSB)
    // Current layer variables: vars[0..bits_value]
    // The `ite` is necessary since the variables are not in sorted order.
    let f_edge = EdgeDropGuard::new(bdd_manager, bdd_manager.get_terminal(BDDTerminal::False)?);
    for i in 0..bits_value {
        let bit = bits_value - i - 1; // MSB first
        let var_no = bit_variables[bit as usize];
        let var = EdgeDropGuard::new(bdd_manager, BDDFunction::var_edge(bdd_manager, var_no)?);
        if value & (1 << i) != 0 {
            // bit is 1
            down_bdd = EdgeDropGuard::new(
                bdd_manager,
                BDDFunction::ite_edge(bdd_manager, var.borrowed(), down_bdd.borrowed(), f_edge.borrowed())?,
            );
        } else {
            // bit is 0
            down_bdd = EdgeDropGuard::new(
                bdd_manager,
                BDDFunction::ite_edge(bdd_manager, var.borrowed(), f_edge.borrowed(), down_bdd.borrowed())?,
            );
        }
    }

    let result = BDDFunction::or_edge(bdd_manager, down_bdd.borrowed(), right_bdd.borrowed())?;
    cache.insert(ldd.clone(), BDDFunction::from_edge_ref(bdd_manager, result.borrowed()));
    Ok(result)
}

/// Converts a BDD representing a set of bitblasted vectors back into an LDD
/// representing the same set, i.e., the inverse of [ldd_to_bdd].
///
/// The vector has a position for every entry of `bits_per_layer`, whose value is encoded by that many of the
/// `variables`, most significant bit first.
pub fn bdd_to_ldd<B: LddBackend>(
    backend: &B,
    manager_ref: &BDDManagerRef,
    bdd: &BDDFunction,
    variables: &[VarNo],
    bits_per_layer: &[Value],
) -> Result<B::Ldd, MercError> {
    backend.reserve_levels(bits_per_layer.len());
    // The LDD operations and the BDD manager are both acquired once for the whole conversion.
    backend.with_ops(|ops| {
        manager_ref.with_manager_shared(|manager| {
            let mut cache = FxHashMap::default();
            bdd_to_ldd_edge(
                ops,
                manager,
                &mut cache,
                0,
                bdd.as_edge(manager),
                variables,
                bits_per_layer,
            )
        })
    })
}

/// Recursive implementation of [bdd_to_ldd]: decodes the positions from `level` on, which `bits_per_layer` describes,
/// into an LDD that resides at `level`.
#[allow(clippy::mutable_key_type)]
pub fn bdd_to_ldd_edge<'id, O: LddOps + ?Sized>(
    ops: &O,
    manager: &<BDDFunction as Function>::Manager<'id>,
    cache: &mut FxHashMap<(BDDFunction, usize), O::Ldd>,
    level: usize,
    bdd: Ref<EdgeOfFunc<'id, BDDFunction>>,
    variables: &[VarNo],
    bits_per_layer: &[Value],
) -> Result<O::Ldd, MercError> {
    match manager.get_node(bdd) {
        // The empty set is represented by the False terminal.
        oxidd::Node::Terminal(BDDTerminal::False) => return Ok(ops.empty_set()),
        // Once every position is decoded the BDD must be the True terminal, since any remaining path would require
        // further variables.
        node if bits_per_layer.is_empty() => {
            debug_assert!(
                matches!(node, oxidd::Node::Terminal(BDDTerminal::True)),
                "Expected the True terminal after consuming all variables"
            );
            return Ok(ops.empty_vector());
        }
        _ => {}
    }

    // Shared BDD subgraphs (including the True terminal reached while variables remain) are otherwise expanded
    // independently each time, causing exponential blowup when the same node is reachable via multiple paths. The
    // number of remaining positions determines the level and the variables.
    let cache_key = (BDDFunction::from_edge_ref(manager, bdd), bits_per_layer.len());
    if let Some(cached) = cache.get(&cache_key) {
        return Ok(cached.clone());
    }

    // The values of this position, with the BDD of the remaining positions for each of them.
    let num_bits = bits_per_layer[0] as usize;
    let mut values = Vec::new();
    decode_value(manager, bdd, &variables[..num_bits], 0, &mut values)?;

    // Build the nodes of this level from the largest value to the smallest, so that every node gets its right sibling.
    let mut result = ops.empty_set();
    values.sort_unstable_by_key(|(value, _)| std::cmp::Reverse(*value));
    for (value, rest) in values {
        let down = bdd_to_ldd_edge(
            ops,
            manager,
            cache,
            level + 1,
            rest.as_edge(manager),
            &variables[num_bits..],
            &bits_per_layer[1..],
        )?;
        result = ops.make_node(level, value, &down, &result)?;
    }

    cache.insert(cache_key, result.clone());
    Ok(result)
}

/// Collects the values that the `variables` of one position (most significant bit first) can take in `bdd`, together
/// with the cofactor of `bdd` for every value, where `value` holds the bits that are decoded so far.
fn decode_value<'id>(
    manager: &<BDDFunction as Function>::Manager<'id>,
    bdd: Ref<EdgeOfFunc<'id, BDDFunction>>,
    variables: &[VarNo],
    value: Value,
    result: &mut Vec<(Value, BDDFunction)>,
) -> Result<(), OutOfMemory> {
    if let oxidd::Node::Terminal(BDDTerminal::False) = manager.get_node(bdd) {
        return Ok(());
    }

    let Some((&var, rest)) = variables.split_first() else {
        result.push((value, BDDFunction::from_edge_ref(manager, bdd)));
        return Ok(());
    };

    // Cofactor the BDD with respect to the variable for the current bit. Extracting an explicit
    // cofactor (instead of assuming the variable sits at the top of the BDD) makes decoding
    // independent of the BDD variable ordering. This is required because state and next-state
    // bit variables are interleaved level-wise, whereas a relation groups all read bits before
    // all write bits, so the variable list is generally not in level order.
    let var_edge = EdgeDropGuard::new(manager, BDDFunction::var_edge(manager, var)?);
    let neg_var_edge = EdgeDropGuard::new(manager, BDDFunction::not_edge(manager, var_edge.borrowed())?);
    let high = EdgeDropGuard::new(manager, BDDFunction::restrict_edge(manager, bdd, var_edge.borrowed())?);
    let low = EdgeDropGuard::new(
        manager,
        BDDFunction::restrict_edge(manager, bdd, neg_var_edge.borrowed())?,
    );

    let bit = 1 << rest.len();
    decode_value(manager, high.borrowed(), rest, value | bit, result)?;
    decode_value(manager, low.borrowed(), rest, value, result)
}

/// Computes the highest value for every layer in the LDD
pub fn compute_highest<O: LddOps + ?Sized>(ops: &O, ldd: &O::Ldd) -> Vec<u32> {
    let mut result = vec![0; height(ops, ldd)];
    compute_highest_rec(ops, &mut result, ldd, 0);
    result
}

/// Iterator that yields values reconstructed from a bit cube, from a BDD obtained by
/// [ldd_to_bdd].
pub struct ValuesIter<'a> {
    bits: &'a [OptBool],
    num_of_bits: &'a [u32],
    offset: usize,
    index: usize,
}

impl<'a> ValuesIter<'a> {
    pub fn new(bits: &'a [OptBool], num_of_bits: &'a [u32]) -> Self {
        Self {
            bits,
            num_of_bits,
            offset: 0,
            index: 0,
        }
    }
}

impl<'a> Iterator for ValuesIter<'a> {
    type Item = u64;

    fn next(&mut self) -> Option<Self::Item> {
        if self.index >= self.num_of_bits.len() {
            return None;
        }

        let nb = self.num_of_bits[self.index] as usize;
        // Clamp the slice to the available bits so the iterator always yields exactly
        // num_of_bits.len() items, honoring the ExactSizeIterator contract even on
        // truncated input.
        let start = self.offset.min(self.bits.len());
        let end = (self.offset + nb).min(self.bits.len());
        let value = to_value(&self.bits[start..end]);
        self.offset += nb;
        self.index += 1;
        Some(value)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let remaining = self.num_of_bits.len().saturating_sub(self.index);
        (remaining, Some(remaining))
    }
}

impl<'a> ExactSizeIterator for ValuesIter<'a> {}

/// Reconstruct the value represented by the bits as encoded by
/// [crate::ldd_to_bdd]. So most significant bit first.
pub fn to_value(bits: &[OptBool]) -> u64 {
    let mut value = 0u64;
    for (bit_pos, bit) in bits.iter().rev().enumerate() {
        if *bit == OptBool::True {
            // Bits beyond the 64-bit range cannot be represented in a u64; ignore them
            // rather than overflowing the shift (checked_shl yields None for bit_pos >= 64).
            if let Some(mask) = 1u64.checked_shl(bit_pos as u32) {
                value |= mask;
            }
        }
    }

    value
}

/// Helper function for compute_highest
fn compute_highest_rec<O: LddOps + ?Sized>(ops: &O, result: &mut [u32], set: &O::Ldd, depth: usize) {
    // Terminals (empty set / empty vector) have no contribution.
    let Some((value, down, right)) = ops.node(set) else {
        return;
    };

    compute_highest_rec(ops, result, &right, depth);
    compute_highest_rec(ops, result, &down, depth + 1);

    result[depth] = result[depth].max(value);
}

/// Calculate minimum bits needed to represent the value
/// Use 1 bit if value is 0 to ensure at least 1 bit is written
pub fn required_bits(value: u32) -> u32 {
    (u32::BITS - value.leading_zeros()).max(1)
}

/// Calculate minimum bits needed to represent the value
pub fn required_bits_64(value: u64) -> u32 {
    (u64::BITS - value.leading_zeros()).max(1)
}

/// Computes the number of bits required to represent the highest value at each layer.
pub fn compute_bits(highest: &[u32]) -> Vec<u32> {
    highest.iter().map(|&h| required_bits(h)).collect()
}

#[cfg(test)]
mod tests {
    use oxidd::Manager;
    use oxidd::ManagerRef;

    use merc_utilities::random_test;

    use crate::BDD_CACHE_CAPACITY;
    use crate::BDD_NODE_CAPACITY;
    use crate::FormatConfigSet;
    use crate::LddBackend;
    use crate::LddDisplay;
    use crate::bdd_to_ldd;
    use crate::compute_bits;
    use crate::compute_highest;
    use crate::from_iter;
    use crate::ldd_to_bdd;
    use crate::random_vector_set;
    use crate::required_bits;
    use crate::test_backends::backend_tests;

    backend_tests!(
        test_random_compute_highest => check_random_compute_highest,
        test_random_ldd_to_bdd => check_random_ldd_to_bdd,
    );

    fn check_random_compute_highest<B: LddBackend>(manager: &B) {
        random_test(100, |rng| {
            let set = random_vector_set(rng, 4, 3, 5);
            let ldd = from_iter(manager, set.iter()).unwrap();
            println!("LDD: {}", LddDisplay::new(manager, &ldd));

            let highest = compute_highest(manager, &ldd);
            println!("Highest: {:?}", highest);
            for (i, h) in highest.iter().enumerate() {
                // Determine the highest value for every vector
                for value in set.iter() {
                    assert!(
                        *h >= value[i],
                        "The highest value for depth {} is {}, but vector has value {}",
                        i,
                        h,
                        value[i]
                    );
                }
            }

            let bits = compute_bits(&highest);
            println!("Bits: {:?}", bits);

            for (i, b) in bits.iter().enumerate() {
                let expected_bits = required_bits(highest[i]);
                assert_eq!(
                    *b, expected_bits,
                    "The number of bits for depth {} is {}, but expected {}",
                    i, b, expected_bits
                );
            }
        })
    }

    fn check_random_ldd_to_bdd<B: LddBackend>(manager: &B) {
        random_test(100, |rng| {
            let set = random_vector_set(rng, 50, 3, 5);

            let ldd = from_iter(manager, set.iter()).unwrap();
            println!("LDD: {}", LddDisplay::new(manager, &ldd));

            let highest = compute_highest(manager, &ldd);
            let bits = compute_bits(&highest);
            let bits_dd = manager.singleton(&bits).unwrap();

            let manager_ref = oxidd::bdd::new_manager(BDD_NODE_CAPACITY, BDD_CACHE_CAPACITY, 1);

            let total_bits: u32 = bits.iter().sum();
            println!("Total bits: {}", total_bits);
            println!("Bits per layer: {:?}", bits);
            let vars = manager_ref.with_manager_exclusive(|manager| manager.add_vars(total_bits).collect::<Vec<_>>());
            let bdd = ldd_to_bdd(manager, &manager_ref, &ldd, &bits_dd, &vars).unwrap();
            println!("resulting BDD: {}", FormatConfigSet(&bdd));
            let resulting_ldd = bdd_to_ldd(manager, &manager_ref, &bdd, &vars, &bits).unwrap();

            println!("resulting LDD: {}", LddDisplay::new(manager, &resulting_ldd));
            assert!(ldd == resulting_ldd, "Converted LDD does not match original");
        });
    }
}
