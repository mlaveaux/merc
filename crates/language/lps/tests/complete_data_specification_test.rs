//! Properties of [complete_data_specification], applied after [normalise_sorts] as [read_lps] does: the user defined part of the file is
//! kept unchanged and never type checked, the system defined part covers every sort that occurs in the LPS, and every function
//! symbol that occurs in the LPS is declared with exactly the term that occurs.
//!
//! The oracle property runs on every `.lps` in `MERC_LPS_ORACLE_DIR`, and is skipped when it is not
//! set.

use std::collections::HashSet;
use std::fs::File;
use std::ops::ControlFlow;

use merc_aterm::ATerm;
use merc_data::BasicSort;
use merc_data::ContainerSortKind;
use merc_data::DataExpression;
use merc_data::DataExpressionKind;
use merc_data::DataExpressionRef;
use merc_data::DataFunctionSymbol;
use merc_data::DataVariable;
use merc_data::Mcrl2DataSpecification;
use merc_data::SortAlias;
use merc_data::SortArrow;
use merc_data::SortCons;
use merc_data::SortExpression;
use merc_data::SortStruct;
use merc_data::StructCons;
use merc_data::StructProj;
use merc_lps::LinearProcessSpecification;
use merc_lps::read_lps;
use merc_lps::transformations::complete_data_specification;
use merc_lps::transformations::normalise_sorts;
use merc_utilities::Step;
use merc_utilities::TermTraverse;

/// An LPS without summands, with the given data specification and process parameters.
fn lps(data_specification: Mcrl2DataSpecification, parameters: Vec<DataVariable>) -> LinearProcessSpecification {
    LinearProcessSpecification {
        data_specification,
        action_labels: Vec::new(),
        global_variables: Vec::new(),
        process_parameters: parameters,
        action_summands: Vec::new(),
        deadlock_summands: Vec::new(),
        initial_state: Vec::new(),
    }
}

fn basic(name: &str) -> SortExpression {
    BasicSort::new(name).into()
}

fn list(element: SortExpression) -> SortExpression {
    SortCons::new(ContainerSortKind::List, element).into()
}

fn arrow(domain: &[SortExpression], codomain: SortExpression) -> SortExpression {
    SortArrow::new(domain, &codomain).into()
}

/// A constructor of a structured sort: its name, its projections with their sorts, and its
/// recogniser.
type StructConstructor<'a> = (&'a str, &'a [(&'a str, SortExpression)], Option<&'a str>);

/// The structured sort `struct c(p: s, ...)?r | ...`.
fn structured(constructors: &[StructConstructor]) -> SortExpression {
    let constructors: Vec<StructCons> = constructors
        .iter()
        .map(|(constructor, projections, recogniser)| {
            let projections: Vec<StructProj> = projections
                .iter()
                .map(|(projection, sort)| StructProj::new(Some(projection), sort.clone()))
                .collect();
            StructCons::new(constructor, &projections, *recogniser)
        })
        .collect();
    SortStruct::new(&constructors).into()
}

/// Every function symbol that occurs in `expressions`.
fn function_symbols(expressions: &[DataExpression]) -> HashSet<DataFunctionSymbol> {
    let mut visited = HashSet::new();
    let mut symbols = HashSet::new();
    // The visit does not visit the head of an application, so it is checked for every node, and a
    // head that is not a function symbol is visited afterwards.
    let mut pending: Vec<DataExpressionRef<'_>> = expressions.iter().map(|expression| expression.copy()).collect();
    while let Some(expression) = pending.pop() {
        let _: Option<()> = expression.copy().visit_with((), |expr, kind, context| {
            if !visited.insert(expr.copy()) {
                return ControlFlow::Continue(Step::Prune);
            }
            let head = expr.data_head();
            if let DataExpressionKind::FunctionSymbol(symbol) = head.kind() {
                symbols.insert(symbol.protect());
            } else if let DataExpressionKind::Application(_) = kind {
                pending.push(head);
            }
            ControlFlow::Continue(Step::Into(context))
        });
    }
    symbols
}

/// The data expressions of the process part of `lps` and of its user defined equations.
fn data_expressions(lps: &LinearProcessSpecification) -> Vec<DataExpression> {
    let mut expressions = Vec::new();
    for equation in lps.data_specification.user_defined().equations() {
        expressions.extend(equation.condition().map(|condition| condition.protect()));
        expressions.push(equation.lhs().protect());
        expressions.push(equation.rhs().protect());
    }
    expressions.extend(lps.initial_state.iter().cloned());
    for summand in &lps.action_summands {
        expressions.push(summand.condition.clone());
        expressions.extend(summand.next_state.iter().flatten().cloned());
        expressions.extend(summand.action.time.iter().cloned());
        for action in &summand.action.actions {
            expressions.extend(action.arguments.iter().cloned());
        }
    }
    for summand in &lps.deadlock_summands {
        expressions.push(summand.condition.clone());
        expressions.extend(summand.time.iter().cloned());
    }
    expressions
}

/// The declared constructors and mappings of `data`.
fn declarations(data: &Mcrl2DataSpecification) -> HashSet<DataFunctionSymbol> {
    data.constructors().iter().chain(data.mappings()).cloned().collect()
}

fn declares(data: &Mcrl2DataSpecification, name: &str, sort: SortExpression) -> bool {
    declarations(data).contains(&DataFunctionSymbol::with_sort(name, sort.copy()))
}

#[test]
#[cfg_attr(miri, ignore)]
fn test_container_alias_and_alias_chain_are_completed_for_their_normal_form() {
    // sort A = B; B = Nat; C = List(A); map f: C -> Bool; proc P(x: C)
    let f = DataFunctionSymbol::with_sort("f", arrow(&[basic("C")], basic("Bool")).copy());
    let data = Mcrl2DataSpecification::new(
        Vec::new(),
        vec![
            SortAlias::new(BasicSort::new("A"), basic("B")),
            SortAlias::new(BasicSort::new("B"), basic("Nat")),
            SortAlias::new(BasicSort::new("C"), list(basic("A"))),
        ],
        Vec::new(),
        vec![f],
        Vec::new(),
    );
    let lps = normalise_sorts(&lps(data, vec![DataVariable::with_sort("x", basic("C").copy())]));
    let completed = complete_data_specification(&lps).expect("an alias of a container sort can be completed");

    let list_nat = list(basic("Nat"));
    assert!(declares(
        &completed,
        "f",
        arrow(std::slice::from_ref(&list_nat), basic("Bool"))
    ));
    assert!(declares(
        &completed,
        "|>",
        arrow(&[basic("Nat"), list_nat.clone()], list_nat.clone())
    ));
    assert!(
        !declarations(&completed)
            .iter()
            .any(|symbol| ATerm::from(symbol.clone()).to_string().contains("SortId(\"C\")")),
        "no system defined symbol mentions the alias name"
    );
}

#[test]
#[cfg_attr(miri, ignore)]
fn test_structured_aliases_get_their_constructors_recognisers_and_projections() {
    // sort S = struct s1 | s2?is_s2; Tree = struct leaf?is_leaf | node(left: Tree, right: Tree);
    // proc P(x: Tree, y: S)
    let tree = basic("Tree");
    let data = Mcrl2DataSpecification::new(
        Vec::new(),
        vec![
            SortAlias::new(
                BasicSort::new("S"),
                structured(&[("s1", &[], None), ("s2", &[], Some("is_s2"))]),
            ),
            SortAlias::new(
                BasicSort::new("Tree"),
                structured(&[
                    ("leaf", &[], Some("is_leaf")),
                    ("node", &[("left", tree.clone()), ("right", tree.clone())], None),
                ]),
            ),
        ],
        Vec::new(),
        Vec::new(),
        Vec::new(),
    );
    let lps = normalise_sorts(&lps(
        data,
        vec![
            DataVariable::with_sort("x", tree.copy()),
            DataVariable::with_sort("y", basic("S").copy()),
        ],
    ));
    let completed = complete_data_specification(&lps).expect("structured aliases can be completed");

    assert!(declares(&completed, "s1", basic("S")));
    assert!(declares(&completed, "is_s2", arrow(&[basic("S")], basic("Bool"))));
    assert!(declares(&completed, "leaf", tree.clone()));
    assert!(declares(
        &completed,
        "node",
        arrow(&[tree.clone(), tree.clone()], tree.clone())
    ));
    assert!(declares(
        &completed,
        "is_leaf",
        arrow(std::slice::from_ref(&tree), basic("Bool"))
    ));
    assert!(declares(
        &completed,
        "left",
        arrow(std::slice::from_ref(&tree), tree.clone())
    ));
    assert!(
        !completed.equations().is_empty(),
        "the equations of the structured sorts are generated"
    );
}

#[test]
#[cfg_attr(miri, ignore)]
fn test_user_defined_part_is_kept_and_not_type_checked() {
    // A user mapping of the system sort `@word`, which the type checker would reject as a user
    // declaration, and a constructor that is also system defined.
    let word = DataFunctionSymbol::with_sort("@one_word", basic("@word").copy());
    let truth = DataFunctionSymbol::with_sort("true", basic("Bool").copy());
    let data = Mcrl2DataSpecification::new(
        Vec::new(),
        Vec::new(),
        vec![truth.clone()],
        vec![word.clone()],
        Vec::new(),
    );
    let lps = normalise_sorts(&lps(data, vec![DataVariable::with_sort("x", basic("Bool").copy())]));
    let completed = complete_data_specification(&lps).expect("the user defined part is never rejected");

    assert_eq!(completed.mappings()[0], word, "the user defined mappings come first");
    assert_eq!(
        completed
            .constructors()
            .iter()
            .filter(|symbol| **symbol == truth)
            .count(),
        1,
        "a constructor that is user and system defined occurs once"
    );
}

/// For `A0 = Nat` and `A(i+1) = A(i) -> A(i)`, the expansion of `A(n)` is a tree of size `2^n`
/// but a term with only `n + 1` distinct subterms, which normalising has to reach without
/// unfolding the tree.
#[test]
#[cfg_attr(miri, ignore)] // Too slow under miri.
fn test_shared_alias_definitions_are_expanded_once() {
    let depth = 64;
    let name = |i: usize| basic(&format!("A{i}"));
    let aliases = (0..=depth)
        .map(|i| {
            let reference = if i == 0 {
                basic("Nat")
            } else {
                arrow(&[name(i - 1), name(i - 1)], name(i - 1))
            };
            SortAlias::new(BasicSort::new(format!("A{i}").as_str()), reference)
        })
        .collect();
    let data = Mcrl2DataSpecification::new(Vec::new(), aliases, Vec::new(), Vec::new(), Vec::new());
    let lps = normalise_sorts(&lps(data, vec![DataVariable::with_sort("x", name(depth).copy())]));

    let mut expected = basic("Nat");
    for _ in 0..depth {
        expected = arrow(&[expected.clone(), expected.clone()], expected);
    }
    assert_eq!(lps.process_parameters[0].sort().protect(), expected);
}

/// In `A = List(struct c(next: A))` the alias is reached again inside its own expansion, where it
/// is kept as a name, also when it is reached through another alias `B = A`.
#[test]
#[cfg_attr(miri, ignore)] // Too slow under miri.
fn test_alias_recursion_through_inline_struct_keeps_the_name() {
    let recursive = list(structured(&[("c", &[("next", basic("A"))], None)]));
    let data = Mcrl2DataSpecification::new(
        Vec::new(),
        vec![
            SortAlias::new(BasicSort::new("A"), recursive.clone()),
            SortAlias::new(BasicSort::new("B"), basic("A")),
        ],
        Vec::new(),
        Vec::new(),
        Vec::new(),
    );
    let lps = normalise_sorts(&lps(
        data,
        vec![
            DataVariable::with_sort("x", basic("A").copy()),
            DataVariable::with_sort("y", basic("B").copy()),
        ],
    ));

    assert_eq!(lps.process_parameters[0].sort().protect(), recursive);
    assert_eq!(lps.process_parameters[1].sort().protect(), recursive);
}

#[test]
#[cfg_attr(miri, ignore)]
fn test_undeclared_sort_cannot_be_completed() {
    let lps = normalise_sorts(&lps(
        Mcrl2DataSpecification::default(),
        vec![DataVariable::with_sort("x", basic("Undeclared").copy())],
    ));
    assert!(complete_data_specification(&lps).is_err());
}

#[test]
#[cfg_attr(miri, ignore)]
fn test_mcrl2_every_occurring_function_symbol_is_declared() {
    let Some(directory) = std::env::var_os("MERC_LPS_ORACLE_DIR") else {
        println!("Skipping test: MERC_LPS_ORACLE_DIR not set");
        return;
    };

    let mut paths: Vec<_> = std::fs::read_dir(directory)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|extension| extension == "lps"))
        .collect();
    paths.sort();

    let mut failures = Vec::new();
    for path in paths {
        let name = path.file_name().unwrap().to_string_lossy().to_string();
        let lps = match read_lps(File::open(&path).unwrap()) {
            Ok(lps) => lps,
            // A specification that cannot be completed is a failure, an unsupported LPS is not.
            Err(error) if error.to_string().contains("cannot be completed") => {
                failures.push(format!("{name}: {error}"));
                continue;
            }
            Err(error) => {
                println!("{name}: skipped, cannot be read: {error}");
                continue;
            }
        };

        let declared = declarations(&lps.data_specification);
        let mut missing: Vec<String> = function_symbols(&data_expressions(&lps))
            .into_iter()
            .filter(|symbol| !declared.contains(symbol))
            .map(|symbol| symbol.to_string())
            .collect();
        missing.sort();
        println!("{name}: {} undeclared", missing.len());
        if !missing.is_empty() {
            failures.push(format!("{name}: {}", missing.join(", ")));
        }
    }

    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
