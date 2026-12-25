//! Tests that the data rewriter gives the normal forms of the engine it wraps, decides quantifiers
//! and enumerates solutions, for every kind that supports it.

use std::fmt::Write;
use std::ops::ControlFlow;

use merc_data::BinderType;
use merc_data::DataAbstraction;
use merc_data::DataExpression;
use merc_data::DataVariable;
use merc_data::Mcrl2DataSpecification;
use merc_enumerate::Outcome;
use merc_lowering::add_expression_sorts;
use merc_lowering::lower_data_specification;
use merc_lowering::lower_expression;
use merc_rewriter::DataRewriter;
use merc_rewriter::InnerDataRewriter;
use merc_rewriter::RewriterKind;
use merc_sabre::BoundRewriter;
use merc_sabre::InnerRewriter;
use merc_sabre::InnermostRewriter;
use merc_sabre::JittyRewriter;
use merc_sabre::NaiveRewriter;
use merc_sabre::RewriteSpecification;
use merc_sabre::Rewriter;
use merc_sabre::test_utility::assert_contexts_are_independent;
use merc_sabre::test_utility::create_rewrite_rule;
use merc_sabre::utilities::SliceSubstitution;
use merc_syntax::DataExpr;
use merc_syntax::SourceMap;
use merc_syntax::UntypedDataSpecification;
use merc_typecheck::DataSpecification;
use merc_typecheck::NumberEncoding;
use merc_utilities::random_test;
use rand::RngExt;
use rand::rngs::StdRng;

/// The kinds that decide quantifiers.
const DECIDING: [RewriterKind; 2] = [RewriterKind::Innermost, RewriterKind::Jitty];

/// Returns a specification that defines a constant for each of the `expressions`, with the given
/// sort, and the lowered expressions.
fn lower(sort: &str, expressions: &[String]) -> (Mcrl2DataSpecification, Vec<DataExpression>) {
    let mut source = String::new();
    for (index, expression) in expressions.iter().enumerate() {
        writeln!(source, "map goal{index}: {sort}; eqn goal{index} = {expression};").unwrap();
    }
    let untyped = UntypedDataSpecification::parse(&source).unwrap();
    let data_spec = lower_data_specification(&DataSpecification::from_untyped(untyped).unwrap());

    let lowered: Vec<DataExpression> = (0..expressions.len())
        .map(|index| {
            let name = format!("goal{index}");
            data_spec
                .equations()
                .iter()
                .find(|equation| {
                    equation
                        .lhs()
                        .protect()
                        .try_data_function_symbol()
                        .is_some_and(|symbol| symbol.name().value() == name)
                })
                .expect("every goal has an equation")
                .rhs()
                .protect()
        })
        .collect();
    (data_spec, lowered)
}

/// Returns a random closed boolean expression.
fn random_expression(rng: &mut StdRng, depth: usize) -> String {
    if depth == 0 {
        return ["true", "false"][rng.random_range(0..2)].to_string();
    }
    match rng.random_range(0..4) {
        0 => format!("!{}", random_expression(rng, depth - 1)),
        1 => {
            let operator = ["<", "<=", "=="][rng.random_range(0..3)];
            format!(
                "({} + {} {operator} {} * {})",
                rng.random_range(0..9),
                rng.random_range(0..9),
                rng.random_range(0..5),
                rng.random_range(0..5)
            )
        }
        _ => {
            let operator = ["&&", "||", "=>", "=="][rng.random_range(0..4)];
            let left = random_expression(rng, depth - 1);
            format!("({left} {operator} {})", random_expression(rng, depth - 1))
        }
    }
}

/// Every kind rewrites as the engine it wraps.
#[test]
#[cfg_attr(miri, ignore)] // Test is too slow under miri
fn test_random_rewriters_agree_with_their_engine() {
    /// Asserts that the data rewriter for `kind` agrees with `engine` on `terms`.
    fn assert_agrees(
        kind: RewriterKind,
        data_spec: &Mcrl2DataSpecification,
        engine: &mut impl Rewriter,
        terms: &[DataExpression],
    ) {
        let mut rewriter = DataRewriter::new(kind, data_spec).unwrap();
        for term in terms {
            assert_eq!(rewriter.rewrite(term), engine.rewrite(term), "{kind:?} on {term}");
        }
    }

    random_test(1, |rng| {
        let expressions: Vec<String> = (0..50).map(|_| random_expression(rng, 4)).collect();
        let (data_spec, terms) = lower("Bool", &expressions);
        let spec = RewriteSpecification::from_data_specification(&data_spec);

        let naive = NaiveRewriter::new(&spec);
        assert_agrees(
            RewriterKind::Naive,
            &data_spec,
            &mut BoundRewriter::new(&naive, &mut naive.create_context()),
            &terms,
        );
        let innermost = InnermostRewriter::new(&spec);
        let mut innermost_context = innermost.create_context();
        let mut innermost = BoundRewriter::new(&innermost, &mut innermost_context);
        assert_agrees(RewriterKind::Innermost, &data_spec, &mut innermost, &terms);
        let jitty = JittyRewriter::new(&spec);
        let mut jitty_context = jitty.create_context();
        let mut jitty = BoundRewriter::new(&jitty, &mut jitty_context);
        assert_agrees(RewriterKind::Jitty, &data_spec, &mut jitty, &terms);
        #[cfg(feature = "compiling")]
        assert_agrees(RewriterKind::InnermostCompiling, &data_spec, &mut innermost, &terms);
    });
}

/// Every kind can be built from rules only. This includes Sabre, for which building the set automaton
/// of the system defined equations takes too long.
#[test]
fn test_rewriters_from_rules() {
    let spec = RewriteSpecification::new(vec![
        create_rewrite_rule("plus(x, zero)", "x", &["x"]).unwrap(),
        create_rewrite_rule("plus(x, s(y))", "s(plus(x, y))", &["x", "y"]).unwrap(),
    ]);
    let term = |input: &str| DataExpression::from_string(input).unwrap();

    for kind in [
        RewriterKind::Naive,
        RewriterKind::Innermost,
        RewriterKind::Jitty,
        RewriterKind::Sabre,
    ] {
        let rewriter = InnerDataRewriter::from_rules(kind, &spec).unwrap();
        let mut rewriter = DataRewriter::from(rewriter);
        let result = rewriter.rewrite(&term("plus(s(zero), s(s(zero)))"));
        assert_eq!(result, term("s(s(s(zero)))"), "{kind:?}");
    }
}

/// Quantifiers with the value that they have by definition.
const QUANTIFIERS: [(&str, bool); 8] = [
    ("exists n: Nat . n == 3", true),
    ("forall n: Nat . n < 5", false),
    ("exists b: Bool . b && !b", false),
    ("forall b: Bool . b || !b", true),
    ("exists n: Nat . n < 4 && (exists m: Nat . m + m == n && m > 0)", true),
    ("forall b: Bool . exists c: Bool . b == c", true),
    ("exists c: Bool . forall b: Bool . b == c", false),
    ("!(exists p: Pos . p < 1) && (exists p: Pos . p == 1)", true),
];

/// The innermost and jitty kinds decide quantifiers, and also when threads share the rewriter.
#[test]
#[cfg_attr(miri, ignore)] // Test is too slow under miri
fn test_quantifiers_are_decided() {
    let (data_spec, terms) = lower("Bool", &QUANTIFIERS.map(|(expression, _)| expression.to_string()));

    for kind in DECIDING {
        let mut rewriter = DataRewriter::new(kind, &data_spec).unwrap();
        for ((expression, expected), term) in QUANTIFIERS.iter().zip(&terms) {
            let result = rewriter.rewrite(term);
            assert_eq!(
                result,
                DataExpression::bool_literal(*expected),
                "{kind:?} on {expression}"
            );
        }

        assert_contexts_are_independent(&InnerDataRewriter::new(kind, &data_spec).unwrap(), &terms, 4);
    }
}

/// The solutions are enumerated also when deciding the body takes a search of its own, and the
/// rewriter that the consumer gets decides quantifiers as well.
#[test]
#[cfg_attr(miri, ignore)] // Test is too slow under miri
fn test_enumerate_solutions_of_a_body_with_a_quantifier() {
    let lambda = "lambda n: Nat . n < 7 && exists m: Nat . m <= n && m + m == n".to_string();
    let (data_spec, lambdas) = lower("Nat -> Bool", &[lambda]);
    let lambda = DataAbstraction::from(lambdas[0].clone());
    let variables: Vec<DataVariable> = lambda.variables().into_iter().collect();
    let body: DataExpression = lambda.body().protect();

    for kind in DECIDING {
        let mut rewriter = DataRewriter::new(kind, &data_spec).unwrap();

        let mut solutions = Vec::new();
        let outcome: Outcome = rewriter.enumerate(&variables, &body, |_, _, solution| {
            solutions.push(solution.values()[0].to_string());
            ControlFlow::Continue(())
        });
        assert!(matches!(outcome, Outcome::Exhausted), "{kind:?} gives {outcome:?}");
        assert_eq!(
            solutions.len(),
            4,
            "0, 2, 4 and 6 are the solutions, {kind:?} gives {solutions:?}"
        );

        // The body is true for every solution.
        let outcome = rewriter.enumerate(&variables, &body, |rewriter, context, solution| {
            let sigma = SliceSubstitution::new(&variables, solution.values());
            ControlFlow::Break(rewriter.rewrite_with(context, &body, &sigma))
        });
        match outcome {
            Outcome::Stopped(value) => assert_eq!(value, DataExpression::bool_literal(true)),
            outcome => panic!("the first solution stops the search, {kind:?} gives {outcome:?}"),
        }
    }
}

/// A context keeps the elements of the finite sorts of its own rewriter. The naive rewriter itself
/// has no context, so here only the enumerator can reject it.
#[test]
#[cfg(debug_assertions)]
#[cfg_attr(miri, ignore)] // Test is too slow under miri
#[should_panic(expected = "the context belongs to another enumerator")]
fn test_context_of_another_rewriter_is_rejected() {
    let (data_spec, lambdas) = lower("Bool -> Bool", &["lambda b: Bool . b".to_string()]);
    let lambda = DataAbstraction::from(lambdas[0].clone());
    let variables: Vec<DataVariable> = lambda.variables().into_iter().collect();

    let mut context = InnerDataRewriter::new(RewriterKind::Naive, &data_spec)
        .unwrap()
        .create_context();
    let _: Outcome = InnerDataRewriter::new(RewriterKind::Naive, &data_spec)
        .unwrap()
        .enumerate(&mut context, &variables, &lambda.body().protect(), |_, _, _| {
            ControlFlow::Continue(())
        });
}

/// Without a data specification there are no sorts to enumerate, so a quantifier stays.
#[test]
fn test_quantifiers_are_left_without_a_data_specification() {
    let x = DataVariable::new("x");
    let quantifier: DataExpression =
        DataAbstraction::new(BinderType::Exists, std::slice::from_ref(&x), x.clone().into()).into();

    for kind in DECIDING {
        let mut rewriter =
            DataRewriter::from(InnerDataRewriter::from_rules(kind, &RewriteSpecification::new(vec![])).unwrap());
        assert_eq!(rewriter.rewrite(&quantifier), quantifier, "{kind:?}");
    }
}

/// Type checks the `expressions` against the specification `source`, adds their sorts to it, and
/// returns their normal forms.
fn normal_forms_of_standalone(
    kind: RewriterKind,
    source: &str,
    expressions: &[String],
    encoding: NumberEncoding,
) -> Vec<DataExpression> {
    let untyped = UntypedDataSpecification::parse(source).unwrap();
    let mut typed = DataSpecification::from_untyped_with(untyped, encoding, &mut SourceMap::new()).unwrap();
    let terms: Vec<DataExpression> = expressions
        .iter()
        .map(|expression| {
            let checked = typed
                .typecheck_expression(&DataExpr::parse(expression).unwrap())
                .unwrap();
            lower_expression(&typed, &checked)
        })
        .collect();
    add_expression_sorts(&mut typed, &terms).unwrap();
    let data_spec = lower_data_specification(&typed);
    let mut rewriter = DataRewriter::new(kind, &data_spec).unwrap();
    terms.iter().map(|term| rewriter.rewrite(term)).collect()
}

/// Asserts that every one of the `expressions` is rewritten to `true`.
fn assert_standalone_hold(source: &str, expressions: &[&str], encoding: NumberEncoding) {
    let expressions: Vec<String> = expressions.iter().map(|expression| expression.to_string()).collect();
    for kind in DECIDING {
        let results = normal_forms_of_standalone(kind, source, &expressions, encoding);
        for (expression, result) in expressions.iter().zip(results) {
            assert_eq!(
                result,
                DataExpression::bool_literal(true),
                "{expression} with {kind:?} and {encoding:?}"
            );
        }
    }
}

/// An expression is evaluated when the specification does not use its sorts.
#[test]
#[cfg_attr(miri, ignore)] // Test is too slow under miri
fn test_standalone_expression_with_unused_sorts_is_evaluated() {
    for encoding in [NumberEncoding::Binary, NumberEncoding::MachineWord] {
        assert_standalone_hold(
            "map f: Bool; eqn f = true;",
            &["3 == 3", "[1] ++ [2] == [1, 2]", "{1} == {1}", "#[true, false] == 2"],
            encoding,
        );
    }
}

/// The equations are those of the given number encoding, also when the numbers of the expression
/// do not determine it: `@c1` occurs in both encodings.
#[test]
#[cfg_attr(miri, ignore)] // Test is too slow under miri
fn test_standalone_expression_uses_the_given_encoding() {
    let results = normal_forms_of_standalone(
        RewriterKind::Innermost,
        "map f: Bool;",
        &["1 + 1".to_string()],
        NumberEncoding::Binary,
    );
    assert_eq!(results[0].to_string(), "@cDub(false, @c1)");
}

/// The recognisers, projections and comparisons of structured sorts, named or not, and the
/// equations of the user are available to the expression.
#[test]
#[cfg_attr(miri, ignore)] // Test is too slow under miri
fn test_standalone_expression_over_structured_sorts_is_evaluated() {
    assert_standalone_hold(
        "sort A = Nat; D = struct d1(p: A, q: struct e1 | e2)?r1 | d2?r2;
         map g: D; h: struct u | v;
         eqn g = d1(3, e1);",
        &[
            "p(g) == 3",
            "q(g) == e1",
            "r1(g) && !r2(g)",
            "g != d2",
            "[g, d2] . 1 == d2",
            "[e1] != [e2]",
            "[h] == [h]",
        ],
        NumberEncoding::Binary,
    );
}

/// A structured sort that is only non-empty because of a separately declared constructor does not
/// prevent an expression from being evaluated.
#[test]
#[cfg_attr(miri, ignore)] // Test is too slow under miri
fn test_standalone_expression_with_constructor_outside_the_structured_sort() {
    assert_standalone_hold(
        "sort D = struct c(D); cons e: D;",
        &["e == e", "c(e) == c(e)", "#[e, c(e)] == 2"],
        NumberEncoding::Binary,
    );
}

/// An expression has the same normal form as when an equation of the specification contains it.
#[test]
#[cfg_attr(miri, ignore)] // Test is too slow under miri
fn test_random_standalone_expression_agrees_with_specification() {
    random_test(3, |rng| {
        let list = |rng: &mut StdRng| {
            let elements: Vec<String> = (0..rng.random_range(1..4)).map(|_| random_expression(rng, 1)).collect();
            format!("[{}]", elements.join(", "))
        };
        let expressions: Vec<String> = (0..20).map(|_| format!("{} ++ {}", list(rng), list(rng))).collect();
        let (data_spec, terms) = lower("List(Bool)", &expressions);
        for kind in DECIDING {
            let mut rewriter = DataRewriter::new(kind, &data_spec).unwrap();
            let expected: Vec<DataExpression> = terms.iter().map(|term| rewriter.rewrite(term)).collect();
            assert_eq!(
                normal_forms_of_standalone(kind, "map f: Bool;", &expressions, NumberEncoding::default()),
                expected,
                "{expressions:?} with {kind:?}"
            );
        }
    });
}
