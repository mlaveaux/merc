use ahash::AHashSet;
use merc_aterm::Term;
use merc_data::DataEquation;
use merc_data::DataExpression;
use merc_data::DataExpressionKind;
use merc_data::DataExpressionRef;
use merc_data::DataFunctionSymbol;
use merc_data::DataVariable;
use merc_data::Mcrl2DataSpecification;
use merc_lps::ActionSummand;
use merc_lps::DeadlockSummand;
use merc_lps::LinearProcessSpecification;

use crate::LineariseOptions;
use crate::Mcrl2ProcessSpecification;
use crate::linear::LinearProcess;

/// Phase 11 of the linearisation: the linear process specification of `process`, with the data
/// specification and the action labels of `spec`. Its global variables are those of `spec` and
/// the don't-care variables of `process`; Phase 12 removes the ones that do not occur. With
/// [LineariseOptions::keep_deadlock_summand] it has the summand `true -> delta`, as `mcrl22lps`
/// gives without `-D`.
///
/// The clustering of Phase 10 introduces `if` on sorts for which the data specification of
/// `spec` may have no equations, since the type checker only instantiates `if` for the sorts that
/// the specification uses, and the control parameters are of sort `Pos` even when it is not;
/// the missing equations are added, see [with_conditionals].
pub fn specification(
    spec: &Mcrl2ProcessSpecification,
    process: LinearProcess,
    options: &LineariseOptions,
) -> LinearProcessSpecification {
    debug_assert!(process.is_well_formed(), "the linear process is not well formed");
    let deadlock_summands = if options.keep_deadlock_summand {
        vec![DeadlockSummand {
            summation_variables: Vec::new(),
            condition: DataExpression::bool_literal(true),
            time: None,
        }]
    } else {
        Vec::new()
    };

    LinearProcessSpecification {
        data_specification: with_conditionals(&spec.data_specification, &process.action_summands),
        action_labels: spec.action_labels.iter().cloned().chain(process.terminate).collect(),
        global_variables: spec
            .global_variables
            .iter()
            .chain(&process.dont_care)
            .cloned()
            .collect(),
        process_parameters: process.parameters,
        action_summands: process.action_summands,
        deadlock_summands,
        initial_state: process.initial_state,
    }
}

/// `data` with the mapping `if: Bool # S # S -> S` and the equations `if(true, x, y) = x` and
/// `if(false, x, y) = y` for every `if` that occurs in `summands` and has no equations in `data`.
fn with_conditionals(data: &Mcrl2DataSpecification, summands: &[ActionSummand]) -> Mcrl2DataSpecification {
    // The `if` symbols of the summands, with the sort of their branches.
    let mut used: Vec<(DataFunctionSymbol, merc_data::SortExpression)> = Vec::new();
    let mut seen: AHashSet<DataExpression> = AHashSet::new();
    let mut stack: Vec<DataExpression> = summands
        .iter()
        .flat_map(|summand| {
            std::iter::once(summand.condition.clone())
                .chain(
                    summand
                        .action
                        .actions
                        .iter()
                        .flat_map(|action| action.arguments.iter().cloned()),
                )
                .chain(summand.action.time.iter().cloned())
                .chain(summand.next_state.iter().flatten().cloned())
        })
        .collect();
    while let Some(expression) = stack.pop() {
        if !seen.insert(expression.clone()) {
            continue;
        }
        if let DataExpressionKind::Application(application) = expression.kind() {
            let head = DataExpressionRef::from(application.arg(0));
            if let DataExpressionKind::FunctionSymbol(symbol) = head.kind()
                && symbol.name().value() == "if"
                && expression.data_arguments().count() == 3
            {
                let symbol = symbol.protect();
                if !used.iter().any(|(other, _)| *other == symbol) {
                    used.push((symbol, expression.data_sort()));
                }
            }
            stack.extend(expression.data_arguments().map(|argument| argument.protect()));
        }
    }

    let defined = |symbol: &DataFunctionSymbol| {
        data.equations().iter().any(|equation| match equation.lhs().kind() {
            DataExpressionKind::Application(application) => matches!(
                DataExpressionRef::from(application.arg(0)).kind(),
                DataExpressionKind::FunctionSymbol(head) if head.protect() == *symbol
            ),
            _ => false,
        })
    };
    let missing: Vec<&(DataFunctionSymbol, merc_data::SortExpression)> =
        used.iter().filter(|(symbol, _)| !defined(symbol)).collect();
    if missing.is_empty() {
        return data.clone();
    }

    let mut mappings = data.mappings().to_vec();
    let mut equations = data.equations().to_vec();
    for (symbol, sort) in missing {
        let x = DataVariable::with_sort("x", sort.copy());
        let y = DataVariable::with_sort("y", sort.copy());
        let (x_value, y_value): (DataExpression, DataExpression) = (x.clone().into(), y.clone().into());
        for (condition, result) in [(true, &x_value), (false, &y_value)] {
            let lhs = DataExpression::if_then_else(sort, &DataExpression::bool_literal(condition), &x_value, &y_value);
            equations.push(DataEquation::new(&[x.clone(), y.clone()], None, lhs, result.clone()));
        }
        if !mappings.contains(symbol) {
            mappings.push(symbol.clone());
        }
    }
    Mcrl2DataSpecification::new(
        data.sorts().to_vec(),
        data.aliases().to_vec(),
        data.constructors().to_vec(),
        mappings,
        equations,
    )
}
