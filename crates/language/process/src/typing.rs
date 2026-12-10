use std::collections::HashMap;

use merc_syntax::VarId;
use merc_typecheck::TypedExpression;
use merc_typecheck::internal::ResolvedSortId;

/// What the type checker resolved in a process specification, which a lowering to terms needs:
/// the sort of every declared variable, the overload that every action and process instance
/// resolved to, and the typing of every embedded data expression.
///
/// The [ResolvedSortId]s and [TypedExpression]s belong to the
/// [ProcessSpecification::data_specification](crate::ProcessSpecification::data_specification) of
/// the specification that this typing was obtained from.
pub struct ProcessTyping {
    /// The sort of every `glob` declaration, parallel to
    /// [ProcessSpecification::global_variables](crate::ProcessSpecification::global_variables).
    pub global_sorts: Vec<ResolvedSortId>,
    /// Every distinct action label: a repeated `act` declaration with the same name and domain is
    /// a single label. [NodeTyping::Action] indexes into this.
    pub actions: Vec<ActionTyping>,
    /// The parameter sorts of every `proc` declaration, parallel to
    /// [ProcessSpecification::process_declarations](crate::ProcessSpecification::process_declarations).
    pub parameter_sorts: Vec<Vec<ResolvedSortId>>,
    /// The typing of every process body, parallel to
    /// [ProcessSpecification::process_declarations](crate::ProcessSpecification::process_declarations).
    pub bodies: Vec<BodyTyping>,
    /// The typing of the `init` process, if there is one.
    pub init: Option<BodyTyping>,
}

/// An action label `name: D₁ # … # Dₙ`.
pub struct ActionTyping {
    pub name: String,
    pub domain: Vec<ResolvedSortId>,
}

/// The typing of one process body, or of `init`.
pub struct BodyTyping {
    /// The sort of every variable in scope in the body: the globals, the process parameters and
    /// every `sum` and `dist` binder, keyed by the identifier that variable resolution assigned.
    pub variable_sorts: HashMap<VarId, ResolvedSortId>,
    /// One entry for every node of the body, in the pre-order of
    /// [Traverse::visit](merc_syntax::Traverse), which visits a node before its children and the
    /// children in written order.
    pub nodes: Vec<NodeTyping>,
}

/// What the type checker resolved for one process expression node.
pub enum NodeTyping {
    /// A node without an action, an instance or a data expression of its own.
    Structural,
    /// `a(e₁, …, eₙ)` that resolved to the action label with this index in
    /// [ProcessTyping::actions], with its checked arguments.
    Action {
        action: usize,
        arguments: Vec<CheckedExpression>,
    },
    /// `P(e₁, …, eₙ)` that resolved to the process declaration with this index, with its checked
    /// arguments, one for every parameter.
    Instance {
        process: usize,
        arguments: Vec<CheckedExpression>,
    },
    /// `P(x₁ = e₁, …, xₙ = eₙ)` that resolved to the process declaration with this index, with its
    /// checked values, parallel to the assignments.
    Assignments {
        process: usize,
        values: Vec<CheckedExpression>,
    },
    /// The condition of `c -> p <> q`, the weight of `dist`, or the time of `p @ t`.
    Expression(Box<CheckedExpression>),
}

/// An expression checked against a sort. Its root is inferred to a subsort of `expected`.
pub struct CheckedExpression {
    pub expression: TypedExpression,
    pub expected: ResolvedSortId,
}
