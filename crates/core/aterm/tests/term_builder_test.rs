//! Regression tests for defects in `aterm_builder.rs` (`TermBuilder` / `apply`).

use std::cell::Cell;

use merc_aterm::ATerm;
use merc_aterm::ATermInt;
use merc_aterm::ApplyContext;
use merc_aterm::Symb;
use merc_aterm::Symbol;
use merc_aterm::Term;
use merc_aterm::TermBuilder;
use merc_aterm::Yield;
use merc_aterm::apply;
use merc_aterm::apply_with;
use merc_aterm::storage::THREAD_TERM_POOL;
use merc_aterm::storage::ThreadTermPool;
use merc_utilities::random_test;
use rand::RngExt;

/// `apply` documents that a subterm for which the function returns `None` is
/// kept. Due to maximal sharing this means that a function returning `None`
/// everywhere must be the identity, including for integer subterms, whose
/// value lives in the term's annotation rather than in its symbol or
/// arguments.
#[test]
fn test_apply_identity_keeps_int_terms() {
    let int: ATerm = ATermInt::new(42).into();
    let t = ATerm::with_args(&Symbol::new("f_builder_test", 1), &[int.copy()]);

    let result = THREAD_TERM_POOL.with(|tp| apply(tp, &t, &|_: &ThreadTermPool, _: &ATerm| None));

    assert_eq!(
        result, t,
        "apply without substitutions must keep every subterm, including integer terms"
    );
}

/// A failed evaluation must not poison the builder: a subsequent `evaluate`
/// on the same builder has to produce the correct result.
#[test]
fn test_builder_usable_after_error() {
    THREAD_TERM_POOL.with(|tp| {
        let mut builder = TermBuilder::<ATerm, Symbol>::new();

        let a = ATerm::constant(&Symbol::new("a_builder_test", 0));
        let b = ATerm::constant(&Symbol::new("b_builder_test", 0));
        let f_ab = ATerm::with_args(&Symbol::new("f_builder_test", 2), &[a.copy(), b.copy()]);

        // The first evaluation fails when it reaches subterm `a`.
        let result = builder.evaluate(
            tp,
            f_ab.clone(),
            |_tp, args, t| {
                if t == a {
                    Err(merc_utilities::MercError::from("transformer rejects a"))
                } else if t.get_head_symbol().arity() == 0 {
                    Ok(Yield::Term(t))
                } else {
                    for arg in t.arguments() {
                        args.push(arg.protect());
                    }
                    Ok(Yield::Construct(t.get_head_symbol().protect()))
                }
            },
            |tp, symbol, args| Ok(tp.create_term_iter(&symbol, args)),
        );
        assert!(result.is_err(), "the first evaluation should fail");

        // Reusing the builder must give the correct result for a fresh input.
        let c = ATerm::constant(&Symbol::new("c_builder_test", 0));
        let result = builder
            .evaluate(
                tp,
                c.clone(),
                |_tp, _args, t| Ok(Yield::Term(t)),
                |tp, symbol, args| Ok(tp.create_term_iter(&symbol, args)),
            )
            .expect("the second evaluation should succeed");

        assert_eq!(
            result, c,
            "a builder reused after an error must produce the correct term"
        );
    });
}

/// Replaces `a` by `b` and `g(b)` by `a`, top-down as [apply] does.
fn replace(_: &ThreadTermPool, t: &ATerm) -> Option<ATerm> {
    let a = ATerm::constant(&Symbol::new("a", 0));
    let b = ATerm::constant(&Symbol::new("b", 0));
    if *t == a {
        Some(b)
    } else if t.get_head_symbol().name() == "g" && t.arg(0).protect() == b {
        Some(a)
    } else {
        None
    }
}

/// The definition of [apply]: the function where it applies, and otherwise the head symbol with
/// the arguments transformed.
fn apply_by_definition(tp: &ThreadTermPool, t: &ATerm) -> ATerm {
    replace(tp, t).unwrap_or_else(|| {
        let arguments: Vec<ATerm> = t
            .arguments()
            .map(|argument| apply_by_definition(tp, &argument.protect()))
            .collect();
        ATerm::with_args(&t.get_head_symbol().protect(), &arguments).protect()
    })
}

/// A term over `f/2`, `g/1`, `a` and `b` in which subterms are shared.
fn random_shared_term(rng: &mut impl RngExt) -> ATerm {
    let f = Symbol::new("f", 2);
    let g = Symbol::new("g", 1);
    let mut terms = vec![
        ATerm::constant(&Symbol::new("a", 0)),
        ATerm::constant(&Symbol::new("b", 0)),
    ];
    for _ in 0..rng.random_range(0..20) {
        let (left, right) = (
            terms[rng.random_range(0..terms.len())].clone(),
            terms[rng.random_range(0..terms.len())].clone(),
        );
        let term = if rng.random_bool(0.5) {
            ATerm::with_args(&f, &[left, right]).protect()
        } else {
            ATerm::with_args(&g, &[left]).protect()
        };
        terms.push(term);
    }
    terms.pop().expect("there are at least two terms")
}

#[test]
#[cfg_attr(miri, ignore)] // Too slow under miri, see test_apply_calls_function_once_per_distinct_subterm.
fn test_apply_satisfies_its_definition() {
    random_test(100, |rng| {
        let t = random_shared_term(rng);
        THREAD_TERM_POOL.with(|tp| {
            assert_eq!(apply(tp, &t, &replace), apply_by_definition(tp, &t), "for {t}");
        });
    });
}

/// In `t(n+1) = f(t(n), t(n))` over `t(0) = a` there are `n + 1` distinct subterms, but `2^(n+1) - 1`
/// subterms in the tree it unfolds to.
#[test]
fn test_apply_calls_function_once_per_distinct_subterm() {
    let f = Symbol::new("f", 2);
    let depth = 64;
    let mut t = ATerm::constant(&Symbol::new("a", 0));
    for _ in 0..depth {
        t = ATerm::with_args(&f, &[t.clone(), t]).protect();
    }

    let calls = Cell::new(0usize);
    let result = THREAD_TERM_POOL.with(|tp| {
        apply(tp, &t, &|tp, subterm| {
            calls.set(calls.get() + 1);
            replace(tp, subterm)
        })
    });

    assert_eq!(calls.get(), depth + 1);
    let mut expected = ATerm::constant(&Symbol::new("b", 0));
    for _ in 0..depth {
        expected = ATerm::with_args(&f, &[expected.clone(), expected]).protect();
    }
    assert_eq!(result, expected);
}

/// A context gives the results of [apply] and remembers them over calls, until it is cleared.
#[test]
#[cfg_attr(miri, ignore)] // Too slow under miri, see test_apply_calls_function_once_per_distinct_subterm.
fn test_apply_with_context_reuses_results_until_cleared() {
    random_test(100, |rng| {
        let terms = [random_shared_term(rng), random_shared_term(rng)];
        THREAD_TERM_POOL.with(|tp| {
            let calls = Cell::new(0usize);
            let counted = |tp: &ThreadTermPool, subterm: &ATerm| {
                calls.set(calls.get() + 1);
                replace(tp, subterm)
            };

            let mut context = ApplyContext::new();
            for t in &terms {
                assert_eq!(
                    apply_with(&mut context, tp, t, &counted),
                    apply(tp, t, &replace),
                    "for {t}"
                );
            }

            // Every subterm has been seen, so nothing is transformed again.
            let seen = calls.get();
            for t in &terms {
                apply_with(&mut context, tp, t, &counted);
            }
            assert_eq!(calls.get(), seen);

            context.clear();
            assert_eq!(
                apply_with(&mut context, tp, &terms[0], &counted),
                apply(tp, &terms[0], &replace)
            );
            assert!(calls.get() > seen);
        });
    });
}
