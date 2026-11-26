//! Hand-written tests of [lower_process_specification].

use merc_data::DataExpression;
use merc_data::DataVariable;
use merc_data::SortExpression;
use merc_linearisation::Mcrl2ProcessSpecification;
use merc_linearisation::ProcessExpression;
use merc_linearisation::lower_process_specification;
use merc_process::ProcessSpecification;
use merc_sabre::InnermostRewriter;
use merc_sabre::RewriteEngine;
use merc_sabre::RewriteSpecification;
use merc_syntax::UntypedProcessSpecification;
use test_case::test_case;

fn lower(text: &str) -> Mcrl2ProcessSpecification {
    let spec = UntypedProcessSpecification::parse(text).expect("the specification should parse");
    let spec = ProcessSpecification::from_untyped(spec).expect("the specification should type check");
    let lowered = lower_process_specification(&spec);
    assert!(lowered.is_well_sorted(), "not well sorted:\n{lowered}");
    lowered
}

/// The arguments of the process instance `expr`.
fn instance(expr: &ProcessExpression) -> (usize, &[DataExpression]) {
    match expr {
        ProcessExpression::Instance(process, arguments) => (*process, arguments),
        _ => panic!("{expr:?} is not a process instance"),
    }
}

#[test]
#[cfg_attr(miri, ignore)] // pest calls into psm, which miri does not support.
fn test_coercion_to_parameter_sort() {
    let spec = lower("act a: Nat; proc P(n: Nat) = a(n) . P(0); init P(1);");

    let (_, arguments) = instance(&spec.init);
    assert_eq!(arguments[0].data_sort(), SortExpression::nat());

    let ProcessExpression::Seq(action, next) = &spec.equations[0].body else {
        panic!("expected a sequence");
    };
    let ProcessExpression::Action(action) = &**action else {
        panic!("expected an action");
    };
    assert_eq!(action.arguments[0].data_sort(), SortExpression::nat());
    assert_eq!(instance(next).1[0].data_sort(), SortExpression::nat());
}

#[test]
#[cfg_attr(miri, ignore)]
fn test_overloaded_process() {
    let spec = lower("act a; proc P(n: Nat) = a . P(n); P(b: Bool) = a . P(!b); init P(true);");

    assert_eq!(spec.equations.len(), 2);
    assert_eq!(instance(&spec.init).0, 1);
    assert_eq!(spec.equations[1].parameters[0].sort(), SortExpression::bool().copy());
}

#[test]
#[cfg_attr(miri, ignore)]
fn test_assignment_notation() {
    let spec = lower("act a; proc P(x: Nat, y: Bool) = a . P(y = false) + a . P(); init P(1, true);");

    let ProcessExpression::Choice(lhs, rhs) = &spec.equations[0].body else {
        panic!("expected a choice");
    };
    let next = |expr: &ProcessExpression| match expr {
        ProcessExpression::Seq(_, next) => instance(next).1.to_vec(),
        _ => panic!("expected a sequence"),
    };

    let x: DataExpression = DataVariable::with_sort("x", SortExpression::nat().copy()).into();
    let y: DataExpression = DataVariable::with_sort("y", SortExpression::bool().copy()).into();
    assert_eq!(next(lhs), vec![x.clone(), DataExpression::bool_literal(false)]);
    // `P()` keeps every parameter.
    assert_eq!(next(rhs), vec![x, y]);
}

#[test]
#[cfg_attr(miri, ignore)]
fn test_globals_and_binders() {
    let spec = lower("act a: Nat; glob g: Nat; proc P(n: Nat) = sum m: Pos. a(m) . P(g); init P(g);");

    assert_eq!(
        spec.global_variables,
        vec![DataVariable::with_sort("g", SortExpression::nat().copy())]
    );
    let ProcessExpression::Sum(variables, _) = &spec.equations[0].body else {
        panic!("expected a sum");
    };
    assert_eq!(variables[0].sort(), SortExpression::pos().copy());
}

#[test]
#[cfg_attr(miri, ignore)]
fn test_specification_without_init() {
    let spec = lower("act a; proc P = a . P;");
    assert_eq!(spec.init, ProcessExpression::Delta);
}

/// Sorts and operations that only occur in the process part must be in the lowered data
/// specification as well, so that a condition over them rewrites to `true`.
///
/// A function update is not tested: the rewriter does not support the application of an
/// application, such as `f[1 -> 2](1)`.
#[test_case("[1, 2] ++ [3] == [1, 2, 3]" ; "list")]
#[test_case("{true} + {false} == {false, true}" ; "set")]
#[test_case("count(2, {1: 2, 2: 3}) == 3" ; "bag")]
#[cfg_attr(miri, ignore)]
fn test_process_only_sorts(condition: &str) {
    let spec = lower(&format!("init ({condition}) -> tau;"));
    let ProcessExpression::IfThen(condition, _) = &spec.init else {
        panic!("expected a condition");
    };

    let mut rewriter = InnermostRewriter::new(&RewriteSpecification::from_data_specification(&spec.data_specification));
    assert_eq!(rewriter.rewrite(condition), DataExpression::bool_literal(true));
}
