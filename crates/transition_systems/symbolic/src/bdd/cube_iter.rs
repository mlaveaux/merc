use oxidd::BooleanFunction;
use oxidd::Function;
use oxidd::VarNo;
use oxidd::bdd::BDDFunction;
use oxidd::util::AllocResult;
use oxidd::util::OptBool;
use oxidd::util::Ref;
use oxidd_core::function::EdgeOfFunc;
use oxidd_core::function::OwnEdgeOfFunc;

use merc_utilities::MercError;

use crate::BddOps;
use crate::OxiddBddBackend;

/// Returns the boolean set difference of two BDD functions: lhs \ rhs.
pub fn minus<O: BddOps + ?Sized>(ops: &O, lhs: &O::Bdd, rhs: &O::Bdd) -> Result<O::Bdd, MercError> {
    ops.diff(lhs, rhs)
}

/// Variant of [minus] that works on the edges of OxiDD.
pub fn minus_edge<'id>(
    manager: &<BDDFunction as Function>::Manager<'id>,
    lhs: Ref<'_, EdgeOfFunc<'id, BDDFunction>>,
    rhs: Ref<'_, EdgeOfFunc<'id, BDDFunction>>,
) -> AllocResult<OwnEdgeOfFunc<'id, BDDFunction>> {
    BDDFunction::imp_strict_edge(manager, rhs, lhs)
}

/// Iterator over all cubes (satisfying assignments) in a BDD.
///
/// The returned cubes contain don't care values (OptBool::None) for variables
/// that can be either true or false without affecting the satisfaction of the
/// BDD. They are indexed by variable, over all variables of the backend.
///
/// The iterator owns its operations `ops`; pass a reference to borrow them.
pub struct CubeIter<O: BddOps = OxiddBddBackend> {
    ops: O,

    /// The part of the BDD that has not been returned yet.
    bdd: O::Bdd,

    /// All variables of the backend.
    variables: Vec<VarNo>,
}

impl<O: BddOps> CubeIter<O> {
    /// Creates a new cube iterator for the given BDD.
    pub fn new(ops: O, bdd: &O::Bdd) -> Self {
        Self {
            variables: (0..ops.num_vars()).collect(),
            bdd: bdd.clone(),
            ops,
        }
    }
}

impl<O: BddOps> Iterator for CubeIter<O> {
    type Item = Result<(Vec<OptBool>, O::Bdd), MercError>;

    fn next(&mut self) -> Option<Self::Item> {
        let bits = self.ops.pick_cube(&self.bdd)?;
        let result = (|| {
            let cube = self.ops.cube(&self.variables, &bits)?;
            self.bdd = self.ops.diff(&self.bdd, &cube)?;
            Ok((bits, cube))
        })();
        Some(result)
    }
}

/// Iterates over all satisfying assignments without considering don't care
/// values.
///
/// # Details
///
/// For the universe BDD, the `CubeIter` yields only one cube with all don't
/// cares, while this iterator yields all possible cubes. When
/// `variable_indices` is provided, returned assignments are projected to only
/// those variables.
///
/// Note that with `variable_indices` set, there can be multiple (identical)
/// cubes returned if the original cube has relevant outside of the projected
/// variables. This can be avoided by first restricting the input BDD to only
/// the desired `variable_indices`.
pub struct CubeIterAll<'a, O: BddOps = OxiddBddBackend> {
    /// Iterator over the cubes with don't cares.
    iter: CubeIter<O>,

    /// The current cube returned from CubeIter.
    cube: Option<Vec<OptBool>>,

    /// The cube that is currently being iterated over.
    current_cube: Vec<OptBool>,

    /// Optional set of variable indices to project the output onto.
    variable_indices: Option<&'a [VarNo]>,
}

impl<'a, O: BddOps> CubeIterAll<'a, O> {
    /// Creates a new cube iterator that defers initialization to the first `next` call.
    pub fn new(ops: O, bdd: &O::Bdd) -> Self {
        Self {
            iter: CubeIter::new(ops, bdd),
            cube: None,
            current_cube: Vec::new(),
            variable_indices: None,
        }
    }

    /// Creates a new cube iterator that returns assignments only for the given variable indices.
    pub fn with_variables(ops: O, bdd: &O::Bdd, variable_indices: &'a [VarNo]) -> Self {
        Self {
            iter: CubeIter::new(ops, bdd),
            cube: None,
            current_cube: Vec::new(),
            variable_indices: Some(variable_indices),
        }
    }

    /// Initialize the `current` cube: project onto the selected variables (if requested)
    /// and replace the remaining don't cares with false to form the first assignment.
    fn initialize_cube(&mut self) {
        if let Some(cube) = &mut self.cube {
            // Project to the selected variable indices first, so the concretized assignment
            // below is over the projected space and never contains a don't care.
            if let Some(indices) = &self.variable_indices {
                *cube = project_bits(cube, indices);
            }

            self.current_cube = cube
                .iter()
                .map(|element| {
                    if *element == OptBool::None {
                        OptBool::False
                    } else {
                        *element
                    }
                })
                .collect();
        }
    }
}

impl<O: BddOps> Iterator for CubeIterAll<'_, O> {
    type Item = Result<Vec<OptBool>, MercError>;

    fn next(&mut self) -> Option<Self::Item> {
        // Lazy initialization on first call.
        if self.cube.is_none() {
            self.cube = match self.iter.next() {
                Some(Ok((bits, _))) => Some(bits),
                Some(Err(e)) => return Some(Err(e)),
                None => return None,
            };

            self.initialize_cube();
        }

        let cube = self
            .cube
            .as_ref()
            .expect("The cube is Some, otherwise the iterator would have returned None above");
        let result = self.current_cube.clone();

        // Advance to the next assignment for this cube. If overflow,
        // move to the next cube and initialize its current assignment.
        if !increment(&mut self.current_cube, cube) {
            self.cube = match self.iter.next() {
                Some(Ok((bits, _))) => Some(bits), // We cannot use the cube since we are going to fill in the don't cares.
                Some(Err(e)) => return Some(Err(e)),
                None => None,
            };

            self.initialize_cube();
        }

        Some(Ok(result))
    }
}

/// Constructs a BDD representing the given vector of (optional) bits, where `variables[i]` is the function of
/// the variable that `cube[i]` assigns.
pub fn bits_to_bdd<O: BddOps + ?Sized>(ops: &O, variables: &[O::Bdd], cube: &[OptBool]) -> Result<O::Bdd, MercError> {
    let mut result = ops.t();

    for (var, value) in variables.iter().zip(cube.iter()) {
        match value {
            OptBool::True => {
                result = ops.and(&result, var)?;
            }
            OptBool::False => {
                let not_var = ops.not(var)?;
                result = ops.and(&result, &not_var)?;
            }
            OptBool::None => {
                // Don't care, skip
            }
        }
    }

    Ok(result)
}

/// Perform the binary increment, returns false if overflow occurs.
///
/// Only considers bits for which the `cube` has don't care values, since these
/// are the only ones that can be changed.
fn increment(current_cube: &mut [OptBool], cube: &[OptBool]) -> bool {
    // Propagate carry across don't-care positions, resetting carried bits to false.
    let mut carry = true;
    for i in 0..current_cube.len() {
        if cube[i] != OptBool::None {
            continue;
        }
        match current_cube[i] {
            // Treat None as False for robustness.
            OptBool::None | OptBool::False => {
                // Found a bit to flip; set it to True and stop carrying.
                current_cube[i] = OptBool::True;
                carry = false;
                break;
            }
            OptBool::True => {
                // Reset this don't-care bit and continue carrying to the next.
                current_cube[i] = OptBool::False;
            }
        }
    }

    // All relevant variables were true (or there were none), overflow.
    !carry
}

/// Project bits onto the given variable indices.
fn project_bits(bits: &[OptBool], variable_indices: &[VarNo]) -> Vec<OptBool> {
    variable_indices
        .iter()
        .map(|&i| bits.get(i as usize).copied().expect("Projecting out of bounds"))
        .collect()
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use itertools::Itertools;

    use merc_utilities::random_test;
    use oxidd::util::OptBool;

    use crate::BddBackend;
    use crate::CubeIter;
    use crate::CubeIterAll;
    use crate::FormatConfig;
    use crate::LddBackend;
    use crate::bdd_from_iter;
    use crate::random_bitvectors;
    use crate::test_backends::bdd_backend_tests;

    bdd_backend_tests!(
        test_random_cube_iter_all => check_random_cube_iter_all,
        test_random_cube_iter => check_random_cube_iter,
    );

    /// Returns a backend with five variables, and their functions.
    fn with_vars<B: BddBackend>(new_backend: fn() -> B) -> (B, Vec<B::Bdd>) {
        let backend = new_backend();
        let variables = backend
            .add_vars((0..5).map(|i| format!("x{i}")).collect())
            .unwrap()
            .map(|var| backend.var(var).unwrap())
            .collect();
        (backend, variables)
    }

    fn check_random_cube_iter_all<L: LddBackend, B: BddBackend>(_ldd: &L, new_backend: fn() -> B) {
        random_test(100, |rng| {
            let (backend, variables) = with_vars(new_backend);
            let set = random_bitvectors(rng, 5, 20);
            println!("Set: {:?}", set.iter().format_with(", ", |v, f| f(&FormatConfig(v))));

            let bdd = bdd_from_iter(&backend, &variables, set.iter()).unwrap();

            // Check that the cube iterator yields all the expected cubes
            let mut seen = HashSet::new();
            for bits in CubeIterAll::new(&backend, &bdd) {
                let bits = bits.expect("Failed to iterate cubes");

                println!("Cube: {}", FormatConfig(&bits));
                assert!(!bits.contains(&OptBool::None), "Cube has no don't cares:");
                assert!(set.contains(&bits), "Cube {} not in expected set", FormatConfig(&bits));
                assert!(
                    seen.insert(bits.clone()),
                    "Duplicate cube found: {}",
                    FormatConfig(&bits)
                );
            }

            let cubes: Vec<Vec<OptBool>> = CubeIterAll::new(&backend, &bdd)
                .collect::<Result<Vec<_>, _>>()
                .expect("Failed to iterate cubes");
            for cube in &set {
                let found = cubes.iter().find(|bits| *bits == cube);
                assert!(found.is_some(), "Expected cube {} not found", FormatConfig(cube));
            }
        })
    }

    fn check_random_cube_iter<L: LddBackend, B: BddBackend>(_ldd: &L, new_backend: fn() -> B) {
        random_test(100, |rng| {
            let (backend, variables) = with_vars(new_backend);
            let set = random_bitvectors(rng, 5, 20);
            println!("Set: {:?}", set.iter().format_with(", ", |v, f| f(&FormatConfig(v))));

            let bdd = bdd_from_iter(&backend, &variables, set.iter()).unwrap();

            // Check that it does not yield duplicates, and that the cubes cover the function.
            let mut seen = HashSet::new();
            let mut covered = backend.f();
            for cube in CubeIter::new(&backend, &bdd) {
                let (bits, cube) = cube.expect("Failed to iterate cubes");
                println!("Cube: {}", FormatConfig(&bits));

                assert!(
                    seen.insert(bits.clone()),
                    "Duplicate cube found: {}",
                    FormatConfig(&bits)
                );
                covered = backend.or(&covered, &cube).unwrap();
            }
            assert!(covered == bdd, "The cubes do not cover the function");
        })
    }
}
