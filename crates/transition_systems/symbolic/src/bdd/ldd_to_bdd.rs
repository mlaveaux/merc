use oxidd::VarNo;
use oxidd::util::OptBool;
use rustc_hash::FxHashMap;

use merc_utilities::MercError;

use crate::BddBackend;
use crate::BddOps;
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
/// exist in the given BDD backend.
pub fn ldd_to_bdd<O: LddOps + ?Sized, B: BddBackend>(
    ldd_ops: &O,
    bdd_backend: &B,
    ldd: &O::Ldd,
    bits_per_layer: &O::Ldd,
    bit_variables: &[VarNo],
) -> Result<B::Bdd, MercError> {
    bdd_backend.with_bdd_ops(|bdd_ops| {
        // For LDDs we can assume that nodes in one layer are unique, so we don't
        // need the bits_per_layer and bit_variables in the cache.
        let mut cache = FxHashMap::default();
        ldd_to_bdd_with(ldd_ops, bdd_ops, &mut cache, ldd, bits_per_layer, bit_variables)
    })
}

/// Recursive implementation of [ldd_to_bdd], with BDD operations that were already acquired.
pub fn ldd_to_bdd_with<O: LddOps + ?Sized, P: BddOps + ?Sized>(
    ldd_ops: &O,
    bdd_ops: &P,
    cache: &mut FxHashMap<O::Ldd, P::Bdd>,
    ldd: &O::Ldd,
    bits_per_layer: &O::Ldd,
    bit_variables: &[VarNo],
) -> Result<P::Bdd, MercError> {
    // Base cases
    let Some((value, down, right)) = ldd_ops.node(ldd) else {
        return Ok(if ldd_ops.is_empty(ldd) {
            bdd_ops.f()
        } else {
            bdd_ops.t()
        });
    };

    if let Some(cached) = cache.get(ldd) {
        return Ok(cached.clone());
    }

    let (bits_value, bits_down, _bits_right) = ldd_ops.node(bits_per_layer).expect("bits_per_layer is an inner node");

    // Right branch does not consume variables at this layer
    let right_bdd = ldd_to_bdd_with(ldd_ops, bdd_ops, cache, &right, bits_per_layer, bit_variables)?;

    let needed_bits = bits_value as usize;
    assert!(
        bit_variables.len() >= needed_bits,
        "Insufficient variables: need {needed_bits}, have {} for current layer",
        bit_variables.len()
    );

    // Recurse on down with the remaining variables after consuming this layer
    let mut down_bdd = ldd_to_bdd_with(
        ldd_ops,
        bdd_ops,
        cache,
        &down,
        &bits_down,
        &bit_variables[needed_bits..],
    )?;

    // Encode current value using the variables for this layer (MSB to LSB)
    // Current layer variables: vars[0..bits_value]
    // The `ite` is necessary since the variables are not in sorted order.
    let f = bdd_ops.f();
    for i in 0..bits_value {
        let bit = bits_value - i - 1; // MSB first
        let var = bdd_ops.var(bit_variables[bit as usize])?;
        down_bdd = if value & (1 << i) != 0 {
            bdd_ops.ite(&var, &down_bdd, &f)?
        } else {
            bdd_ops.ite(&var, &f, &down_bdd)?
        };
    }

    let result = bdd_ops.or(&down_bdd, &right_bdd)?;
    cache.insert(ldd.clone(), result.clone());
    Ok(result)
}

/// Converts a BDD representing a set of bitblasted vectors back into an LDD
/// representing the same set, i.e., the inverse of [ldd_to_bdd].
///
/// The vector has a position for every entry of `bits_per_layer`, whose value is encoded by that many of the
/// `variables`, most significant bit first.
pub fn bdd_to_ldd<L: LddBackend, B: BddBackend>(
    ldd_backend: &L,
    bdd_backend: &B,
    bdd: &B::Bdd,
    variables: &[VarNo],
    bits_per_layer: &[Value],
) -> Result<L::Ldd, MercError> {
    ldd_backend.reserve_levels(bits_per_layer.len());
    // The LDD and BDD operations are both acquired once for the whole conversion.
    ldd_backend.with_ops(|ops| {
        bdd_backend.with_bdd_ops(|bdd_ops| {
            let mut cache = FxHashMap::default();
            bdd_to_ldd_with(ops, bdd_ops, &mut cache, 0, bdd, variables, bits_per_layer)
        })
    })
}

/// Recursive implementation of [bdd_to_ldd]: decodes the positions from `level` on, which `bits_per_layer` describes,
/// into an LDD that resides at `level`.
pub fn bdd_to_ldd_with<O: LddOps + ?Sized, P: BddOps + ?Sized>(
    ops: &O,
    bdd_ops: &P,
    cache: &mut FxHashMap<(P::Bdd, usize), O::Ldd>,
    level: usize,
    bdd: &P::Bdd,
    variables: &[VarNo],
    bits_per_layer: &[Value],
) -> Result<O::Ldd, MercError> {
    // The empty set is represented by the False terminal.
    if bdd_ops.is_false(bdd) {
        return Ok(ops.empty_set());
    }

    // Once every position is decoded the BDD must be the True terminal, since any remaining path would require
    // further variables.
    if bits_per_layer.is_empty() {
        debug_assert!(
            bdd_ops.is_true(bdd),
            "Expected the True terminal after consuming all variables"
        );
        return Ok(ops.empty_vector());
    }

    // Shared BDD subgraphs (including the True terminal reached while variables remain) are otherwise expanded
    // independently each time, causing exponential blowup when the same node is reachable via multiple paths. The
    // number of remaining positions determines the level and the variables.
    let cache_key = (bdd.clone(), bits_per_layer.len());
    if let Some(cached) = cache.get(&cache_key) {
        return Ok(cached.clone());
    }

    // The values of this position, with the BDD of the remaining positions for each of them.
    let num_bits = bits_per_layer[0] as usize;
    let mut values = Vec::new();
    decode_value(bdd_ops, bdd, &variables[..num_bits], 0, &mut values)?;

    // Build the nodes of this level from the largest value to the smallest, so that every node gets its right sibling.
    let mut result = ops.empty_set();
    values.sort_unstable_by_key(|(value, _)| std::cmp::Reverse(*value));
    for (value, rest) in values {
        let down = bdd_to_ldd_with(
            ops,
            bdd_ops,
            cache,
            level + 1,
            &rest,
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
fn decode_value<P: BddOps + ?Sized>(
    bdd_ops: &P,
    bdd: &P::Bdd,
    variables: &[VarNo],
    value: Value,
    result: &mut Vec<(Value, P::Bdd)>,
) -> Result<(), MercError> {
    if bdd_ops.is_false(bdd) {
        return Ok(());
    }

    let Some((&var, rest)) = variables.split_first() else {
        result.push((value, bdd.clone()));
        return Ok(());
    };

    // Cofactor the BDD with respect to the variable for the current bit. Extracting an explicit
    // cofactor (instead of assuming the variable sits at the top of the BDD) makes decoding
    // independent of the BDD variable ordering. This is required because state and next-state
    // bit variables are interleaved level-wise, whereas a relation groups all read bits before
    // all write bits, so the variable list is generally not in level order.
    let var_bdd = bdd_ops.var(var)?;
    let high = bdd_ops.restrict(bdd, &var_bdd)?;
    let low = bdd_ops.restrict(bdd, &bdd_ops.not(&var_bdd)?)?;

    let bit = 1 << rest.len();
    decode_value(bdd_ops, &high, rest, value | bit, result)?;
    decode_value(bdd_ops, &low, rest, value, result)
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
    use merc_utilities::random_test;

    use crate::BddBackend;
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
    use crate::test_backends::bdd_backend_tests;

    backend_tests!(
        test_random_compute_highest => check_random_compute_highest,
    );

    bdd_backend_tests!(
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

    fn check_random_ldd_to_bdd<L: LddBackend, B: BddBackend>(manager: &L, new_backend: fn() -> B) {
        random_test(100, |rng| {
            let set = random_vector_set(rng, 50, 3, 5);

            let ldd = from_iter(manager, set.iter()).unwrap();
            println!("LDD: {}", LddDisplay::new(manager, &ldd));

            let highest = compute_highest(manager, &ldd);
            let bits = compute_bits(&highest);
            let bits_dd = manager.singleton(&bits).unwrap();

            let backend = new_backend();

            let total_bits: u32 = bits.iter().sum();
            println!("Total bits: {}", total_bits);
            println!("Bits per layer: {:?}", bits);
            let vars: Vec<_> = backend
                .add_vars((0..total_bits).map(|i| format!("b{i}")).collect())
                .unwrap()
                .collect();
            let bdd = ldd_to_bdd(manager, &backend, &ldd, &bits_dd, &vars).unwrap();
            println!("resulting BDD: {}", FormatConfigSet::new(&backend, &bdd));
            let resulting_ldd = bdd_to_ldd(manager, &backend, &bdd, &vars, &bits).unwrap();

            println!("resulting LDD: {}", LddDisplay::new(manager, &resulting_ldd));
            assert!(ldd == resulting_ldd, "Converted LDD does not match original");
        });
    }
}
