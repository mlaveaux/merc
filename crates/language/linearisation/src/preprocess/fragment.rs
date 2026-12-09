use crate::LinearisationError;
use crate::ProcessExpression;
use crate::ProcessOperator;
use crate::preprocess::ProcessTable;
use crate::preprocess::TableExpression;
use crate::process::for_each_subexpression;

/// Rejects the operators that the linearisation does not support yet, in any equation of `table`,
/// which only has the equations that are reachable from `init`.
///
/// Time, `<<`, `||_` and `dist` are rejected, and the synchronisation `|` is only supported
/// between multi-actions, as in `mcrl22lps`.
///
/// Phase 3 of the linearisation.
pub fn check_fragment(table: &ProcessTable) -> Result<(), LinearisationError> {
    for equation in &table.equations {
        let mut unsupported = None;
        for_each_subexpression(&equation.body, &mut |expr| {
            if unsupported.is_none() {
                unsupported = unsupported_operator(expr);
            }
        });

        if let Some(operator) = unsupported {
            return Err(LinearisationError::UnsupportedConstruct {
                operator,
                process: equation.name.clone(),
            });
        }
    }

    Ok(())
}

/// The operator at the root of `expr`, if it is not supported.
fn unsupported_operator(expr: &TableExpression) -> Option<ProcessOperator> {
    match expr {
        ProcessExpression::Action(_)
        | ProcessExpression::Instance(..)
        | ProcessExpression::Delta
        | ProcessExpression::Tau
        | ProcessExpression::Sum(..)
        | ProcessExpression::Choice(..)
        | ProcessExpression::Seq(..)
        | ProcessExpression::IfThen(..)
        | ProcessExpression::IfThenElse(..)
        | ProcessExpression::Allow(..)
        | ProcessExpression::Block(..)
        | ProcessExpression::Hide(..)
        | ProcessExpression::Rename(..)
        | ProcessExpression::Comm(..)
        | ProcessExpression::Merge(..) => None,
        ProcessExpression::Sync(..) => (!is_multi_action(expr)).then_some(ProcessOperator::Sync),
        ProcessExpression::LeftMerge(..) => Some(ProcessOperator::LeftMerge),
        ProcessExpression::At(..) => Some(ProcessOperator::At),
        ProcessExpression::Until(..) => Some(ProcessOperator::Until),
        ProcessExpression::Stochastic(..) => Some(ProcessOperator::Stochastic),
    }
}

/// Returns true iff `expr` is a multi-action: actions and `tau` combined with `|`.
pub fn is_multi_action(expr: &TableExpression) -> bool {
    match expr {
        ProcessExpression::Action(_) | ProcessExpression::Tau => true,
        ProcessExpression::Sync(lhs, rhs) => is_multi_action(lhs) && is_multi_action(rhs),
        _ => false,
    }
}
