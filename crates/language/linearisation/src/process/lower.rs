use merc_aterm::ATermString;
use merc_data::DataExpression;
use merc_data::DataVariable;
use merc_lowering::lower_data_specification_with;
use merc_lowering::lower_expression_against;
use merc_lowering::lower_resolved_sort;
use merc_lps::Action;
use merc_lps::ActionLabel;
use merc_process::BodyTyping;
use merc_process::CheckedExpression;
use merc_process::NodeTyping;
use merc_process::ProcessSpecification;
use merc_process::ProcessTyping;
use merc_syntax::ActionName;
use merc_syntax::IdDecl;
use merc_syntax::ProcExprBinaryOp;
use merc_syntax::ProcessExpr;
use merc_syntax::ProcessExprKind;
use merc_typecheck::DataSpecification;
use merc_typecheck::internal::ResolvedSortId;
use merc_typecheck::internal::expression_typing;

use crate::CommunicationExpression;
use crate::Mcrl2ProcessSpecification;
use crate::MultiActionName;
use crate::ProcessEquation;
use crate::ProcessExpression;
use crate::ProcessId;
use crate::RenameExpression;

/// Lowers the process declarations and `init` of a type checked specification, together with its
/// data specification, to typed terms:
///
/// - every action and process instance refers to the overload that the type checker resolved;
/// - an instance in assignment notation `P(x = e)` becomes positional, where every parameter
///   that is not assigned keeps its value;
/// - every data expression is coerced to the sort that its context expects, so `P(0)` with
///   `P(n: Nat)` gets the argument `0: Nat`.
///
/// A specification without `init` gets the initial process `delta`.
pub fn lower_process_specification(spec: &ProcessSpecification) -> Mcrl2ProcessSpecification {
    let data = spec.data_specification();
    let typing = spec.process_typing();

    let action_labels: Vec<ActionLabel> = typing
        .actions
        .iter()
        .map(|action| {
            ActionLabel::new(
                ATermString::new(&action.name),
                action
                    .domain
                    .iter()
                    .map(|&sort| lower_resolved_sort(data, sort))
                    .collect(),
            )
        })
        .collect();

    let global_variables: Vec<DataVariable> = spec
        .global_variables()
        .iter()
        .zip(&typing.global_sorts)
        .map(|(declaration, &sort)| variable(data, declaration.identifier.as_str(), sort))
        .collect();

    let parameters: Vec<Vec<DataVariable>> = spec
        .process_declarations()
        .iter()
        .zip(&typing.parameter_sorts)
        .map(|(declaration, sorts)| {
            declaration
                .params
                .iter()
                .zip(sorts)
                .map(|(parameter, &sort)| variable(data, parameter.identifier.as_str(), sort))
                .collect()
        })
        .collect();

    let lowering = |body: &ProcessExpr, typing: &BodyTyping| {
        let mut lowering = BodyLowering {
            data,
            typing,
            next_node: 0,
            action_labels: &action_labels,
            parameters: &parameters,
        };
        let lowered = lowering.lower(body);
        debug_assert_eq!(
            lowering.next_node,
            typing.nodes.len(),
            "the lowering visited a different number of nodes than the type checker"
        );
        lowered
    };

    let equations = spec
        .process_declarations()
        .iter()
        .zip(&typing.bodies)
        .zip(&parameters)
        .map(|((declaration, typing), parameters)| ProcessEquation {
            name: ATermString::new(declaration.identifier.as_str()),
            parameters: parameters.clone(),
            body: lowering(&declaration.body, typing),
        })
        .collect();

    let init = match (spec.init(), &typing.init) {
        (Some(init), Some(typing)) => lowering(init, typing),
        (None, None) => ProcessExpression::Delta,
        _ => unreachable!("the type checker types init exactly when there is one"),
    };

    let lowered = Mcrl2ProcessSpecification {
        data_specification: lower_data_specification_with(data, &process_sorts(typing)),
        number_encoding: data.number_encoding(),
        action_labels,
        global_variables,
        equations,
        init,
    };
    debug_assert!(
        lowered.is_well_sorted(),
        "the lowering is not well sorted:
{lowered}"
    );
    lowered
}

/// Every sort that the process part uses: the declared sorts, and the sort of every node of every
/// checked expression. The type checker only records the sorts of the data specification, which
/// decide which container and comparison equations the lowered data specification gets.
fn process_sorts(typing: &ProcessTyping) -> Vec<ResolvedSortId> {
    let mut sorts: Vec<ResolvedSortId> = typing
        .global_sorts
        .iter()
        .chain(typing.actions.iter().flat_map(|action| &action.domain))
        .chain(typing.parameter_sorts.iter().flatten())
        .copied()
        .collect();

    for body in typing.bodies.iter().chain(&typing.init) {
        sorts.extend(body.variable_sorts.values().copied());
        for node in &body.nodes {
            let expressions: &[CheckedExpression] = match node {
                NodeTyping::Structural => &[],
                NodeTyping::Action { arguments, .. } | NodeTyping::Instance { arguments, .. } => arguments,
                NodeTyping::Assignments { values, .. } => values,
                NodeTyping::Expression(expr) => std::slice::from_ref(&**expr),
            };
            for expr in expressions {
                sorts.push(expr.expected);
                sorts.extend(expression_typing(&expr.expression).sorts.iter().copied());
            }
        }
    }

    sorts.sort_unstable();
    sorts.dedup();
    sorts
}

/// The variable `name: sort`, as [lower_expression_against] lowers an occurrence of it.
fn variable(data: &DataSpecification, name: &str, sort: ResolvedSortId) -> DataVariable {
    DataVariable::with_sort(name, lower_resolved_sort(data, sort).copy())
}

/// Lowers one process body, or `init`, alongside its [BodyTyping].
struct BodyLowering<'a> {
    data: &'a DataSpecification,
    typing: &'a BodyTyping,
    /// The index in [BodyTyping::nodes] of the next node that [Self::lower] visits. The lowering
    /// visits a node before its children, and the children in written order, which is the order
    /// of the type checker's visit.
    next_node: usize,
    action_labels: &'a [ActionLabel],
    /// The parameters of every process equation.
    parameters: &'a [Vec<DataVariable>],
}

impl BodyLowering<'_> {
    /// Lowers `expr`, the next node of the body in the pre-order of [BodyTyping]'s `nodes`, with
    /// its children.
    fn lower(&mut self, expr: &ProcessExpr) -> ProcessExpression {
        let node = &self.typing.nodes[self.next_node];
        self.next_node += 1;

        match (&expr.node, node) {
            (ProcessExprKind::Action(..), NodeTyping::Action { action, arguments }) => ProcessExpression::Action(
                Action::new(self.action_labels[*action].clone(), self.expressions(arguments)),
            ),
            (ProcessExprKind::Action(..), NodeTyping::Instance { process, arguments }) => {
                ProcessExpression::Instance(ProcessId::new(*process), self.expressions(arguments))
            }
            (ProcessExprKind::Id(_, assignments), NodeTyping::Assignments { process, values }) => {
                // Every parameter that is not assigned keeps its value, as in mCRL2's
                // `expand_process_instance_assignments`.
                let arguments = self.parameters[*process]
                    .iter()
                    .map(|parameter| {
                        assignments
                            .iter()
                            .zip(values)
                            .find(|(assignment, _)| assignment.identifier == parameter.name())
                            .map_or_else(|| parameter.clone().into(), |(_, value)| self.expression(value))
                    })
                    .collect();
                ProcessExpression::Instance(ProcessId::new(*process), arguments)
            }
            (ProcessExprKind::Delta, NodeTyping::Structural) => ProcessExpression::Delta,
            (ProcessExprKind::Tau, NodeTyping::Structural) => ProcessExpression::Tau,
            (ProcessExprKind::Sum { variables, operand }, NodeTyping::Structural) => {
                let variables = self.binders(variables);
                ProcessExpression::Sum(variables, Box::new(self.lower(operand)))
            }
            (ProcessExprKind::Dist { variables, operand, .. }, NodeTyping::Expression(weight)) => {
                let variables = self.binders(variables);
                let weight = self.expression(weight);
                ProcessExpression::Stochastic(variables, weight, Box::new(self.lower(operand)))
            }
            (ProcessExprKind::Binary { op, lhs, rhs }, NodeTyping::Structural) => {
                let lhs = Box::new(self.lower(lhs));
                let rhs = Box::new(self.lower(rhs));
                match op {
                    ProcExprBinaryOp::Sequence => ProcessExpression::Seq(lhs, rhs),
                    ProcExprBinaryOp::Choice => ProcessExpression::Choice(lhs, rhs),
                    ProcExprBinaryOp::Parallel => ProcessExpression::Merge(lhs, rhs),
                    ProcExprBinaryOp::LeftMerge => ProcessExpression::LeftMerge(lhs, rhs),
                    ProcExprBinaryOp::CommMerge => ProcessExpression::Sync(lhs, rhs),
                    ProcExprBinaryOp::Until => ProcessExpression::Until(lhs, rhs),
                }
            }
            (ProcessExprKind::Hide { actions, operand }, NodeTyping::Structural) => {
                ProcessExpression::Hide(names(actions), Box::new(self.lower(operand)))
            }
            (ProcessExprKind::Block { actions, operand }, NodeTyping::Structural) => {
                ProcessExpression::Block(names(actions), Box::new(self.lower(operand)))
            }
            (ProcessExprKind::Allow { actions, operand }, NodeTyping::Structural) => {
                let names = actions
                    .iter()
                    .map(|label| MultiActionName(names(&label.actions)))
                    .collect();
                ProcessExpression::Allow(names, Box::new(self.lower(operand)))
            }
            (ProcessExprKind::Rename { renames, operand }, NodeTyping::Structural) => {
                let renames = renames
                    .iter()
                    .map(|rename| RenameExpression {
                        from: ATermString::new(rename.from.as_str()),
                        to: ATermString::new(rename.to.as_str()),
                    })
                    .collect();
                ProcessExpression::Rename(renames, Box::new(self.lower(operand)))
            }
            (ProcessExprKind::Comm { comm, operand }, NodeTyping::Structural) => {
                let communications = comm
                    .iter()
                    .map(|communication| CommunicationExpression {
                        from: MultiActionName(names(&communication.from.actions)),
                        to: ATermString::new(communication.to.as_str()),
                    })
                    .collect();
                ProcessExpression::Comm(communications, Box::new(self.lower(operand)))
            }
            (ProcessExprKind::Condition { then, else_, .. }, NodeTyping::Expression(condition)) => {
                let condition = self.expression(condition);
                let then = Box::new(self.lower(then));
                match else_ {
                    Some(else_) => ProcessExpression::IfThenElse(condition, then, Box::new(self.lower(else_))),
                    None => ProcessExpression::IfThen(condition, then),
                }
            }
            (ProcessExprKind::At { expr, .. }, NodeTyping::Expression(time)) => {
                let time = self.expression(time);
                ProcessExpression::At(Box::new(self.lower(expr)), time)
            }
            _ => unreachable!(
                "the typing of node {} does not match the process expression {:?}",
                self.next_node - 1,
                expr.node
            ),
        }
    }

    /// Lowers a checked data expression, coerced to the sort that it was checked against.
    fn expression(&self, expr: &CheckedExpression) -> DataExpression {
        lower_expression_against(self.data, &expr.expression, expr.expected)
    }

    /// Lowers every checked data expression of `exprs`.
    fn expressions(&self, exprs: &[CheckedExpression]) -> Vec<DataExpression> {
        exprs.iter().map(|expr| self.expression(expr)).collect()
    }

    /// The variables bound by a `sum` or `dist`.
    fn binders(&self, variables: &[IdDecl]) -> Vec<DataVariable> {
        variables
            .iter()
            .map(|declaration| {
                let id = declaration.var_id.expect("variable resolution ran before checking");
                variable(
                    self.data,
                    declaration.identifier.as_str(),
                    self.typing.variable_sorts[&id],
                )
            })
            .collect()
    }
}

/// The names of `actions`, in written order.
fn names(actions: &[ActionName]) -> Vec<ATermString> {
    actions.iter().map(|name| ATermString::new(name.as_str())).collect()
}
