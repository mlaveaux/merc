use std::fmt;
use std::ops::Deref;

use ahash::AHashSet;
use delegate::delegate;

use merc_aterm::ATerm;
use merc_aterm::ATermArgs;
use merc_aterm::ATermIndex;
use merc_aterm::ATermInt;
use merc_aterm::ATermList;
use merc_aterm::ATermRef;
use merc_aterm::ATermString;
use merc_aterm::Markable;
use merc_aterm::Symb;
use merc_aterm::SymbolRef;
use merc_aterm::Term;
use merc_aterm::TermBuilder;
use merc_aterm::TermIterator;
use merc_aterm::Transmutable;
use merc_aterm::Yield;
use merc_aterm::is_int_term;
use merc_aterm::storage::Marker;
use merc_aterm::storage::THREAD_TERM_POOL;
use merc_macros::merc_derive_terms;
use merc_macros::merc_ignore;
use merc_macros::merc_term;

use crate::ContainerSortKind;
use crate::DATA_SYMBOLS;
use crate::SortArrow;
use crate::SortArrowRef;
use crate::SortCons;
use crate::SortExpression;
use crate::SortExpressionRef;
use crate::is_data_application;
use crate::is_data_binder;
use crate::is_data_equation;
use crate::is_data_expression;
use crate::is_data_function_symbol;
use crate::is_data_machine_number;
use crate::is_data_variable;
use crate::is_data_where_clause;
use crate::is_data_whr_decl;
use crate::is_function_sort;

/// The kind of a binder in a `DataAbstraction`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BinderType {
    Lambda,
    Forall,
    Exists,
    SetComp,
    BagComp,
}

// This module is only used internally to run the proc macro.
#[merc_derive_terms]
mod inner {

    use std::iter;

    use merc_aterm::ATermInt;
    use merc_aterm::ATermIntRef;
    use merc_aterm::ATermStringRef;
    use merc_utilities::MercError;

    use super::*;

    /// A data expression: a variable, a nullary function symbol, an application of a function
    /// symbol to arguments, a machine number (a value in `[0, 2^64-1]`), a binder (lambda,
    /// forall/exists, or a set/bag comprehension), or a where clause.
    ///
    /// Set and bag enumeration literals are not represented. Methods that require a flat
    /// argument list (e.g. [`DataExpression::data_arguments`], [`DataExpression::data_sort`])
    /// panic for binders and where clauses.
    #[merc_term(is_data_expression)]
    pub struct DataExpression {
        term: ATerm,
    }

    impl DataExpression {
        /// Returns the head symbol of a data expression: itself for a function symbol, or the
        /// applied symbol for an application.
        ///
        /// # Panics
        ///
        /// Panics for variables, machine numbers, binders, and where clauses, which have no
        /// head symbol.
        pub fn data_function_symbol(&self) -> DataFunctionSymbolRef<'_> {
            match self.kind() {
                DataExpressionKind::Application(_) => self.term.arg(0).into(),
                DataExpressionKind::FunctionSymbol(symbol) => symbol,
                _ => panic!("data_function_symbol not implemented for {self}"),
            }
        }

        /// Same as [DataExpression::data_function_symbol], but returns `None` for a variable or
        /// a binder instead of panicking.
        ///
        /// Pattern matching uses this to observe a symbol: a variable or an undecided
        /// quantifier in the subject term has no head symbol and therefore matches no pattern
        /// position.
        ///
        /// # Panics
        ///
        /// Panics for machine numbers and where clauses.
        pub fn try_data_function_symbol(&self) -> Option<DataFunctionSymbolRef<'_>> {
            match self.kind() {
                DataExpressionKind::Application(_) => Some(self.term.arg(0).into()),
                DataExpressionKind::FunctionSymbol(symbol) => Some(symbol),
                DataExpressionKind::Variable(_) | DataExpressionKind::Abstraction(_) => None,
                DataExpressionKind::MachineNumber(_) | DataExpressionKind::WhereClause(_) => {
                    panic!("try_data_function_symbol not implemented for {self}")
                }
            }
        }

        /// Returns the data sub-expressions of a data expression, see
        /// [DataExpressionKind::data_arguments].
        #[merc_ignore]
        pub fn data_arguments(&self) -> impl ExactSizeIterator<Item = DataExpressionRef<'_>> + use<'_> {
            self.kind().data_arguments()
        }

        /// Creates a closed [DataExpression] from a string, i.e., has no free variables.
        #[merc_ignore]
        pub fn from_string(text: &str) -> Result<DataExpression, MercError> {
            Ok(to_untyped_data_expression(ATerm::from_string(text)?, None))
        }

        /// Creates a [DataExpression] from a string with free untyped variables indicated by the set of names.
        #[merc_ignore]
        pub fn from_string_untyped(text: &str, variables: &AHashSet<String>) -> Result<DataExpression, MercError> {
            Ok(to_untyped_data_expression(ATerm::from_string(text)?, Some(variables)))
        }

        /// Returns the ith argument of a data application.
        #[merc_ignore]
        pub fn data_arg(&self, index: usize) -> DataExpressionRef<'_> {
            debug_assert!(is_data_application(self), "Term {self:?} is not a data application");
            debug_assert!(
                index + 1 < self.get_head_symbol().arity(),
                "data_arg({index}) is not defined for term {self:?}"
            );

            self.term.arg(index + 1).into()
        }

        /// Returns the sort of a data expression, see [DataExpressionRef::data_sort].
        #[merc_ignore]
        pub fn data_sort(&self) -> SortExpression {
            self.copy().data_sort()
        }

        /// Returns the sort of a data expression, or `None` if it cannot be determined from the
        /// term alone, as for machine numbers, set or bag comprehensions, and applications whose
        /// head does not have a function sort.
        pub fn try_sort(&self) -> Option<SortExpression> {
            match self.kind() {
                DataExpressionKind::FunctionSymbol(symbol) => Some(symbol.sort().protect()),
                DataExpressionKind::Variable(variable) => Some(variable.sort().protect()),
                DataExpressionKind::Application(application) => {
                    let head = DataExpressionRef::from(application.copy().arg(0)).try_sort()?;
                    is_function_sort(&head).then(|| SortArrowRef::from(Term::copy(&head)).codomain().protect())
                }
                DataExpressionKind::Abstraction(binder) => match binder.binder_type() {
                    BinderType::Forall | BinderType::Exists => Some(SortExpression::bool()),
                    BinderType::Lambda => {
                        let codomain = binder.body().try_sort()?;
                        let domain = binder.variables().iter().map(|variable| variable.sort().protect());
                        Some(SortArrow::with_iter(domain, &codomain).into())
                    }
                    BinderType::SetComp | BinderType::BagComp => None,
                },
                DataExpressionKind::WhereClause(clause) => clause.body().try_sort(),
                DataExpressionKind::MachineNumber(_) => None,
            }
        }

        /// The top-level shape of this expression.
        #[merc_ignore]
        pub fn kind(&self) -> DataExpressionKind<'_> {
            self.copy().kind()
        }
    }

    impl fmt::Display for DataExpression {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            match self.kind() {
                DataExpressionKind::FunctionSymbol(symbol) => write!(f, "{symbol}"),
                DataExpressionKind::Application(application) => write!(f, "{application}"),
                DataExpressionKind::Variable(variable) => write!(f, "{variable}"),
                DataExpressionKind::MachineNumber(number) => write!(f, "{number}"),
                DataExpressionKind::Abstraction(_) | DataExpressionKind::WhereClause(_) => write!(f, "{}", self.term),
            }
        }
    }

    #[merc_term(is_data_function_symbol)]
    pub struct DataFunctionSymbol {
        term: ATerm,
    }

    impl DataFunctionSymbol {
        #[merc_ignore]
        pub fn new<N>(name: N) -> DataFunctionSymbol
        where
            N: Into<ATermString> + AsRef<str>,
        {
            DATA_SYMBOLS.with_borrow(|ds| DataFunctionSymbol {
                term: ATerm::with_args(
                    ds.data_function_symbol_no_index.deref(),
                    &[Into::<ATerm>::into(name.into()), SortExpression::unknown_sort().into()],
                )
                .protect(),
            })
        }

        /// Creates a function symbol with the given name and sort.
        #[merc_ignore]
        pub fn with_sort<N: Into<ATermString>>(name: N, sort: SortExpressionRef<'_>) -> DataFunctionSymbol {
            DATA_SYMBOLS.with_borrow(|ds| {
                let t = name.into();
                let args: &[ATermRef<'_>] = &[t.copy().into(), sort.into()];
                DataFunctionSymbol {
                    term: ATerm::with_args(ds.data_function_symbol_no_index.deref(), args).protect(),
                }
            })
        }

        /// Creates a function symbol with the given name and the function sort `domain -> codomain`.
        #[merc_ignore]
        pub fn with_signature<N: Into<ATermString>>(
            name: N,
            domain: &[SortExpression],
            codomain: &SortExpression,
        ) -> DataFunctionSymbol {
            let sort = SortExpression::from(crate::SortArrow::new(domain, codomain));
            DataFunctionSymbol::with_sort(name, sort.copy())
        }

        /// Returns the name of the function symbol
        pub fn name(&self) -> ATermStringRef<'_> {
            ATermStringRef::from(self.term.arg(0))
        }

        /// Returns the sort of the function symbol.
        pub fn sort(&self) -> SortExpressionRef<'_> {
            self.term.arg(1).into()
        }

        /// Returns the internal operation id (a unique number) for the data::function_symbol.
        ///
        /// This is the term's pool index, which is only a stable identifier for indexed `OpId`
        /// symbols; it is not meaningful for the `OpIdNoIndex` variant.
        pub fn operation_id(&self) -> usize {
            self.term.index()
        }
    }

    impl fmt::Display for DataFunctionSymbol {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(f, "{}", self.name())
        }
    }

    #[merc_term(is_data_variable)]
    pub struct DataVariable {
        term: ATerm,
    }

    impl DataVariable {
        /// Create a new untyped variable with the given name.
        #[merc_ignore]
        pub fn new<N: Into<ATermString>>(name: N) -> DataVariable {
            DATA_SYMBOLS.with_borrow(|ds| {
                // TODO: Storing terms temporarily is not optimal.
                let t = name.into();
                let args: &[ATerm] = &[t.into(), SortExpression::unknown_sort().into()];

                DataVariable {
                    term: ATerm::with_args(ds.data_variable.deref(), args).protect(),
                }
            })
        }

        /// Create a variable with the given sort and name.
        pub fn with_sort<N: Into<ATermString>>(name: N, sort: SortExpressionRef<'_>) -> DataVariable {
            DATA_SYMBOLS.with_borrow(|ds| {
                // TODO: Storing terms temporarily is not optimal.
                let t = name.into();
                let args: &[ATermRef<'_>] = &[t.copy().into(), sort.into()];

                DataVariable {
                    term: ATerm::with_args(ds.data_variable.deref(), args).protect(),
                }
            })
        }

        /// Returns the name of the variable.
        pub fn name(&self) -> &str {
            // We only change the lifetime, but that is fine since it is derived from the current term.
            self.term.arg(0).get_head_symbol().name()
        }

        /// Returns the sort of the variable.
        pub fn sort(&self) -> SortExpressionRef<'_> {
            self.term.arg(1).into()
        }
    }

    impl fmt::Display for DataVariable {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(f, "{}", self.name())
        }
    }

    #[merc_term(is_data_application)]
    pub struct DataApplication {
        term: ATerm,
    }

    impl DataApplication {
        /// Create a new data application with the given head and arguments.
        #[merc_ignore]
        pub fn with_args<'a, 'b, H: Term<'a, 'b>, T: Term<'a, 'b>>(head: &'b H, arguments: &'b [T]) -> DataApplication {
            DATA_SYMBOLS.with_borrow_mut(|ds| {
                let symbol = ds.get_data_application_symbol(arguments.len() + 1).copy();

                let args = iter::once(head.copy()).chain(arguments.iter().map(|t| t.copy()));
                let term = ATerm::with_iter(&symbol, args);

                DataApplication { term }
            })
        }

        /// Create a new data application with the given head and arguments.
        ///
        /// `arity` must equal the number of elements the `arguments` iterator yields.
        #[merc_ignore]
        pub fn with_iter<'a, 'b, 'c, 'd, T, H, I>(head: &'b H, arity: usize, arguments: I) -> DataApplication
        where
            I: Iterator<Item = T>,
            T: Term<'c, 'd>,
            H: Term<'a, 'b>,
        {
            DATA_SYMBOLS.with_borrow_mut(|ds| {
                let symbol = ds.get_data_application_symbol(arity + 1).copy();

                let term = ATerm::with_iter_head(&symbol, head, arguments);

                DataApplication { term }
            })
        }

        /// Returns the head symbol a data application
        pub fn data_function_symbol(&self) -> DataFunctionSymbolRef<'_> {
            self.term.arg(0).into()
        }

        /// Returns the arguments of a data application
        pub fn data_arguments(&self) -> ATermArgs<'_> {
            let mut result = self.term.arguments();
            result.next();
            result
        }

        /// Returns the ith argument of a data application.
        pub fn data_arg(&self, index: usize) -> DataExpressionRef<'_> {
            debug_assert!(
                index + 1 < self.get_head_symbol().arity(),
                "data_arg({index}) is not defined for term {self:?}"
            );

            self.term.arg(index + 1).into()
        }
    }

    impl fmt::Display for DataApplication {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            // The head can be a term in a higher order application.
            write!(f, "{}", DataExpressionRef::from(self.term.arg(0)))?;

            let mut first = true;
            for arg in self.data_arguments() {
                if !first {
                    write!(f, ", ")?;
                } else {
                    write!(f, "(")?;
                }

                write!(f, "{}", DataExpressionRef::from(arg.copy()))?;
                first = false;
            }

            if !first {
                write!(f, ")")?;
            }

            Ok(())
        }
    }

    #[merc_term(is_data_machine_number)]
    pub struct MachineNumber {
        pub term: ATerm,
    }

    impl MachineNumber {
        /// Builds a machine number data expression wrapping `value`.
        ///
        /// A machine number is stored as a raw [`merc_aterm::ATermInt`]; the
        /// `u64` value is reinterpreted as the platform integer bit pattern.
        #[merc_ignore]
        pub fn new(value: u64) -> MachineNumber {
            MachineNumber {
                term: ATermInt::new(value as usize).into(),
            }
        }

        /// Obtain the underlying value of a machine number.
        ///
        /// Assumes the term is an integer term, which is guaranteed by the constructor
        /// and [`is_data_machine_number`]. The cast reinterprets the stored `i64` bit
        /// pattern as `u64`, recovering values in `[0, 2^64-1]`.
        pub(crate) fn value(&self) -> u64 {
            Into::<ATermIntRef<'_>>::into(self.term.copy()).value() as u64
        }
    }

    impl fmt::Display for MachineNumber {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(f, "{}", self.value())
        }
    }

    /// A data equation. `condition -> lhs = rhs`. Not itself a data expression.
    #[merc_term(is_data_equation)]
    pub struct DataEquation {
        term: ATerm,
    }

    impl DataEquation {
        /// Builds the equation `variables. condition => lhs = rhs`. `condition: None`
        /// is an unconditional equation, encoded as the literal `true` — mCRL2's own
        /// `data_equation` class has no separate "no condition" state at this layer.
        #[merc_ignore]
        pub fn new(
            variables: &[DataVariable],
            condition: Option<DataExpression>,
            lhs: DataExpression,
            rhs: DataExpression,
        ) -> DataEquation {
            let condition = condition.unwrap_or_else(true_literal);
            DATA_SYMBOLS.with_borrow(|ds| {
                let variables: ATermList<DataVariable> = ATermList::from_double_iter(variables.iter().cloned());
                let args: [ATerm; 4] = [variables.into(), condition.into(), lhs.into(), rhs.into()];
                DataEquation {
                    term: ATerm::with_args(ds.data_equation_symbol.deref(), &args).protect(),
                }
            })
        }

        /// Returns the equation's bound variables.
        pub fn variables(&self) -> ATermList<DataVariable> {
            self.term.arg(0).into()
        }

        /// Returns the equation's condition, or `None` for an unconditional equation
        /// (the literal `true`).
        pub fn condition(&self) -> Option<DataExpressionRef<'_>> {
            let condition: DataExpressionRef<'_> = self.term.arg(1).into();
            if condition.protect() == true_literal() {
                None
            } else {
                Some(condition)
            }
        }

        /// Returns the left-hand side of the equation.
        pub fn lhs(&self) -> DataExpressionRef<'_> {
            self.term.arg(2).into()
        }

        /// Returns the right-hand side of the equation.
        pub fn rhs(&self) -> DataExpressionRef<'_> {
            self.term.arg(3).into()
        }
    }

    impl fmt::Display for DataEquation {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            if let Some(condition) = self.condition() {
                write!(f, "{condition} -> ")?;
            }
            write!(f, "{} = {}", self.lhs(), self.rhs())
        }
    }

    /// A data abstraction (lambda, forall/exists quantifier, or set/bag comprehension).
    /// Wire format: `Binder(binder_type, [var…], body)` — arity 3.
    #[merc_term(is_data_binder)]
    pub struct DataAbstraction {
        term: ATerm,
    }

    impl DataAbstraction {
        #[merc_ignore]
        pub fn new(binder: super::BinderType, variables: &[DataVariable], body: DataExpression) -> DataAbstraction {
            DATA_SYMBOLS.with_borrow(|ds| {
                let binder_sym = match binder {
                    super::BinderType::Lambda => ds.data_lambda_symbol.deref(),
                    super::BinderType::Forall => ds.data_forall_symbol.deref(),
                    super::BinderType::Exists => ds.data_exists_symbol.deref(),
                    super::BinderType::SetComp => ds.data_set_comprehension_symbol.deref(),
                    super::BinderType::BagComp => ds.data_bag_comprehension_symbol.deref(),
                };
                let empty: &[ATerm] = &[];
                let binder_term: ATerm = ATerm::with_args(binder_sym, empty).protect();
                let vars: ATermList<DataVariable> = ATermList::from_double_iter(variables.iter().cloned());
                let args: [ATerm; 3] = [binder_term, vars.into(), body.into()];
                DataAbstraction {
                    term: ATerm::with_args(ds.data_binder_symbol.deref(), &args).protect(),
                }
            })
        }

        /// The kind of binder.
        pub fn binder_type(&self) -> super::BinderType {
            DATA_SYMBOLS.with_borrow(|ds| ds.binder_type(&self.term.arg(0)))
        }

        /// The bound variables.
        pub fn variables(&self) -> ATermList<DataVariable> {
            ATermList::from(self.term.arg(1).protect())
        }

        /// The body, in which the variables are bound.
        pub fn body(&self) -> DataExpressionRef<'_> {
            self.term.arg(2).into()
        }
    }

    impl fmt::Display for DataAbstraction {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(f, "{}", self.term)
        }
    }

    /// A single where-clause binding `identifier := expr`. mCRL2 uses the same term for the
    /// assignments of a linear process.
    /// Wire format: `WhrDecl(DataVarId(name, sort), DataExpression)` — arity 2.
    #[merc_term(is_data_whr_decl)]
    pub struct DataWhrDecl {
        term: ATerm,
    }

    impl DataWhrDecl {
        #[merc_ignore]
        pub fn new(variable: DataVariable, expr: DataExpression) -> DataWhrDecl {
            DATA_SYMBOLS.with_borrow(|ds| {
                let args: [ATerm; 2] = [variable.into(), expr.into()];
                DataWhrDecl {
                    term: ATerm::with_args(ds.data_whr_decl_symbol.deref(), &args).protect(),
                }
            })
        }

        /// The variable this declaration binds.
        pub fn variable(&self) -> DataVariableRef<'_> {
            self.term.arg(0).into()
        }

        /// The value of the variable, which is not in the scope of the declarations.
        pub fn expression(&self) -> DataExpressionRef<'_> {
            self.term.arg(1).into()
        }
    }

    impl fmt::Display for DataWhrDecl {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(f, "{}", self.term)
        }
    }

    /// A where clause `body whr [x := e, …] end`.
    /// Wire format: `Where(body, [WhrDecl…])` — arity 2.
    #[merc_term(is_data_where_clause)]
    pub struct DataWhereClause {
        term: ATerm,
    }

    impl DataWhereClause {
        #[merc_ignore]
        pub fn new(body: DataExpression, assignments: &[DataWhrDecl]) -> DataWhereClause {
            DATA_SYMBOLS.with_borrow(|ds| {
                let list: ATermList<DataWhrDecl> = ATermList::from_double_iter(assignments.iter().cloned());
                let args: [ATerm; 2] = [body.into(), list.into()];
                DataWhereClause {
                    term: ATerm::with_args(ds.data_where_clause.deref(), &args).protect(),
                }
            })
        }

        /// The body, in which the declared variables are bound.
        pub fn body(&self) -> DataExpressionRef<'_> {
            self.term.arg(0).into()
        }

        /// The declarations `x := e`.
        pub fn declarations(&self) -> ATermList<DataWhrDecl> {
            ATermList::from(self.term.arg(1).protect())
        }
    }

    impl fmt::Display for DataWhereClause {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(f, "{}", self.term)
        }
    }

    /// The canonical `Bool` literal `true` (mCRL2's `sort_bool::true_`), used as the
    /// wire-format placeholder for an unconditional equation's condition.
    #[merc_ignore]
    fn true_literal() -> DataExpression {
        DataExpression::bool_literal(true)
    }

    /// Conversions to `DataExpression`
    #[merc_ignore]
    impl From<DataFunctionSymbol> for DataExpression {
        fn from(value: DataFunctionSymbol) -> Self {
            value.term.into()
        }
    }

    #[merc_ignore]
    impl From<DataApplication> for DataExpression {
        fn from(value: DataApplication) -> Self {
            value.term.into()
        }
    }

    #[merc_ignore]
    impl From<DataAbstraction> for DataExpression {
        fn from(value: DataAbstraction) -> Self {
            value.term.into()
        }
    }

    #[merc_ignore]
    impl From<DataWhereClause> for DataExpression {
        fn from(value: DataWhereClause) -> Self {
            value.term.into()
        }
    }

    #[merc_ignore]
    impl From<DataVariable> for DataExpression {
        fn from(value: DataVariable) -> Self {
            value.term.into()
        }
    }

    #[merc_ignore]
    impl From<MachineNumber> for DataExpression {
        fn from(value: MachineNumber) -> Self {
            value.term.into()
        }
    }

    #[merc_ignore]
    impl From<DataExpression> for DataFunctionSymbol {
        fn from(value: DataExpression) -> Self {
            value.term.into()
        }
    }

    #[merc_ignore]
    impl From<DataExpression> for DataVariable {
        fn from(value: DataExpression) -> Self {
            value.term.into()
        }
    }

    #[merc_ignore]
    impl From<DataExpression> for DataAbstraction {
        fn from(value: DataExpression) -> Self {
            value.term.into()
        }
    }

    #[merc_ignore]
    impl<'a> From<DataExpressionRef<'a>> for DataVariableRef<'a> {
        fn from(value: DataExpressionRef<'a>) -> Self {
            value.term.into()
        }
    }
}

pub use inner::DataAbstraction;
pub use inner::DataAbstractionRef;
pub use inner::DataApplication;
pub use inner::DataApplicationRef;
pub use inner::DataEquation;
pub use inner::DataExpression;
pub use inner::DataExpressionRef;
pub use inner::DataFunctionSymbol;
pub use inner::DataFunctionSymbolRef;
pub use inner::DataVariable;
pub use inner::DataVariableRef;
pub use inner::DataWhereClause;
pub use inner::DataWhereClauseRef;
pub use inner::DataWhrDecl;
pub use inner::DataWhrDeclRef;
pub use inner::MachineNumber;
pub use inner::MachineNumberRef;

/// The top-level shape of a [DataExpression], borrowing its subterms.
pub enum DataExpressionKind<'a> {
    Variable(DataVariableRef<'a>),
    FunctionSymbol(DataFunctionSymbolRef<'a>),
    /// An application `h(t_0, ..., t_n)`, where the head `h` is a function symbol or, in a
    /// higher-order term, any other data expression.
    Application(DataApplicationRef<'a>),
    MachineNumber(MachineNumberRef<'a>),
    /// A lambda, quantifier or set/bag comprehension.
    Abstraction(DataAbstractionRef<'a>),
    WhereClause(DataWhereClauseRef<'a>),
}

impl<'a> DataExpressionKind<'a> {
    /// Returns the data sub-expressions of the classified expression.
    ///     - function symbol                  f -> []
    ///     - variable                         x -> []
    ///     - machine number                   n -> []
    ///     - application       f(t_0, ..., t_n) -> [t_0, ..., t_n]
    ///
    /// This is the only implementation of `data_arguments`: a traversal that already has the
    /// kind calls it directly, so that the expression is not classified a second time.
    ///
    /// # Panics
    ///
    /// Panics for binders and where clauses, which have structured sub-terms that do not
    /// map cleanly to a flat argument list.
    pub fn data_arguments(
        &self,
    ) -> impl DoubleEndedIterator<Item = DataExpressionRef<'a>> + ExactSizeIterator + use<'a> {
        // Skips the leading `ATerm` arguments that are not data sub-expressions.
        let (arguments, skip) = match self {
            // The name and sort.
            DataExpressionKind::Variable(variable) => (variable.arguments(), 2),
            DataExpressionKind::FunctionSymbol(symbol) => (symbol.arguments(), 2),
            // The head symbol.
            DataExpressionKind::Application(application) => (application.arguments(), 1),
            // Int terms carry no `ATerm` arguments.
            DataExpressionKind::MachineNumber(number) => (number.arguments(), 0),
            DataExpressionKind::Abstraction(abstraction) => {
                panic!("data_arguments is not defined for binders: {abstraction}")
            }
            DataExpressionKind::WhereClause(clause) => {
                panic!("data_arguments is not defined for where clauses: {clause}")
            }
        };
        arguments.skip(skip).map(|t| t.into())
    }
}

impl<'a> DataExpressionRef<'a> {
    /// The top-level shape of this expression. The subterms live as long as this reference, so
    /// that a traversal can keep them on an explicit stack.
    ///
    /// # Panics
    ///
    /// Panics if the term is not a data expression, which the conversion into one only checks
    /// in debug builds.
    pub fn kind(&self) -> DataExpressionKind<'a> {
        let term: ATermRef<'a> = self.term.copy();

        // Only the constructor is chosen while the symbols are borrowed: a conversion checks its
        // own predicate in debug builds, which borrows them again. An application is recognised
        // by a lookup on its arity, so it is tested after the single symbol comparisons.
        let construct = DATA_SYMBOLS.with_borrow_mut(|ds| -> fn(ATermRef<'a>) -> DataExpressionKind<'a> {
            if ds.is_data_variable(&term) {
                |term| DataExpressionKind::Variable(term.into())
            } else if ds.is_data_function_symbol(&term) {
                |term| DataExpressionKind::FunctionSymbol(term.into())
            } else if ds.is_data_machine_number(&term) {
                |term| DataExpressionKind::MachineNumber(term.into())
            } else if ds.is_data_application(&term) {
                |term| DataExpressionKind::Application(term.into())
            } else if ds.is_data_binder(&term) {
                |term| DataExpressionKind::Abstraction(term.into())
            } else if ds.is_data_where_clause(&term) {
                |term| DataExpressionKind::WhereClause(term.into())
            } else {
                panic!("not a data expression: {term}")
            }
        });

        construct(term)
    }

    /// Returns the sort of a well-typed data expression, as mCRL2's `data_expression::sort()`:
    ///     - function symbol, variable           -> its declared sort
    ///     - application         h(t_0, ..., t_n) -> the codomain of the sort of h
    ///     - machine number                       -> `@word`
    ///     - `forall`, `exists`                   -> `Bool`
    ///     - `lambda v_0, ..., v_n . b`           -> `S_0 # ... # S_n -> sort(b)`
    ///     - set or bag comprehension over `v: S` -> `Set(S)` or `Bag(S)`
    ///     - `b whr ...`                          -> the sort of `b`
    ///
    /// # Panics
    ///
    /// Panics when the head of an application does not have a function sort, or a comprehension
    /// does not bind exactly one variable; neither happens in a well-typed expression.
    pub fn data_sort(&self) -> SortExpression {
        match self.kind() {
            DataExpressionKind::FunctionSymbol(symbol) => symbol.sort().protect(),
            DataExpressionKind::Variable(variable) => variable.sort().protect(),
            DataExpressionKind::MachineNumber(_) => SortExpression::machine_word(),
            DataExpressionKind::Application(_) => {
                let head: DataExpressionRef<'a> = self.term.arg(0).into();
                let sort = head.data_sort();
                assert!(
                    is_function_sort(&sort),
                    "the head of application {self} has sort {sort}, which is not a function sort"
                );
                SortArrowRef::from(Term::copy(&sort)).codomain().protect()
            }
            DataExpressionKind::Abstraction(abstraction) => {
                let variables = abstraction.variables();
                match abstraction.binder_type() {
                    BinderType::Forall | BinderType::Exists => SortExpression::bool(),
                    BinderType::Lambda => {
                        let domain: Vec<SortExpression> =
                            variables.iter().map(|variable| variable.sort().protect()).collect();
                        SortArrow::new(&domain, &abstraction.body().data_sort()).into()
                    }
                    kind @ (BinderType::SetComp | BinderType::BagComp) => {
                        let mut variables = variables.iter();
                        let (Some(variable), None) = (variables.next(), variables.next()) else {
                            panic!("the comprehension {self} does not bind exactly one variable");
                        };
                        let container = if kind == BinderType::SetComp {
                            ContainerSortKind::Set
                        } else {
                            ContainerSortKind::Bag
                        };
                        SortCons::new(container, variable.sort().protect()).into()
                    }
                }
            }
            DataExpressionKind::WhereClause(clause) => clause.body().data_sort(),
        }
    }

    /// Returns the data sub-expressions of a data expression, see
    /// [DataExpressionKind::data_arguments].
    pub fn data_arguments(&self) -> impl ExactSizeIterator<Item = DataExpressionRef<'a>> + use<'a> {
        self.kind().data_arguments()
    }

    /// Returns the ith argument of a data application.
    pub fn data_arg(&self, index: usize) -> DataExpressionRef<'a> {
        debug_assert!(is_data_application(self), "Term {self:?} is not a data application");
        debug_assert!(
            index + 1 < self.get_head_symbol().arity(),
            "data_arg({index}) is not defined for term {self:?}"
        );

        self.term.arg(index + 1).into()
    }
}

/// Converts an [ATerm] to an untyped data expression.
pub fn to_untyped_data_expression(t: ATerm, variables: Option<&AHashSet<String>>) -> DataExpression {
    let mut builder = TermBuilder::<ATerm, ATerm>::new();
    THREAD_TERM_POOL.with(|tp| {
        builder
            .evaluate(
                tp,
                t,
                |_tp, args, t| {
                    if is_int_term(&t) {
                        // Numerals such as '0' are untyped constants, like any other identifier.
                        return Ok(Yield::Term(
                            DataFunctionSymbol::new(ATermInt::from(t).value().to_string().as_str()).into(),
                        ));
                    }

                    let name = t.get_head_symbol().name();
                    if t.get_head_symbol().arity() == 0 {
                        if variables.is_some_and(|v| v.contains(name)) {
                            // Convert a constant identifier, for example 'x', into an untyped variable.
                            Ok(Yield::Term(DataVariable::new(name).into()))
                        } else {
                            Ok(Yield::Term(DataFunctionSymbol::new(name).into()))
                        }
                    } else {
                        // This is a function symbol applied to a number of arguments. Variables are
                        // only recognised in nullary position, so an applied identifier keeps its
                        // arguments instead of being silently collapsed to a variable.
                        let head = DataFunctionSymbol::new(name);

                        for arg in t.arguments() {
                            args.push(arg.protect());
                        }

                        Ok(Yield::Construct(head.into()))
                    }
                },
                |_tp, input, args| {
                    let args: Vec<ATerm> = args.cloned().collect();
                    Ok(DataApplication::with_args(&input, &args).into())
                },
            )
            .expect("The closures never return an error")
            .into()
    })
}

#[cfg(test)]
mod tests {
    use ahash::AHashSet;
    use merc_aterm::ATerm;
    use merc_aterm::ATermInt;

    use crate::BinderType;
    use crate::ContainerSortKind;
    use crate::DataAbstraction;
    use crate::DataWhereClause;
    use crate::DataWhrDecl;
    use crate::MachineNumber;
    use crate::SortArrow;
    use crate::SortCons;
    use crate::SortExpression;
    use crate::is_data_application;
    use crate::is_data_equation;
    use crate::is_data_machine_number;
    use crate::is_data_variable;

    use super::DataApplication;
    use super::DataEquation;
    use super::DataExpression;
    use super::DataFunctionSymbol;
    use super::DataVariable;

    #[test]
    fn test_function_symbol_with_sort() {
        let sort = SortExpression::nat();
        let f = DataFunctionSymbol::with_sort("f", sort.copy());

        assert_eq!(f.name(), "f");
        assert_eq!(f.sort().protect(), sort);
    }

    #[test]
    fn test_print() {
        merc_utilities::test_logger();

        let a = DataFunctionSymbol::new("a");
        assert_eq!("a", format!("{}", a));

        // Check printing of data applications.
        let f = DataFunctionSymbol::new("f");
        let appl = DataApplication::with_args(&f, &[a]);
        assert_eq!("f(a)", format!("{}", appl));
    }

    #[test]
    fn test_recognizers() {
        let a = DataFunctionSymbol::new("a");
        let f = DataFunctionSymbol::new("f");
        let appl = DataApplication::with_args(&f, &[a]);

        let term: ATerm = appl.into();
        assert!(is_data_application(&term));
    }

    #[test]
    fn test_data_arguments() {
        let a = DataFunctionSymbol::new("a");
        let f = DataFunctionSymbol::new("f");
        let appl = DataApplication::with_args(&f, &[a]);

        assert_eq!(appl.data_arguments().count(), 1);

        let data_expr: DataExpression = appl.clone().into();

        assert_eq!(data_expr.data_arguments().count(), 1);
    }

    #[test]
    fn test_to_data_expression() {
        let expression = DataExpression::from_string("s(s(a, b), c)").unwrap();

        assert_eq!(expression.data_arg(0).data_function_symbol().name(), "s");
        assert_eq!(expression.data_arg(0).data_arg(0).data_function_symbol().name(), "a");
    }

    #[test]
    fn test_machine_number() {
        let term: ATerm = ATermInt::new(42).into();
        assert!(is_data_machine_number(&term));

        let expr: DataExpression = term.into();
        assert_eq!(format!("{expr}"), "42");
        // Machine numbers have no data sub-expressions.
        assert_eq!(expr.data_arguments().count(), 0);
    }

    /// The sort of every kind of data expression, as mCRL2's `data_expression::sort()`.
    #[test]
    fn test_data_sort() {
        let nat = SortExpression::nat();
        let bool_ = SortExpression::bool();
        let f = DataFunctionSymbol::with_sort(
            "f",
            SortExpression::from(SortArrow::new(&[nat.clone(), nat.clone()], &bool_)).copy(),
        );
        let zero: DataExpression = DataFunctionSymbol::with_sort("0", nat.copy()).into();
        let n = DataVariable::with_sort("n", nat.copy());
        let n_: DataExpression = n.clone().into();

        let application: DataExpression = DataApplication::with_args(&f, &[zero.clone(), n_.clone()]).into();
        assert_eq!(application.data_sort(), bool_);

        let number: DataExpression = MachineNumber::new(42).into();
        assert_eq!(number.data_sort(), SortExpression::machine_word());

        let exists: DataExpression =
            DataAbstraction::new(BinderType::Exists, std::slice::from_ref(&n), application.clone()).into();
        assert_eq!(exists.data_sort(), bool_);

        let lambda: DataExpression =
            DataAbstraction::new(BinderType::Lambda, std::slice::from_ref(&n), application.clone()).into();
        assert_eq!(
            lambda.data_sort(),
            SortExpression::from(SortArrow::new(std::slice::from_ref(&nat), &bool_))
        );

        let set: DataExpression =
            DataAbstraction::new(BinderType::SetComp, std::slice::from_ref(&n), application.clone()).into();
        assert_eq!(
            set.data_sort(),
            SortExpression::from(SortCons::new(ContainerSortKind::Set, nat.clone()))
        );

        let where_clause: DataExpression =
            DataWhereClause::new(application.clone(), &[DataWhrDecl::new(n, zero)]).into();
        assert_eq!(where_clause.data_sort(), bool_);

        // A higher-order application: the head is the lambda above.
        let higher_order: DataExpression = DataApplication::with_args(&lambda, &[n_]).into();
        assert_eq!(higher_order.data_sort(), bool_);
    }

    #[test]
    fn test_variable_sort() {
        let var = DataVariable::new("x");
        assert_eq!(var.name(), "x");

        let expr: DataExpression = var.into();
        assert!(is_data_variable(&expr));
        assert_eq!(expr.data_sort().name(), "@no_value@");
        assert_eq!(expr.data_arguments().count(), 0);
    }

    #[test]
    fn test_from_string_untyped_variable() {
        let vars = AHashSet::from_iter(["x".to_string()]);
        let expr = DataExpression::from_string_untyped("f(x, a)", &vars).unwrap();

        // 'x' is recognised as a variable, 'a' stays a function symbol.
        assert!(is_data_variable(&expr.data_arg(0)));
        assert_eq!(expr.data_arg(1).data_function_symbol().name(), "a");
    }

    #[test]
    fn test_from_string_untyped_applied_identifier_keeps_args() {
        // 'x' is in the variable set but appears applied; it must stay an application rather than
        // collapsing to a variable and silently dropping its argument.
        let vars = AHashSet::from_iter(["x".to_string()]);
        let expr = DataExpression::from_string_untyped("x(a)", &vars).unwrap();

        assert!(is_data_application(&expr));
        assert_eq!(expr.data_function_symbol().name(), "x");
        assert_eq!(expr.data_arguments().count(), 1);
    }

    #[test]
    fn test_data_equation_unconditional() {
        let sort = SortExpression::nat();
        let x = DataVariable::with_sort("x", sort.copy());
        let lhs: DataExpression =
            DataApplication::with_args(&DataFunctionSymbol::new("f"), std::slice::from_ref(&x)).into();
        let rhs: DataExpression = x.clone().into();

        let equation = DataEquation::new(std::slice::from_ref(&x), None, lhs.clone(), rhs.clone());

        assert!(is_data_equation(&equation));
        assert!(equation.condition().is_none());
        assert_eq!(equation.lhs().protect(), lhs);
        assert_eq!(equation.rhs().protect(), rhs);
        assert_eq!(equation.variables().to_vec(), vec![x]);
        assert_eq!(format!("{equation}"), "f(x) = x");
    }

    #[test]
    fn test_data_equation_conditional() {
        let sort = SortExpression::bool();
        let b = DataVariable::with_sort("b", sort.copy());
        let condition: DataExpression = b.clone().into();
        let lhs = DataFunctionSymbol::new("f").into();
        let rhs = DataFunctionSymbol::new("g").into();

        let equation = DataEquation::new(&[b], Some(condition), lhs, rhs);

        assert!(equation.condition().is_some());
        assert_eq!(format!("{equation}"), "b -> f = g");
    }
}
