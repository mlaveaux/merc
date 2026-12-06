//! Checks every operation of the BDD backends against pointwise evaluation on random functions.

use oxidd::VarNo;
use oxidd::util::OptBool;
use rand::Rng;
use rand::RngExt;

use merc_utilities::random_test;

use crate::BddBackend;
use crate::BddOps;
use crate::LddBackend;
use crate::test_backends::bdd_backend_tests;

/// The number of variables of the random functions.
const NUM_VARS: usize = 4;

bdd_backend_tests!(
    test_random_operations => check_random_operations,
    test_random_quantification => check_random_quantification,
    test_random_nodes => check_random_nodes,
    test_random_cubes => check_random_cubes,
    test_add_vars => check_add_vars,
);

/// Returns the value of `f` under `assignment`, indexed by variable.
fn eval<O: BddOps + ?Sized>(ops: &O, f: &O::Bdd, assignment: &[bool]) -> bool {
    let mut current = f.clone();
    while let Some((level, high, low)) = ops.cofactors(&current) {
        current = if assignment[ops.level_to_var(level) as usize] {
            high
        } else {
            low
        };
    }
    ops.is_true(&current)
}

/// All assignments to the variables.
fn assignments() -> impl Iterator<Item = Vec<bool>> {
    (0..1u32 << NUM_VARS).map(|bits| (0..NUM_VARS).map(|i| bits & (1 << i) != 0).collect())
}

/// Returns a random function, as a disjunction of random cubes.
fn random_function<O: BddOps + ?Sized, R: Rng>(ops: &O, rng: &mut R, vars: &[VarNo]) -> O::Bdd {
    let mut result = ops.f();
    for _ in 0..rng.random_range(0..5) {
        let bits: Vec<OptBool> = vars
            .iter()
            .map(|_| match rng.random_range(0..3) {
                0 => OptBool::False,
                1 => OptBool::True,
                _ => OptBool::None,
            })
            .collect();
        result = ops.or(&result, &ops.cube(vars, &bits).unwrap()).unwrap();
    }
    result
}

/// Returns a backend with [NUM_VARS] variables, and their numbers.
fn with_vars<B: BddBackend>(new_backend: fn() -> B) -> (B, Vec<VarNo>) {
    let backend = new_backend();
    let vars = backend
        .add_vars((0..NUM_VARS).map(|i| format!("x{i}")).collect())
        .unwrap()
        .collect();
    (backend, vars)
}

fn check_random_operations<L: LddBackend, B: BddBackend>(_ldd: &L, new_backend: fn() -> B) {
    let (backend, vars) = with_vars(new_backend);
    random_test(100, |rng| {
        let a = random_function(&backend, rng, &vars);
        let b = random_function(&backend, rng, &vars);
        let c = random_function(&backend, rng, &vars);

        let not = backend.not(&a).unwrap();
        let and = backend.and(&a, &b).unwrap();
        let or = backend.or(&a, &b).unwrap();
        let equiv = backend.equiv(&a, &b).unwrap();
        let imp = backend.imp(&a, &b).unwrap();
        let diff = backend.diff(&a, &b).unwrap();
        let ite = backend.ite(&a, &b, &c).unwrap();

        for x in assignments() {
            let (a, b, c) = (eval(&backend, &a, &x), eval(&backend, &b, &x), eval(&backend, &c, &x));
            assert_eq!(eval(&backend, &not, &x), !a);
            assert_eq!(eval(&backend, &and, &x), a && b);
            assert_eq!(eval(&backend, &or, &x), a || b);
            assert_eq!(eval(&backend, &equiv, &x), a == b);
            assert_eq!(eval(&backend, &imp, &x), !a || b);
            assert_eq!(eval(&backend, &diff, &x), a && !b);
            assert_eq!(eval(&backend, &ite, &x), if a { b } else { c });
        }

        assert!(backend.is_false(&backend.and(&a, &not).unwrap()));
        assert!(backend.is_true(&backend.or(&a, &not).unwrap()));

        let count = assignments().filter(|x| eval(&backend, &a, x)).count();
        let sat_count = backend.sat_count(&a, &vars, &mut B::SatCountCache::default());
        assert_eq!(sat_count.exact(), Some(count as u128));
    });
}

fn check_random_quantification<L: LddBackend, B: BddBackend>(_ldd: &L, new_backend: fn() -> B) {
    let (backend, vars) = with_vars(new_backend);
    random_test(100, |rng| {
        let a = random_function(&backend, rng, &vars);
        let b = random_function(&backend, rng, &vars);
        let g = random_function(&backend, rng, &vars);

        // Quantify over a random subset of the variables.
        let quantified: Vec<VarNo> = vars.iter().copied().filter(|_| rng.random_bool(0.5)).collect();
        let cube = backend.var_cube(&quantified).unwrap();
        let exists = backend.exists(&a, &cube).unwrap();
        let forall = backend.forall(&a, &cube).unwrap();
        let and_exists = backend.and_exists(&a, &b, &cube).unwrap();

        // Substitute the first variable by a random function.
        let substituted = backend.substitute(&a, &vars[..1], std::slice::from_ref(&g)).unwrap();

        // Restrict to a random cube.
        let bits: Vec<OptBool> = vars.iter().map(|_| OptBool::from(rng.random_bool(0.5))).collect();
        let restriction = backend.cube(&vars[..2], &bits[..2]).unwrap();
        let restricted = backend.restrict(&a, &restriction).unwrap();

        for x in assignments() {
            // All assignments that agree with `x` outside of the quantified variables.
            let variants = assignments().filter(|y| {
                vars.iter()
                    .all(|&var| quantified.contains(&var) || x[var as usize] == y[var as usize])
            });
            let (mut any, mut all, mut any_and) = (false, true, false);
            for y in variants {
                let value = eval(&backend, &a, &y);
                any |= value;
                all &= value;
                any_and |= value && eval(&backend, &b, &y);
            }
            assert_eq!(eval(&backend, &exists, &x), any);
            assert_eq!(eval(&backend, &forall, &x), all);
            assert_eq!(eval(&backend, &and_exists, &x), any_and);

            let mut y = x.clone();
            y[vars[0] as usize] = eval(&backend, &g, &x);
            assert_eq!(eval(&backend, &substituted, &x), eval(&backend, &a, &y));

            let mut y = x.clone();
            for (var, bit) in vars[..2].iter().zip(&bits) {
                y[*var as usize] = *bit == OptBool::True;
            }
            assert_eq!(eval(&backend, &restricted, &x), eval(&backend, &a, &y));
        }
    });
}

fn check_random_nodes<L: LddBackend, B: BddBackend>(_ldd: &L, new_backend: fn() -> B) {
    let (backend, vars) = with_vars(new_backend);
    random_test(100, |rng| {
        let a = random_function(&backend, rng, &vars);

        // The cofactors rebuild the function, and the reduction rule applies.
        match backend.cofactors(&a) {
            Some((level, high, low)) => {
                assert!(high != low, "a reduced diagram has distinct children");
                assert!(backend.make_node_at(level, &high, &low).unwrap() == a);
            }
            None => assert!(backend.is_true(&a) || backend.is_false(&a)),
        }
        let level = backend.var_to_level(vars[0]);
        assert_eq!(backend.level_to_var(level), vars[0]);
    });

    let (high, low) = (backend.var(vars[2]).unwrap(), backend.var(vars[3]).unwrap());
    let level = backend.var_to_level(vars[0]);
    assert!(backend.make_node_at(level, &high, &high).unwrap() == high);
    let node = backend.make_node_at(level, &high, &low).unwrap();
    let expected = backend.ite(&backend.var(vars[0]).unwrap(), &high, &low).unwrap();
    assert!(node == expected);
}

fn check_random_cubes<L: LddBackend, B: BddBackend>(_ldd: &L, new_backend: fn() -> B) {
    let (backend, vars) = with_vars(new_backend);
    random_test(100, |rng| {
        let a = random_function(&backend, rng, &vars);
        match backend.pick_cube(&a) {
            None => assert!(backend.is_false(&a)),
            Some(bits) => {
                assert_eq!(bits.len(), NUM_VARS);
                // Every completion of the cube satisfies the function.
                let cube = backend.cube(&vars, &bits).unwrap();
                assert!(backend.is_true(&backend.imp(&cube, &a).unwrap()));
            }
        }
    });
}

fn check_add_vars<L: LddBackend, B: BddBackend>(_ldd: &L, new_backend: fn() -> B) {
    let backend = new_backend();
    assert_eq!(backend.num_vars(), 0);
    assert_eq!(backend.add_vars(vec!["a".into(), "b".into()]).unwrap(), 0..2);
    assert_eq!(backend.add_vars(vec!["c".into()]).unwrap(), 2..3);
    assert_eq!(backend.num_vars(), 3);
}
