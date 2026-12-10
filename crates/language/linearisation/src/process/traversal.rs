use std::hash::Hash;

use ahash::AHashMap;

use crate::ProcessExpression;

/// Appends the process of every instance in `expr` to `processes`, in written order.
pub fn instances<P: Copy>(expr: &ProcessExpression<P>, processes: &mut Vec<P>) {
    let mut with_arity = Vec::new();
    instances_with_arity(expr, &mut with_arity);
    processes.extend(with_arity.into_iter().map(|(process, _)| process));
}

/// Appends the process and the number of arguments of every instance in `expr` to `processes`,
/// in written order.
pub fn instances_with_arity<P: Copy>(expr: &ProcessExpression<P>, processes: &mut Vec<(P, usize)>) {
    for_each_subexpression(expr, &mut |expr| {
        if let ProcessExpression::Instance(process, arguments) = expr {
            processes.push((*process, arguments.len()));
        }
    });
}

/// Calls `f` on `expr` and on every process expression in it, in pre-order.
pub fn for_each_subexpression<P, F>(expr: &ProcessExpression<P>, f: &mut F)
where
    F: FnMut(&ProcessExpression<P>),
{
    f(expr);
    match expr {
        ProcessExpression::Action(_)
        | ProcessExpression::Instance(..)
        | ProcessExpression::Delta
        | ProcessExpression::Tau => {}
        ProcessExpression::Sum(_, body)
        | ProcessExpression::IfThen(_, body)
        | ProcessExpression::Allow(_, body)
        | ProcessExpression::Block(_, body)
        | ProcessExpression::Hide(_, body)
        | ProcessExpression::Rename(_, body)
        | ProcessExpression::Comm(_, body)
        | ProcessExpression::At(body, _)
        | ProcessExpression::Stochastic(_, _, body) => for_each_subexpression(body, f),
        ProcessExpression::Choice(lhs, rhs)
        | ProcessExpression::Seq(lhs, rhs)
        | ProcessExpression::IfThenElse(_, lhs, rhs)
        | ProcessExpression::Sync(lhs, rhs)
        | ProcessExpression::Merge(lhs, rhs)
        | ProcessExpression::LeftMerge(lhs, rhs)
        | ProcessExpression::Until(lhs, rhs) => {
            for_each_subexpression(lhs, f);
            for_each_subexpression(rhs, f);
        }
    }
}

/// `expr` with the process of every instance replaced by its image under `index`, which maps the
/// ids of one table to those of another.
///
/// # Panics
///
/// When an instance refers to a process that `index` does not map.
pub fn reindex<P, Q>(expr: &ProcessExpression<P>, index: &AHashMap<P, Q>) -> ProcessExpression<Q>
where
    P: Copy + Eq + Hash,
    Q: Copy,
{
    let process = |expr: &ProcessExpression<P>| Box::new(reindex(expr, index));
    match expr {
        ProcessExpression::Instance(process, arguments) => {
            ProcessExpression::Instance(index[process], arguments.clone())
        }
        ProcessExpression::Action(action) => ProcessExpression::Action(action.clone()),
        ProcessExpression::Delta => ProcessExpression::Delta,
        ProcessExpression::Tau => ProcessExpression::Tau,
        ProcessExpression::Sum(variables, body) => ProcessExpression::Sum(variables.clone(), process(body)),
        ProcessExpression::Choice(lhs, rhs) => ProcessExpression::Choice(process(lhs), process(rhs)),
        ProcessExpression::Seq(lhs, rhs) => ProcessExpression::Seq(process(lhs), process(rhs)),
        ProcessExpression::IfThen(condition, then) => ProcessExpression::IfThen(condition.clone(), process(then)),
        ProcessExpression::IfThenElse(condition, then, else_) => {
            ProcessExpression::IfThenElse(condition.clone(), process(then), process(else_))
        }
        ProcessExpression::Sync(lhs, rhs) => ProcessExpression::Sync(process(lhs), process(rhs)),
        ProcessExpression::Merge(lhs, rhs) => ProcessExpression::Merge(process(lhs), process(rhs)),
        ProcessExpression::LeftMerge(lhs, rhs) => ProcessExpression::LeftMerge(process(lhs), process(rhs)),
        ProcessExpression::Allow(set, body) => ProcessExpression::Allow(set.clone(), process(body)),
        ProcessExpression::Block(set, body) => ProcessExpression::Block(set.clone(), process(body)),
        ProcessExpression::Hide(set, body) => ProcessExpression::Hide(set.clone(), process(body)),
        ProcessExpression::Rename(set, body) => ProcessExpression::Rename(set.clone(), process(body)),
        ProcessExpression::Comm(set, body) => ProcessExpression::Comm(set.clone(), process(body)),
        ProcessExpression::At(body, time) => ProcessExpression::At(process(body), time.clone()),
        ProcessExpression::Until(lhs, rhs) => ProcessExpression::Until(process(lhs), process(rhs)),
        ProcessExpression::Stochastic(variables, weight, body) => {
            ProcessExpression::Stochastic(variables.clone(), weight.clone(), process(body))
        }
    }
}
