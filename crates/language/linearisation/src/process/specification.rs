use merc_aterm::ATermString;
use merc_data::DataExpression;
use merc_data::DataVariable;
use merc_data::Mcrl2DataSpecification;
use merc_data::SortExpression;
use merc_lps::Action;
use merc_lps::ActionLabel;
use merc_typecheck::NumberEncoding;
use merc_utilities::TagIndex;

/// The tag of [ProcessId].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ProcessTag;

/// The index of a [ProcessEquation] in [Mcrl2ProcessSpecification::equations].
pub type ProcessId = TagIndex<usize, ProcessTag>;

/// A process specification with typed data. Unlike the syntax, every process instance is
/// positional and names the equation of the overload that it resolved to, and every data expression
/// has been coerced to the sort that its context expects.
///
/// This is the input of the linearisation: the process declarations and `init` of a type checked
/// specification, with every data part lowered to a typed [DataExpression].
#[derive(Clone)]
pub struct Mcrl2ProcessSpecification {
    pub data_specification: Mcrl2DataSpecification,
    /// The encoding of the numbers in the data specification, in which new number literals must
    /// be built.
    pub number_encoding: NumberEncoding,
    pub action_labels: Vec<ActionLabel>,
    /// Variables that may occur free in the equations and `init`, standing for arbitrary values.
    pub global_variables: Vec<DataVariable>,
    pub equations: Vec<ProcessEquation>,
    pub init: ProcessExpression,
}

/// A process equation `P(d₁: D₁, …, dₙ: Dₙ) = body`. Overloads of `P` are separate equations.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ProcessEquation {
    pub name: ATermString,
    pub parameters: Vec<DataVariable>,
    pub body: ProcessExpression,
}

/// A process expression, whose process instances refer to equations by an id of type `P`: a
/// [ProcessId] in a [Mcrl2ProcessSpecification], or the id of the table that the expression is in.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum ProcessExpression<P = ProcessId> {
    /// An action `a(e₁, …, eₙ)`, whose arguments have the sorts of its label.
    Action(Action),
    /// A process instance `P(e₁, …, eₙ)`, whose arguments have the parameter sorts of the equation.
    Instance(P, Vec<DataExpression>),
    /// `delta`.
    Delta,
    /// `tau`.
    Tau,
    /// `sum d₁: D₁, …, dₙ: Dₙ . p`.
    Sum(Vec<DataVariable>, Box<ProcessExpression<P>>),
    /// `p + q`.
    Choice(Box<ProcessExpression<P>>, Box<ProcessExpression<P>>),
    /// `p . q`.
    Seq(Box<ProcessExpression<P>>, Box<ProcessExpression<P>>),
    /// `c -> p`.
    IfThen(DataExpression, Box<ProcessExpression<P>>),
    /// `c -> p <> q`.
    IfThenElse(DataExpression, Box<ProcessExpression<P>>, Box<ProcessExpression<P>>),
    /// `p | q`, the synchronisation of the first actions.
    Sync(Box<ProcessExpression<P>>, Box<ProcessExpression<P>>),
    /// `p || q`.
    Merge(Box<ProcessExpression<P>>, Box<ProcessExpression<P>>),
    /// `p ||_ q`.
    LeftMerge(Box<ProcessExpression<P>>, Box<ProcessExpression<P>>),
    /// `allow({a₁ | … | aₙ, …}, p)`.
    Allow(Vec<MultiActionName>, Box<ProcessExpression<P>>),
    /// `block({a, …}, p)`.
    Block(Vec<ATermString>, Box<ProcessExpression<P>>),
    /// `hide({a, …}, p)`.
    Hide(Vec<ATermString>, Box<ProcessExpression<P>>),
    /// `rename({a -> b, …}, p)`.
    Rename(Vec<RenameExpression>, Box<ProcessExpression<P>>),
    /// `comm({a₁ | … | aₙ -> b, …}, p)`.
    Comm(Vec<CommunicationExpression>, Box<ProcessExpression<P>>),
    /// `p @ t`.
    At(Box<ProcessExpression<P>>, DataExpression),
    /// `p << q`.
    Until(Box<ProcessExpression<P>>, Box<ProcessExpression<P>>),
    /// `dist d₁: D₁, …, dₙ: Dₙ [f] . p`.
    Stochastic(Vec<DataVariable>, DataExpression, Box<ProcessExpression<P>>),
}

impl Mcrl2ProcessSpecification {
    /// Returns true iff every action has a declared label and arguments of the sorts of that
    /// label, every process instance has arguments of the parameter sorts of its equation,
    /// conditions are `Bool`, and times and `dist` weights are `Real`.
    ///
    /// The sort of an argument is only compared when it can be determined from the term alone,
    /// see [DataExpression::try_data_sort].
    pub fn is_well_sorted(&self) -> bool {
        self.equations
            .iter()
            .map(|equation| &equation.body)
            .chain(std::iter::once(&self.init))
            .all(|body| self.is_well_sorted_expression(body))
    }

    /// Returns true iff `expr` satisfies the conditions of
    /// [Mcrl2ProcessSpecification::is_well_sorted].
    fn is_well_sorted_expression(&self, expr: &ProcessExpression) -> bool {
        match expr {
            ProcessExpression::Action(action) => {
                self.action_labels.contains(&action.label)
                    && has_sorts(&action.arguments, action.label.sorts.iter().cloned())
            }
            ProcessExpression::Instance(process, arguments) => {
                self.equations.get(process.value()).is_some_and(|equation| {
                    has_sorts(
                        arguments,
                        equation.parameters.iter().map(|parameter| parameter.sort().protect()),
                    )
                })
            }
            ProcessExpression::Delta | ProcessExpression::Tau => true,
            ProcessExpression::Sum(_, body)
            | ProcessExpression::Allow(_, body)
            | ProcessExpression::Block(_, body)
            | ProcessExpression::Hide(_, body)
            | ProcessExpression::Rename(_, body)
            | ProcessExpression::Comm(_, body) => self.is_well_sorted_expression(body),
            ProcessExpression::Choice(lhs, rhs)
            | ProcessExpression::Seq(lhs, rhs)
            | ProcessExpression::Sync(lhs, rhs)
            | ProcessExpression::Merge(lhs, rhs)
            | ProcessExpression::LeftMerge(lhs, rhs)
            | ProcessExpression::Until(lhs, rhs) => {
                self.is_well_sorted_expression(lhs) && self.is_well_sorted_expression(rhs)
            }
            ProcessExpression::IfThen(condition, then) => {
                has_sort(condition, &SortExpression::bool()) && self.is_well_sorted_expression(then)
            }
            ProcessExpression::IfThenElse(condition, then, else_) => {
                has_sort(condition, &SortExpression::bool())
                    && self.is_well_sorted_expression(then)
                    && self.is_well_sorted_expression(else_)
            }
            ProcessExpression::At(body, time) => {
                has_sort(time, &SortExpression::real()) && self.is_well_sorted_expression(body)
            }
            ProcessExpression::Stochastic(_, weight, body) => {
                has_sort(weight, &SortExpression::real()) && self.is_well_sorted_expression(body)
            }
        }
    }
}

/// Returns true iff there are as many `arguments` as `sorts`, and every argument has its sort.
fn has_sorts<I>(arguments: &[DataExpression], sorts: I) -> bool
where
    I: ExactSizeIterator<Item = SortExpression>,
{
    arguments.len() == sorts.len()
        && arguments
            .iter()
            .zip(sorts)
            .all(|(argument, sort)| has_sort(argument, &sort))
}

/// Returns true iff `expr` has the sort `sort`, or its sort cannot be determined from the term.
fn has_sort(expr: &DataExpression, sort: &SortExpression) -> bool {
    expr.try_data_sort().is_none_or(|actual| actual == *sort)
}

/// A multi-action name `a₁ | … | aₙ`, a multiset of action names.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct MultiActionName(pub Vec<ATermString>);

/// A renaming `from -> to`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct RenameExpression {
    pub from: ATermString,
    pub to: ATermString,
}

/// A communication `a₁ | … | aₙ -> to`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct CommunicationExpression {
    pub from: MultiActionName,
    pub to: ATermString,
}
