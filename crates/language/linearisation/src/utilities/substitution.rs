use ahash::AHashMap;
use ahash::AHashSet;
use merc_aterm::Term;
use merc_data::DataAbstraction;
use merc_data::DataApplication;
use merc_data::DataExpression;
use merc_data::DataExpressionKind;
use merc_data::DataExpressionRef;
use merc_data::DataVariable;
use merc_data::DataWhereClause;
use merc_data::DataWhrDecl;
use merc_lps::Action;
use merc_lps::MultiAction;

use crate::ProcessExpression;
use crate::utilities::Naming;
use crate::utilities::free_variables;

/// A substitution of data expressions for variables.
///
/// Unlike `merc_sabre::utilities::apply_substitution`, this is defined on binders and where
/// clauses: a bound variable that occurs in the image of a substituted variable is renamed apart
/// with [Naming].
#[derive(Clone, Default)]
pub struct Substitution {
    map: AHashMap<DataVariable, DataExpression>,
}

impl Substitution {
    /// The substitution that maps every variable in `variables` to the expression at the same
    /// position in `values`.
    pub fn from_pairs<'a, V, E>(variables: V, values: E) -> Self
    where
        V: IntoIterator<Item = &'a DataVariable>,
        E: IntoIterator<Item = DataExpression>,
    {
        let map = variables.into_iter().cloned().zip(values).collect();
        Self { map }
    }

    /// Maps `variable` to `value`, replacing an earlier image of `variable`.
    pub fn insert(&mut self, variable: DataVariable, value: DataExpression) {
        self.map.insert(variable, value);
    }

    /// Returns true iff the substitution is the identity.
    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    /// The variables that occur free in the image of a variable.
    fn range(&self) -> AHashSet<DataVariable> {
        let mut range = AHashSet::new();
        for value in self.map.values() {
            free_variables(value, &mut range);
        }
        range
    }

    /// The substitution under a binder of `bound`: the bound variables are removed from the
    /// domain, and every bound variable that occurs in the range is renamed to a fresh variable.
    /// Returns the substitution and the variables that the binder binds instead.
    fn under_binder(&self, bound: &[DataVariable], names: &mut Naming) -> (Substitution, Vec<DataVariable>) {
        let mut inner = self.clone();
        for variable in bound {
            inner.map.remove(variable);
        }
        if inner.is_empty() {
            return (inner, bound.to_vec());
        }

        let range = inner.range();
        let renamed = bound
            .iter()
            .map(|variable| {
                if range.contains(variable) {
                    let fresh = names.bound(variable);
                    inner.map.insert(variable.clone(), fresh.clone().into());
                    fresh
                } else {
                    variable.clone()
                }
            })
            .collect();
        (inner, renamed)
    }

    /// Applies the substitution to `expr`.
    pub fn apply(&self, expr: &DataExpression, names: &mut Naming) -> DataExpression {
        if self.is_empty() {
            return expr.clone();
        }
        self.apply_ref(&expr.copy(), names)
    }

    /// Applies the substitution to the term `expr`.
    fn apply_ref(&self, expr: &DataExpressionRef<'_>, names: &mut Naming) -> DataExpression {
        match expr.kind() {
            DataExpressionKind::Variable(variable) => self
                .map
                .get(&variable.protect())
                .cloned()
                .unwrap_or_else(|| expr.protect()),
            DataExpressionKind::FunctionSymbol(_) | DataExpressionKind::MachineNumber(_) => expr.protect(),
            DataExpressionKind::Application(application) => {
                let head = self.apply_ref(&DataExpressionRef::from(application.arg(0)), names);
                let arguments: Vec<DataExpression> = application
                    .data_arguments()
                    .map(|argument| self.apply_ref(&DataExpressionRef::from(argument), names))
                    .collect();
                DataApplication::with_args(&head, &arguments).into()
            }
            DataExpressionKind::Abstraction(abstraction) => {
                let bound: Vec<DataVariable> = abstraction.variables().iter().collect();
                let (inner, bound) = self.under_binder(&bound, names);
                let body = inner.apply_ref(&abstraction.body(), names);
                DataAbstraction::new(abstraction.binder_type(), &bound, body).into()
            }
            DataExpressionKind::WhereClause(clause) => {
                let declarations: Vec<DataWhrDecl> = clause.declarations().iter().collect();
                let bound: Vec<DataVariable> = declarations
                    .iter()
                    .map(|declaration| declaration.variable().protect())
                    .collect();
                let (inner, bound) = self.under_binder(&bound, names);
                let body = inner.apply_ref(&clause.body(), names);
                let declarations: Vec<DataWhrDecl> = declarations
                    .iter()
                    .zip(bound)
                    .map(|(declaration, variable)| {
                        DataWhrDecl::new(variable, self.apply_ref(&declaration.expression(), names))
                    })
                    .collect();
                DataWhereClause::new(body, &declarations).into()
            }
        }
    }

    /// Applies the substitution to the arguments of `action`.
    pub fn apply_action(&self, action: &Action, names: &mut Naming) -> Action {
        Action::new(action.label.clone(), self.apply_all(&action.arguments, names))
    }

    /// Applies the substitution to the arguments of every action of the untimed `action`. The
    /// result need not be sorted, since the order of the actions depends on their arguments.
    pub fn apply_multi_action(&self, action: &MultiAction, names: &mut Naming) -> MultiAction {
        debug_assert!(action.time.is_none(), "the multi-action is timed");
        MultiAction::untimed(
            action
                .actions
                .iter()
                .map(|action| self.apply_action(action, names))
                .collect(),
        )
    }

    /// Applies the substitution to every expression in `exprs`.
    pub fn apply_all(&self, exprs: &[DataExpression], names: &mut Naming) -> Vec<DataExpression> {
        exprs.iter().map(|expr| self.apply(expr, names)).collect()
    }

    /// Applies the substitution to the data expressions of the process expression `expr`. A `sum`
    /// is treated as a binder.
    pub fn apply_process<P: Copy>(&self, expr: &ProcessExpression<P>, names: &mut Naming) -> ProcessExpression<P> {
        if self.is_empty() {
            return expr.clone();
        }

        let process = |expr: &ProcessExpression<P>, names: &mut Naming| Box::new(self.apply_process(expr, names));
        match expr {
            ProcessExpression::Action(action) => ProcessExpression::Action(self.apply_action(action, names)),
            ProcessExpression::Instance(process, arguments) => {
                ProcessExpression::Instance(*process, self.apply_all(arguments, names))
            }
            ProcessExpression::Delta => ProcessExpression::Delta,
            ProcessExpression::Tau => ProcessExpression::Tau,
            ProcessExpression::Sum(variables, body) => {
                let (inner, variables) = self.under_binder(variables, names);
                ProcessExpression::Sum(variables, Box::new(inner.apply_process(body, names)))
            }
            ProcessExpression::Stochastic(variables, weight, body) => {
                let (inner, variables) = self.under_binder(variables, names);
                ProcessExpression::Stochastic(
                    variables,
                    inner.apply(weight, names),
                    Box::new(inner.apply_process(body, names)),
                )
            }
            ProcessExpression::Choice(lhs, rhs) => ProcessExpression::Choice(process(lhs, names), process(rhs, names)),
            ProcessExpression::Seq(lhs, rhs) => ProcessExpression::Seq(process(lhs, names), process(rhs, names)),
            ProcessExpression::Sync(lhs, rhs) => ProcessExpression::Sync(process(lhs, names), process(rhs, names)),
            ProcessExpression::Merge(lhs, rhs) => ProcessExpression::Merge(process(lhs, names), process(rhs, names)),
            ProcessExpression::LeftMerge(lhs, rhs) => {
                ProcessExpression::LeftMerge(process(lhs, names), process(rhs, names))
            }
            ProcessExpression::Until(lhs, rhs) => ProcessExpression::Until(process(lhs, names), process(rhs, names)),
            ProcessExpression::IfThen(condition, then) => {
                ProcessExpression::IfThen(self.apply(condition, names), process(then, names))
            }
            ProcessExpression::IfThenElse(condition, then, else_) => ProcessExpression::IfThenElse(
                self.apply(condition, names),
                process(then, names),
                process(else_, names),
            ),
            ProcessExpression::Allow(set, body) => ProcessExpression::Allow(set.clone(), process(body, names)),
            ProcessExpression::Block(set, body) => ProcessExpression::Block(set.clone(), process(body, names)),
            ProcessExpression::Hide(set, body) => ProcessExpression::Hide(set.clone(), process(body, names)),
            ProcessExpression::Rename(set, body) => ProcessExpression::Rename(set.clone(), process(body, names)),
            ProcessExpression::Comm(set, body) => ProcessExpression::Comm(set.clone(), process(body, names)),
            ProcessExpression::At(body, time) => ProcessExpression::At(process(body, names), self.apply(time, names)),
        }
    }
}

#[cfg(test)]
mod tests {
    use merc_data::BinderType;
    use merc_data::SortExpression;

    use super::*;

    fn variable(name: &str) -> DataVariable {
        DataVariable::with_sort(name, SortExpression::bool().copy())
    }

    #[test]
    fn test_substitution_avoids_capture() {
        let (x, y) = (variable("x"), variable("y"));
        // forall y. x && y
        let body = DataExpression::and(&x.clone().into(), &y.clone().into());
        let expr: DataExpression = DataAbstraction::new(BinderType::Forall, std::slice::from_ref(&y), body).into();

        let mut names = Naming::avoiding(["x".to_string(), "y".to_string()]);
        let sigma = Substitution::from_pairs([&x], [y.clone().into()]);
        let result = sigma.apply(&expr, &mut names);

        // The bound y is renamed, so the substituted y stays free.
        let mut free = AHashSet::new();
        free_variables(&result, &mut free);
        assert_eq!(free, AHashSet::from_iter([y]));
    }

    #[test]
    fn test_substitution_respects_shadowing() {
        let x = variable("x");
        let expr: DataExpression = DataAbstraction::new(
            BinderType::Exists,
            std::slice::from_ref(&x),
            DataExpression::from(x.clone()),
        )
        .into();

        let mut names = Naming::avoiding(["x".to_string()]);
        let sigma = Substitution::from_pairs([&x], [DataExpression::bool_literal(true)]);
        assert_eq!(sigma.apply(&expr, &mut names), expr);
    }
}
