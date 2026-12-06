use oxidd::util::OptBool;
use rand::Rng;
use rand::RngExt;

use merc_utilities::MercError;

use crate::BddOps;

/// Generates a random number (fewer than `num_vectors`, or none when `num_vectors` is 0) of random
/// bitvectors of length `num_vars`.
pub fn random_bitvectors<R: Rng>(rng: &mut R, num_vars: usize, num_vectors: usize) -> Vec<Vec<OptBool>> {
    let mut vectors = Vec::new();
    // random_range panics on an empty range, so a request for zero vectors yields nothing.
    let count = if num_vectors == 0 {
        0
    } else {
        rng.random_range(0..num_vectors)
    };
    for _ in 0..count {
        let mut vec = Vec::new();
        for _ in 0..num_vars {
            vec.push(if rng.random_bool(0.5) {
                OptBool::True
            } else {
                OptBool::False
            });
        }
        vectors.push(vec);
    }
    vectors
}

/// Constructs a BDD representing the given cube (bitvector) over the given variables.
///
/// # Panics
///
/// Panics if `variables` and `cube` have different lengths.
pub fn bdd_from_cube<O: BddOps + ?Sized>(ops: &O, variables: &[O::Bdd], cube: &[OptBool]) -> Result<O::Bdd, MercError> {
    assert_eq!(
        variables.len(),
        cube.len(),
        "variables and cube must have the same length"
    );
    crate::bits_to_bdd(ops, variables, cube)
}

/// Create a BDD from the given iterator over bitvector.
pub fn bdd_from_iter<'a, O, I>(ops: &O, variables: &[O::Bdd], vectors: I) -> Result<O::Bdd, MercError>
where
    O: BddOps + ?Sized,
    I: Iterator<Item = &'a Vec<OptBool>>,
{
    let mut bdd = ops.f();
    for bits in vectors {
        bdd = ops.or(&bdd, &bdd_from_cube(ops, variables, bits)?)?;
    }

    Ok(bdd)
}

/// Create a random BDD over the given variables from a random number of cubes, fewer than
/// `num_of_cubes`.
pub fn random_bdd<O: BddOps + ?Sized, R: Rng>(
    ops: &O,
    rng: &mut R,
    variables: &[O::Bdd],
    num_of_cubes: usize,
) -> Result<O::Bdd, MercError> {
    let bitvectors = random_bitvectors(rng, variables.len(), num_of_cubes);
    bdd_from_iter(ops, variables, bitvectors.iter())
}
