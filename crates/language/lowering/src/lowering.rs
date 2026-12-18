use std::cmp::Ordering;
use std::collections::HashMap;
use std::collections::HashSet;

use merc_data::BasicSort;
use merc_data::BinderType;
use merc_data::ContainerSortKind;
use merc_data::DataAbstraction;
use merc_data::DataApplication;
use merc_data::DataEquation;
use merc_data::DataExpression;
use merc_data::DataFunctionSymbol;
use merc_data::DataVariable;
use merc_data::DataWhereClause;
use merc_data::DataWhrDecl;
use merc_data::MachineNumber;
use merc_data::Mcrl2DataSpecification;
use merc_data::SortAlias;
use merc_data::SortArrow;
use merc_data::SortCons;
use merc_data::SortExpression as DataSortExpression;
use merc_data::SortStruct;
use merc_data::StructCons;
use merc_data::StructProj;
use merc_number::MACHINEWORD_BITS;
use merc_syntax::BagElement;
use merc_syntax::ComplexSort;
use merc_syntax::ConstructorDecl;
use merc_syntax::DataExpr;
use merc_syntax::DataExprKind;
use merc_syntax::Quantifier;
use merc_syntax::Sort;
use merc_syntax::SortExpression;
use merc_syntax::SortExpressionKind;
use merc_syntax::UntypedDataSpecification;
use merc_typecheck::DataSpecification;
use merc_typecheck::NumberEncoding;
use merc_typecheck::TypedExpression;
use merc_typecheck::internal::EquationTyping;
use merc_typecheck::internal::ExprId;
use merc_typecheck::internal::NameTarget;
use merc_typecheck::internal::ResolvedSort;
use merc_typecheck::internal::ResolvedSortId;
use merc_typecheck::internal::TypeCheckContext;
use merc_typecheck::internal::context;
use merc_typecheck::internal::expression_typing;
use merc_typecheck::internal::instantiate_used_templates;
use merc_typecheck::internal::structured_sorts;

use crate::system_symbols;

/// Converts the resolved sort `id` into the aterm sort it denotes. A declared sort becomes the
/// basic sort with its name.
///
/// # Panics
///
/// When `id` is `Unit` or a type variable, which no data expression has as its own sort.
pub(crate) fn lower_sort(
    ctx: &TypeCheckContext,
    spec: &UntypedDataSpecification,
    id: ResolvedSortId,
) -> DataSortExpression {
    match ctx.sorts.get(id) {
        ResolvedSort::Primitive(sort) => BasicSort::new(sort.name()).into(),
        ResolvedSort::Container { op, subsort } => {
            SortCons::new(container_kind(*op), lower_sort(ctx, spec, *subsort)).into()
        }
        ResolvedSort::Function { domain, range } => {
            let domain: Vec<DataSortExpression> = domain.iter().map(|&sort| lower_sort(ctx, spec, sort)).collect();
            SortArrow::new(&domain, &lower_sort(ctx, spec, *range)).into()
        }
        ResolvedSort::Def(def) => BasicSort::new(ctx.sort_display_name(spec, *def).as_ref()).into(),
        ResolvedSort::TypeVar(_) => unreachable!("type variables are instantiated before lowering"),
    }
}

/// The aterm container kind of `operator`.
fn container_kind(operator: ComplexSort) -> ContainerSortKind {
    match operator {
        ComplexSort::List => ContainerSortKind::List,
        ComplexSort::Set => ContainerSortKind::Set,
        ComplexSort::FSet => ContainerSortKind::FSet,
        ComplexSort::FBag => ContainerSortKind::FBag,
        ComplexSort::Bag => ContainerSortKind::Bag,
    }
}

/// Widens `term` of the number sort `from` to the number sort `to`, one [widen_one_step] at a
/// time.
///
/// Requires `from` to be a subsort of `to` in
/// [SortInterner::partial_cmp](merc_typecheck::internal::SortInterner::partial_cmp); otherwise it
/// does not terminate or panics on `Real`.
fn numeric_coerce(mut term: DataExpression, from: Sort, to: Sort, encoding: NumberEncoding) -> DataExpression {
    let mut current = from;

    while current != to {
        (term, current) = widen_one_step(term, current, encoding);
    }

    term
}

/// Widens `term` of the number sort `from` to its nearest strict supersort, returning the
/// wrapped term and its new sort.
///
/// Each step applies a constructor rather than a conversion mapping, so `Pos`
/// to `Real` becomes `@cReal(@cInt(@cNat(x)), @c1)`. The exception is `Pos` to
/// `Nat` in the machine-word encoding, which has no such constructor and uses
/// the `Pos2Nat` mapping.
fn widen_one_step(term: DataExpression, from: Sort, encoding: NumberEncoding) -> (DataExpression, Sort) {
    match from {
        Sort::Pos => {
            let convert = match encoding {
                NumberEncoding::Binary => system_symbols::c_nat(),
                NumberEncoding::MachineWord => system_symbols::pos2nat(),
            };
            (DataApplication::with_args(&convert, &[term]).into(), Sort::Nat)
        }
        Sort::Nat => (
            DataApplication::with_args(&system_symbols::c_int(), &[term]).into(),
            Sort::Int,
        ),
        Sort::Int => (
            DataApplication::with_args(&system_symbols::c_real(), &[term, pos_literal("1", encoding)]).into(),
            Sort::Real,
        ),
        Sort::Real | Sort::Bool => unreachable!("Real/Bool never widen further"),
    }
}

/// Widens `term` of sort `FSet(element)` to `Set(element)`, or of sort
/// `FBag(element)` to `Bag(element)`: `@set(@false_, term)` and
/// `@bag(@zero_, term)` respectively.
fn container_coerce(term: DataExpression, op: ComplexSort, element: DataSortExpression) -> DataExpression {
    match op {
        ComplexSort::FSet => DataApplication::with_args(
            &system_symbols::set_constructor(&element),
            &[system_symbols::false_function(&element).into(), term],
        )
        .into(),
        ComplexSort::FBag => DataApplication::with_args(
            &system_symbols::bag_constructor(&element),
            &[system_symbols::zero_function(&element).into(), term],
        )
        .into(),
        ComplexSort::List | ComplexSort::Set | ComplexSort::Bag => {
            unreachable!("only FSet and FBag widen to another container")
        }
    }
}

/// The binary digits of a non-negative decimal literal, least-significant
/// first. Leading zeros are ignored, so the last bit is `true`, and zero has no
/// bits.
fn decimal_bits_lsb_first(decimal: &str) -> Vec<bool> {
    debug_assert!(!decimal.is_empty(), "decimal literal must not be empty");

    let mut digits: Vec<u8> = decimal
        .trim_start_matches('0')
        .chars()
        .map(|c| c.to_digit(10).expect("a decimal literal only contains digits") as u8)
        .collect();
    let mut bits = Vec::new();

    while !digits.is_empty() {
        let mut remainder = 0u8;

        for digit in &mut digits {
            let value = remainder * 10 + *digit;
            *digit = value / 2;
            remainder = value % 2;
        }

        bits.push(remainder == 1);
        let leading_zeros = digits.iter().take_while(|&&digit| digit == 0).count();
        digits.drain(..leading_zeros);
    }

    bits
}

/// Builds the `Pos` term with the binary digits `bits` (see [decimal_bits_lsb_first]) as the
/// `@c1`/`@cDub` chain.
fn pos_literal_binary(bits: &[bool]) -> DataExpression {
    debug_assert!(
        *bits.last().expect("a Pos literal has at least one bit"),
        "the leading bit of a Pos literal is always set"
    );

    let cdub = system_symbols::c_dub();
    let mut term: DataExpression = system_symbols::c1().into();
    for &bit in bits[..bits.len() - 1].iter().rev() {
        term = DataApplication::with_args(&cdub, &[DataExpression::bool_literal(bit), term]).into();
    }
    term
}

/// The base-`2^64` digits of a non-negative decimal literal, least-significant
/// digit first, packed from its binary expansion. Always yields at least one
/// digit, so zero becomes `[0]`.
fn decimal_words_lsb_first(decimal: &str) -> Vec<u64> {
    let bits = decimal_bits_lsb_first(decimal);

    let mut words: Vec<u64> = bits
        .chunks(MACHINEWORD_BITS as usize)
        .map(|chunk| {
            let mut word = 0u64;
            for (i, &bit) in chunk.iter().enumerate() {
                if bit {
                    word |= 1u64 << i;
                }
            }
            word
        })
        .collect();

    if words.is_empty() {
        words.push(0);
    }
    words
}

/// Folds the base-`2^64` digits of `decimal` into a digit chain, starting from
/// `leading` applied to the most significant digit and wrapping each
/// successively less significant digit in `concat`, an `@concat_digit`
/// overload, which denotes `2^64 * p + w`.
fn digit_chain_literal(decimal: &str, leading: DataFunctionSymbol, concat: DataFunctionSymbol) -> DataExpression {
    let words = decimal_words_lsb_first(decimal);

    let mut digits = words.iter().rev();
    let most = *digits.next().expect("there is always at least one digit");
    let mut term: DataExpression = DataApplication::with_args(&leading, &[MachineNumber::new(most)]).into();
    for &word in digits {
        term = DataApplication::with_args(&concat, &[term, MachineNumber::new(word).into()]).into();
    }
    term
}

/// Builds the `Pos` term for a positive decimal literal.
fn pos_literal(decimal: &str, encoding: NumberEncoding) -> DataExpression {
    match encoding {
        NumberEncoding::Binary => pos_literal_binary(&decimal_bits_lsb_first(decimal)),
        NumberEncoding::MachineWord => digit_chain_literal(
            decimal,
            system_symbols::most_significant_digit(),
            system_symbols::concat_digit_pos(),
        ),
    }
}

/// Builds the `Nat` term for a decimal literal. In the binary encoding this is
/// `@c0` for zero and otherwise `@cNat` wrapping the `Pos` term; in the
/// machine-word encoding it is a digit chain, with zero represented as the
/// single digit `@most_significant_digitNat(0)` rather than `@c0`.
fn nat_literal(decimal: &str, encoding: NumberEncoding) -> DataExpression {
    match encoding {
        NumberEncoding::Binary => {
            let bits = decimal_bits_lsb_first(decimal);
            if bits.is_empty() {
                system_symbols::c0().into()
            } else {
                DataApplication::with_args(&system_symbols::c_nat(), &[pos_literal_binary(&bits)]).into()
            }
        }
        NumberEncoding::MachineWord => digit_chain_literal(
            decimal,
            system_symbols::most_significant_digit_nat(),
            system_symbols::concat_digit_nat(),
        ),
    }
}

/// Builds the `Int` term for a decimal literal: `@cInt` of the `Nat` term. A
/// literal is never negative, because `-` is a separate unary operator, so
/// this never builds `@cNeg`.
fn int_literal(decimal: &str, encoding: NumberEncoding) -> DataExpression {
    DataApplication::with_args(&system_symbols::c_int(), &[nat_literal(decimal, encoding)]).into()
}

/// Builds the `Real` term for a decimal literal: `@cReal(n, 1)`.
fn real_literal(decimal: &str, encoding: NumberEncoding) -> DataExpression {
    DataApplication::with_args(
        &system_symbols::c_real(),
        &[int_literal(decimal, encoding), pos_literal("1", encoding)],
    )
    .into()
}

/// Builds the term of sort `sort` that denotes the decimal literal `decimal`.
///
/// Requires that `decimal` denotes a value of `sort`, so it is not `0` when
/// `sort` is `Pos`.
pub(crate) fn lower_number_literal(decimal: &str, sort: Sort, encoding: NumberEncoding) -> DataExpression {
    match sort {
        Sort::Pos => pos_literal(decimal, encoding),
        Sort::Nat => nat_literal(decimal, encoding),
        Sort::Int => int_literal(decimal, encoding),
        Sort::Real => real_literal(decimal, encoding),
        Sort::Bool => unreachable!("a Number literal never infers to Bool"),
    }
}

/// The sides of one lowered equation.
pub(crate) struct LoweredEquation {
    pub(crate) condition: Option<DataExpression>,
    pub(crate) lhs: DataExpression,
    pub(crate) rhs: DataExpression,
}

/// Lowers the condition, left- and right-hand side of one equation, using the sorts and name
/// targets in `typing`.
///
/// Requires that `typing` was inferred for exactly these expressions: the nodes are visited in
/// the order of [`merc_typecheck::internal::for_each_expr_child`], which is how inference numbered
/// them. The narrower side of the equation is widened to the sort of the other side.
///
/// Returns `None` when an expression contains a construct that lowering does not support, or
/// when the two sides have incomparable sorts.
pub(crate) fn lower_equation(
    ctx: &TypeCheckContext,
    spec: &UntypedDataSpecification,
    typing: &EquationTyping,
    condition: Option<&DataExpr>,
    lhs: &DataExpr,
    rhs: &DataExpr,
    encoding: NumberEncoding,
) -> Option<LoweredEquation> {
    let EquationTyping { sorts, names } = typing;

    let mut walker = Lowering {
        ctx,
        spec,
        sorts,
        names,
        next_id: 0,
        encoding,
        literals: HashMap::new(),
    };
    let condition = match condition {
        Some(condition) => Some(walker.lower(condition)?),
        None => None,
    };

    // The ids of both sides are needed to coerce a bare number literal (see `Lowering::coerce`).
    let lhs_id = walker.peek_id();
    let lhs = walker.lower(lhs)?;
    let rhs_id = walker.peek_id();
    let rhs = walker.lower(rhs)?;
    walker.debug_assert_walked_all();
    let lhs_sort = sorts[*lhs_id];
    let rhs_sort = sorts[*rhs_id];
    let (lhs, rhs) = match ctx.sorts.partial_cmp(lhs_sort, rhs_sort)? {
        Ordering::Equal => (lhs, rhs),
        Ordering::Less => (walker.coerce(lhs_id, lhs, lhs_sort, rhs_sort)?, rhs),
        Ordering::Greater => (lhs, walker.coerce(rhs_id, rhs, rhs_sort, lhs_sort)?),
    };

    Some(LoweredEquation { condition, lhs, rhs })
}

/// Lowers the expression `expr`, type checked against `data`, to a term that a rewriter built
/// from [`lower_data_specification`] of `data` accepts.
///
/// # Panics
///
/// When lowering does not support a construct that type checking accepted, which is a bug.
pub fn lower_expression(data: &DataSpecification, expr: &TypedExpression) -> DataExpression {
    lower_typed_expression(
        context(data),
        data.data_specification(),
        expression_typing(expr),
        expr.expression(),
        data.number_encoding(),
    )
    .unwrap_or_else(|| {
        panic!(
            "expression '{}' passed inference but failed lowering",
            expr.expression()
        )
    })
}

/// Lowers a single expression with its `typing`, as [lower_equation] does for the sides of an
/// equation. Returns `None` when the expression contains an unsupported construct.
pub(crate) fn lower_typed_expression(
    ctx: &TypeCheckContext,
    spec: &UntypedDataSpecification,
    typing: &EquationTyping,
    expr: &DataExpr,
    encoding: NumberEncoding,
) -> Option<DataExpression> {
    let EquationTyping { sorts, names } = typing;

    let mut walker = Lowering {
        ctx,
        spec,
        sorts,
        names,
        next_id: 0,
        encoding,
        literals: HashMap::new(),
    };
    let lowered = walker.lower(expr)?;
    walker.debug_assert_walked_all();
    Some(lowered)
}

/// Lowers expressions node by node, reading each node's sort and name target from the typing
/// that inference computed for it.
struct Lowering<'a> {
    ctx: &'a TypeCheckContext,
    spec: &'a UntypedDataSpecification,
    sorts: &'a [ResolvedSortId],
    names: &'a HashMap<ExprId, NameTarget>,
    /// The [ExprId] of the next node [Self::lower] visits. [Self::lower] visits the children of a
    /// node in the order of [`merc_typecheck::internal::for_each_expr_child`], so this counter
    /// reproduces the numbering of inference.
    next_id: usize,
    /// How numeric literals and numeric coercions are represented.
    encoding: NumberEncoding,
    /// The decimal text of every number literal visited so far, so that [Self::coerce] can
    /// rebuild a literal at its target sort.
    literals: HashMap<ExprId, String>,
}

impl Lowering<'_> {
    /// The [ExprId] the next [Self::lower] call assigns to its expression.
    fn peek_id(&self) -> ExprId {
        ExprId::new(self.next_id)
    }

    /// Checks, after every root is lowered, that the walk visited exactly the nodes inference
    /// numbered. A walk that skipped or revisited a node would read another node's sort.
    fn debug_assert_walked_all(&self) {
        debug_assert_eq!(
            self.next_id,
            self.sorts.len(),
            "lowering visited a different number of nodes than inference numbered; the walk order \
             diverged from for_each_expr_child"
        );
    }

    /// Lowers `expr`, or returns `None` when it contains an unsupported construct.
    fn lower(&mut self, expr: &DataExpr) -> Option<DataExpression> {
        let id = self.peek_id();
        self.next_id += 1;
        let sort = self.sorts[*id];

        match &expr.node {
            // The target of both is recorded in `names`.
            DataExprKind::Id(name) | DataExprKind::Resolved(name, _) => self.lower_id(id, name, sort),
            DataExprKind::Number(value) => {
                self.literals.insert(id, value.clone());
                self.lower_number(sort, value)
            }
            DataExprKind::Bool(value) => Some(DataExpression::bool_literal(*value)),
            DataExprKind::Application { function, arguments } => self.lower_application(sort, function, arguments),
            DataExprKind::EmptyList => Some(self.lower_empty_container(sort, ComplexSort::List)),
            DataExprKind::EmptySet => Some(self.lower_empty_container(sort, ComplexSort::FSet)),
            DataExprKind::EmptyBag => Some(self.lower_empty_container(sort, ComplexSort::FBag)),
            DataExprKind::Set(members) => self.lower_set(sort, members),
            DataExprKind::Bag(members) => self.lower_bag(sort, members),
            DataExprKind::SetBagComp { variable, predicate } => self.lower_setbagcomp(sort, variable, predicate),
            DataExprKind::Lambda { variables, body } => self.lower_lambda(sort, variables, body),
            DataExprKind::Quantifier { op, variables, body } => self.lower_quantifier(*op, variables, body),
            DataExprKind::Whr { expr, assignments } => self.lower_whr(expr, assignments),
            DataExprKind::List(_)
            | DataExprKind::Unary { .. }
            | DataExprKind::Binary { .. }
            | DataExprKind::FunctionUpdate { .. } => {
                unreachable!("desugaring removes this expression form before inference")
            }
        }
    }

    /// Widens `term`, lowered from node `id`, from sort `from` to sort `to`: with [numeric_coerce]
    /// for numbers, [container_coerce] for finite sets and bags, and by eta-expansion for a
    /// function whose range widens. Returns `term` unchanged when `from` is `to`, and `None` when
    /// [merc_typecheck::internal::SortInterner::is_materializable] rejects the pair.
    ///
    /// A number literal is rebuilt at `to` instead of wrapped, as the mCRL2 type checker does. In
    /// the binary encoding both give the same term; in the machine-word encoding wrapping would
    /// give `Pos2Nat` around a `Pos` digit chain instead of a `Nat` digit chain.
    fn coerce(
        &self,
        id: ExprId,
        term: DataExpression,
        from: ResolvedSortId,
        to: ResolvedSortId,
    ) -> Option<DataExpression> {
        if from == to {
            return Some(term);
        }
        if !self.ctx.sorts.is_materializable(from, to) {
            return None;
        }

        match (self.ctx.sorts.get(from), self.ctx.sorts.get(to)) {
            (ResolvedSort::Primitive(_), ResolvedSort::Primitive(to_sort)) if self.literals.contains_key(&id) => {
                let decimal = &self.literals[&id];
                Some(lower_number_literal(decimal, *to_sort, self.encoding))
            }
            (ResolvedSort::Primitive(from_sort), ResolvedSort::Primitive(to_sort)) => {
                Some(numeric_coerce(term, *from_sort, *to_sort, self.encoding))
            }
            (ResolvedSort::Container { op, subsort }, ResolvedSort::Container { .. }) => {
                let element = lower_sort(self.ctx, self.spec, *subsort);
                Some(container_coerce(term, *op, element))
            }
            (
                ResolvedSort::Function {
                    domain,
                    range: from_range,
                },
                ResolvedSort::Function { range: to_range, .. },
            ) => {
                let (domain, from_range, to_range) = (domain.clone(), *from_range, *to_range);
                let vars: Vec<DataVariable> = domain
                    .iter()
                    .enumerate()
                    .map(|(i, &sort)| {
                        DataVariable::with_sort(
                            format!("@eta{i}").as_str(),
                            lower_sort(self.ctx, self.spec, sort).copy(),
                        )
                    })
                    .collect();
                let args: Vec<DataExpression> = vars.iter().map(|v| v.clone().into()).collect();
                let applied = DataApplication::with_args(&term, &args).into();
                let coerced = self.coerce(id, applied, from_range, to_range)?;
                Some(DataAbstraction::new(BinderType::Lambda, &vars, coerced).into())
            }
            _ => None,
        }
    }

    fn lower_id(&self, id: ExprId, name: &str, sort: ResolvedSortId) -> Option<DataExpression> {
        match self.names.get(&id)? {
            NameTarget::Variable => {
                Some(DataVariable::with_sort(name, lower_sort(self.ctx, self.spec, sort).copy()).into())
            }
            NameTarget::Op { .. } | NameTarget::Builtin => {
                Some(DataFunctionSymbol::with_sort(name, lower_sort(self.ctx, self.spec, sort).copy()).into())
            }
        }
    }

    fn lower_number(&self, sort: ResolvedSortId, value: &str) -> Option<DataExpression> {
        let ResolvedSort::Primitive(sort) = self.ctx.sorts.get(sort) else {
            unreachable!("a Number literal always infers to a primitive numeric sort")
        };
        Some(lower_number_literal(value, *sort, self.encoding))
    }

    fn lower_application(
        &mut self,
        sort: ResolvedSortId,
        function: &DataExpr,
        arguments: &[DataExpr],
    ) -> Option<DataExpression> {
        // Each argument's own id is looked up before lowering it, so `coerce` can tell a bare
        // number literal from a term that merely has its sort.
        let mut argument_terms = Vec::with_capacity(arguments.len());
        let mut argument_sorts = Vec::with_capacity(arguments.len());
        let mut argument_ids = Vec::with_capacity(arguments.len());
        for argument in arguments {
            let argument_id = self.peek_id();
            argument_ids.push(argument_id);
            argument_sorts.push(self.sorts[*argument_id]);
            argument_terms.push(self.lower(argument)?);
        }
        let function_sort = self.sorts[*self.peek_id()];
        let function_term = self.lower(function)?;

        let ResolvedSort::Function { domain, range } = self.ctx.sorts.get(function_sort) else {
            unreachable!("an applied expression always infers to a function sort")
        };
        debug_assert_eq!(*range, sort, "the application's own sort is the function's range");
        if domain.len() != argument_sorts.len() {
            return None;
        }
        // Each argument widens to its domain position if needed: the domain
        // is cloned first since `coerce` below needs `self.ctx` again, which
        // this `match` already borrows through `function_sort`.
        let domain = domain.clone();

        let mut coerced_terms = Vec::with_capacity(argument_terms.len());
        for (((term, arg_sort), arg_id), &dom_sort) in argument_terms
            .into_iter()
            .zip(argument_sorts)
            .zip(argument_ids)
            .zip(domain.iter())
        {
            coerced_terms.push(self.coerce(arg_id, term, arg_sort, dom_sort)?);
        }

        Some(DataApplication::with_args(&function_term, &coerced_terms).into())
    }

    /// Builds the empty list, finite set or finite bag of the container sort `sort`.
    fn lower_empty_container(&self, sort: ResolvedSortId, op: ComplexSort) -> DataExpression {
        let ResolvedSort::Container {
            subsort: element_id, ..
        } = self.ctx.sorts.get(sort)
        else {
            unreachable!("an empty container always infers to a container sort")
        };
        let element = lower_sort(self.ctx, self.spec, *element_id);
        match op {
            ComplexSort::List => system_symbols::empty_list(&element),
            ComplexSort::FSet => system_symbols::empty_fset(&element),
            ComplexSort::FBag => system_symbols::empty_fbag(&element),
            _ => unreachable!("lower_empty_container only handles List/FSet/FBag"),
        }
        .into()
    }

    /// Lowers the set literal `{m1, m2}` of sort `FSet(S)` to `@fset_insert(m1, @fset_insert(m2, {}))`,
    /// widening each member to `S`.
    fn lower_set(&mut self, sort: ResolvedSortId, members: &[DataExpr]) -> Option<DataExpression> {
        let ResolvedSort::Container {
            subsort: element_id, ..
        } = self.ctx.sorts.get(sort)
        else {
            unreachable!("Set literal always infers to FSet(S)")
        };
        let element_id = *element_id;
        let element = lower_sort(self.ctx, self.spec, element_id);
        let fset_insert = system_symbols::fset_insert(&element);

        let empty: DataExpression = system_symbols::empty_fset(&element).into();
        let mut lowered = Vec::with_capacity(members.len());
        for member in members {
            let member_id = self.peek_id();
            let member_sort = self.sorts[*member_id];
            let member_term = self.lower(member)?;
            lowered.push((member_id, member_term, member_sort));
        }
        let mut result = empty;
        for (member_id, member_term, member_sort) in lowered.into_iter().rev() {
            let coerced = self.coerce(member_id, member_term, member_sort, element_id)?;
            result = DataApplication::with_args(&fset_insert, &[coerced, result]).into();
        }
        Some(result)
    }

    /// Lowers the bag literal `{e1: m1, e2: m2}` of sort `FBag(S)` to
    /// `@fbag_cinsert(e1, m1, @fbag_cinsert(e2, m2, {:}))`, widening each element to `S` and each
    /// multiplicity to `Nat`.
    fn lower_bag(&mut self, sort: ResolvedSortId, members: &[BagElement]) -> Option<DataExpression> {
        let ResolvedSort::Container {
            subsort: element_id, ..
        } = self.ctx.sorts.get(sort)
        else {
            unreachable!("Bag literal always infers to FBag(S)")
        };
        let element_id = *element_id;
        let nat_id = self.ctx.sorts.nat_sort();
        let element = lower_sort(self.ctx, self.spec, element_id);
        let fbag_cinsert = system_symbols::fbag_cinsert(&element);

        let empty: DataExpression = system_symbols::empty_fbag(&element).into();
        let mut lowered = Vec::with_capacity(members.len());
        for member in members {
            let elem_id = self.peek_id();
            let elem_sort = self.sorts[*elem_id];
            let elem_term = self.lower(&member.expr)?;
            let mult_id = self.peek_id();
            let mult_sort = self.sorts[*mult_id];
            let mult_term = self.lower(&member.multiplicity)?;
            lowered.push((elem_id, elem_term, elem_sort, mult_id, mult_term, mult_sort));
        }
        let mut result = empty;
        for (elem_id, elem_term, elem_sort, mult_id, mult_term, mult_sort) in lowered.into_iter().rev() {
            let coerced_elem = self.coerce(elem_id, elem_term, elem_sort, element_id)?;
            let coerced_mult = self.coerce(mult_id, mult_term, mult_sort, nat_id)?;
            result = DataApplication::with_args(&fbag_cinsert, &[coerced_elem, coerced_mult, result]).into();
        }
        Some(result)
    }

    fn lower_lambda(
        &mut self,
        sort: ResolvedSortId,
        variables: &[merc_syntax::IdDecl],
        body: &DataExpr,
    ) -> Option<DataExpression> {
        let vars: Vec<DataVariable> = variables
            .iter()
            .map(|v| DataVariable::with_sort(v.identifier.as_str(), lower_syntax_sort(&v.sort).copy()))
            .collect();
        let body_id = self.peek_id();
        let body_sort = self.sorts[*body_id];
        let body_term = self.lower(body)?;
        // The range of the lambda can be wider than the sort of its body.
        let ResolvedSort::Function { range, .. } = self.ctx.sorts.get(sort) else {
            unreachable!("a lambda always infers to a function sort")
        };
        let range = *range;
        let body = self.coerce(body_id, body_term, body_sort, range)?;
        Some(DataAbstraction::new(BinderType::Lambda, &vars, body).into())
    }

    fn lower_quantifier(
        &mut self,
        op: Quantifier,
        variables: &[merc_syntax::IdDecl],
        body: &DataExpr,
    ) -> Option<DataExpression> {
        let binder = match op {
            Quantifier::Forall => BinderType::Forall,
            Quantifier::Exists => BinderType::Exists,
        };

        let vars: Vec<DataVariable> = variables
            .iter()
            .map(|v| DataVariable::with_sort(v.identifier.as_str(), lower_syntax_sort(&v.sort).copy()))
            .collect();

        let body = self.lower(body)?;
        Some(DataAbstraction::new(binder, &vars, body).into())
    }

    /// Lowers the comprehension `{ x: S | e }` to `@set(lambda x: S. e, {})` when `sort` is
    /// `Set(S)`, and to `@bag(lambda x: S. e, {:})` when it is `Bag(S)`, as the mCRL2 type checker
    /// does; the `SetComp` and `BagComp` binders are not used. The body of a bag comprehension is
    /// a multiplicity, so it is widened to `Nat`.
    fn lower_setbagcomp(
        &mut self,
        sort: ResolvedSortId,
        variable: &merc_syntax::IdDecl,
        predicate: &DataExpr,
    ) -> Option<DataExpression> {
        let (op, element_id) = match self.ctx.sorts.get(sort) {
            ResolvedSort::Container { op, subsort } => (*op, *subsort),
            _ => unreachable!("SetBagComp always infers to Set or Bag"),
        };
        let element = lower_sort(self.ctx, self.spec, element_id);
        let var = DataVariable::with_sort(variable.identifier.as_str(), element.copy());

        let body_id = self.peek_id();
        let body_sort = self.sorts[*body_id];
        let body = self.lower(predicate)?;

        let body = match op {
            ComplexSort::Set => body,
            ComplexSort::Bag => self.coerce(body_id, body, body_sort, self.ctx.sorts.nat_sort())?,
            _ => unreachable!("SetBagComp infers only to Set or Bag"),
        };
        let characteristic: DataExpression = DataAbstraction::new(BinderType::Lambda, &[var], body).into();

        let (constructor, empty) = match op {
            ComplexSort::Set => (
                system_symbols::set_constructor(&element),
                system_symbols::empty_fset(&element),
            ),
            _ => (
                system_symbols::bag_constructor(&element),
                system_symbols::empty_fbag(&element),
            ),
        };

        Some(DataApplication::with_args(&constructor, &[characteristic, empty.into()]).into())
    }

    fn lower_whr(&mut self, expr: &DataExpr, assignments: &[merc_syntax::Assignment]) -> Option<DataExpression> {
        let mut whr_decls = Vec::with_capacity(assignments.len());
        for assignment in assignments {
            let assignment_sort = self.sorts[*self.peek_id()];
            let assignment_term = self.lower(&assignment.expr)?;
            let var = DataVariable::with_sort(
                assignment.identifier.as_str(),
                lower_sort(self.ctx, self.spec, assignment_sort).copy(),
            );
            whr_decls.push(DataWhrDecl::new(var, assignment_term));
        }
        let body = self.lower(expr)?;
        Some(DataWhereClause::new(body, &whr_decls).into())
    }
}

/// Converts a normalized and desugared syntax sort into the aterm sort it denotes. A named sort
/// becomes the basic sort with that name, and the product domain of a `Function` is flattened.
///
/// # Panics
///
/// On a sort variable or a product outside a function domain, which do not occur after type
/// checking.
pub(crate) fn lower_syntax_sort(sort: &SortExpression) -> DataSortExpression {
    match &sort.node {
        SortExpressionKind::Simple(s) => BasicSort::new(s.name()).into(),
        SortExpressionKind::Complex(op, sub) => SortCons::new(container_kind(*op), lower_syntax_sort(sub)).into(),
        SortExpressionKind::FlattenedFunction { domain, range } => {
            let domain: Vec<DataSortExpression> = domain.iter().map(lower_syntax_sort).collect();
            SortArrow::new(&domain, &lower_syntax_sort(range)).into()
        }
        SortExpressionKind::Function { domain, range } => {
            // The system specification is not flattened.
            let mut flat = Vec::new();
            flatten_product_domain(domain, &mut flat);
            SortArrow::new(&flat, &lower_syntax_sort(range)).into()
        }
        // A declared sort, or a sort parameter of the system specification. In the aterm format
        // a nominal sort is identified by its name.
        SortExpressionKind::Resolved(name, _) | SortExpressionKind::Reference(name) => {
            BasicSort::new(name.as_str()).into()
        }
        SortExpressionKind::TypeVar(_) | SortExpressionKind::ResolvedTypeVar(_) => {
            unreachable!("sort variables are instantiated before lowering")
        }
        SortExpressionKind::Struct { inner } => lower_structured_sort(inner).into(),
        SortExpressionKind::Product { .. } => {
            unreachable!("product sorts are flattened before lowering")
        }
    }
}

/// Lowers the structured sort with the given `constructors`.
fn lower_structured_sort(constructors: &[ConstructorDecl]) -> SortStruct {
    let constructors: Vec<StructCons> = constructors
        .iter()
        .map(|constructor| {
            let projections: Vec<StructProj> = constructor
                .args
                .iter()
                .map(|(projection, sort)| {
                    StructProj::new(
                        projection.as_ref().map(|name| name.node.as_str()),
                        lower_syntax_sort(sort),
                    )
                })
                .collect();
            StructCons::new(
                &constructor.name.node,
                &projections,
                constructor.recogniser.as_ref().map(|name| name.node.as_str()),
            )
        })
        .collect();
    SortStruct::new(&constructors)
}

fn flatten_product_domain(sort: &SortExpression, domain: &mut Vec<DataSortExpression>) {
    match &sort.node {
        SortExpressionKind::Product { lhs, rhs } => {
            flatten_product_domain(lhs, domain);
            flatten_product_domain(rhs, domain);
        }
        _ => domain.push(lower_syntax_sort(sort)),
    }
}

/// Lowers the type checked specification `data` to a [`Mcrl2DataSpecification`] that contains:
///
/// - **sorts**: the sorts the user declared without a right-hand side.
/// - **aliases**: the sorts declared with a right-hand side, in normal form, including the
///   structured sorts.
/// - **constructors, mappings and equations**: those of the user, then those of the structured
///   sorts and the system defined sorts, then the instantiations of the container, function update
///   and comparison templates that `data` uses. Only those of the user are in the [user defined
///   part](Mcrl2DataSpecification::user_defined).
///
/// The result is complete for the terms of `data` itself and for its context sorts. Use
/// [`add_expression_sorts`](crate::add_expression_sorts) first to also cover other terms.
///
/// # Panics
///
/// When an equation that type checking accepted cannot be lowered, which is a bug.
pub fn lower_data_specification(data: &DataSpecification) -> Mcrl2DataSpecification {
    let ctx = context(data);
    let spec = data.data_specification();
    let system = data.system_defined_specification();
    let encoding = data.number_encoding();

    let structured_sorts = structured_sorts(data);
    let structured: HashMap<&str, &SortExpression> = structured_sorts
        .definitions
        .iter()
        .map(|(name, sort)| (name.as_str(), sort))
        .collect();
    // System sorts such as `@NatPair` are declared next to the user's sorts, but the mCRL2 toolset
    // does not list them as sorts either.
    let system_sorts: HashSet<&str> = system
        .sort_declarations
        .iter()
        .map(|decl| decl.identifier.as_str())
        .collect();

    let sorts: Vec<BasicSort> = spec
        .sort_declarations
        .iter()
        .filter(|d| {
            d.expr.is_none()
                && !structured.contains_key(d.identifier.as_str())
                && !system_sorts.contains(d.identifier.as_str())
        })
        .map(|d| BasicSort::new(d.identifier.as_str()))
        .collect();

    let aliases: Vec<SortAlias> = spec
        .sort_declarations
        .iter()
        .filter_map(|d| {
            let expr = d
                .expr
                .as_ref()
                .or_else(|| structured.get(d.identifier.as_str()).copied())?;
            Some(SortAlias::new(
                BasicSort::new(d.identifier.as_str()),
                lower_syntax_sort(expr),
            ))
        })
        .collect();

    let mut constructors: Vec<DataFunctionSymbol> = spec
        .constructor_declarations
        .iter()
        .map(|decl| {
            let id = decl.id.expect("assign_declaration_ids ran before lowering");
            let sort_id = ctx
                .sort_of_constructor
                .get(&id)
                .copied()
                .expect("constructor sorts are all resolved during from_untyped");
            DataFunctionSymbol::with_sort(decl.identifier.as_str(), lower_sort(ctx, spec, sort_id).copy())
        })
        .collect();
    let mut system_constructors = constructors.split_off(structured_sorts.first_constructor);
    for decl in &system.constructor_declarations {
        system_constructors.push(DataFunctionSymbol::with_sort(
            decl.identifier.as_str(),
            lower_syntax_sort(&decl.sort).copy(),
        ));
    }

    let mut mappings: Vec<DataFunctionSymbol> = spec
        .map_declarations
        .iter()
        .map(|decl| {
            let id = decl.id.expect("assign_declaration_ids ran before lowering");
            let sort_id = ctx
                .sort_of_map
                .get(&id)
                .copied()
                .expect("map sorts are all resolved during from_untyped");
            DataFunctionSymbol::with_sort(decl.identifier.as_str(), lower_sort(ctx, spec, sort_id).copy())
        })
        .collect();
    let mut system_mappings = mappings.split_off(structured_sorts.first_mapping);
    for decl in &system.map_declarations {
        system_mappings.push(DataFunctionSymbol::with_sort(
            decl.identifier.as_str(),
            lower_syntax_sort(&decl.sort).copy(),
        ));
    }

    let mut equations: Vec<DataEquation> = Vec::new();
    for eqn_spec in &spec.equation_declarations {
        let eqn_spec_id = eqn_spec.id.expect("assign_declaration_ids ran before lowering");
        let vars: Vec<DataVariable> = eqn_spec
            .variables
            .iter()
            .map(|var| DataVariable::with_sort(var.identifier.as_str(), lower_syntax_sort(&var.sort).copy()))
            .collect();
        for eqn in &eqn_spec.equations {
            let equation_id = eqn.id.expect("assign_declaration_ids ran before lowering");
            let typing = ctx
                .equation_typing
                .get(&(eqn_spec_id, equation_id))
                .expect("equation typings are all resolved during from_untyped")
                .as_ref()
                .expect("a well-typed specification has no equation inference errors");
            let lowered = lower_equation(ctx, spec, typing, eqn.condition.as_ref(), &eqn.lhs, &eqn.rhs, encoding)
                .unwrap_or_else(|| panic!("user equation '{eqn}' passed sort inference but failed lowering"));
            equations.push(DataEquation::new(&vars, lowered.condition, lowered.lhs, lowered.rhs));
        }
    }

    let mut system_equations: Vec<DataEquation> = Vec::new();
    for eqn_spec in &system.equation_declarations {
        let eqn_spec_id = eqn_spec
            .id
            .expect("assign_declaration_ids ran on system before lowering");
        let vars: Vec<DataVariable> = eqn_spec
            .variables
            .iter()
            .map(|var| DataVariable::with_sort(var.identifier.as_str(), lower_syntax_sort(&var.sort).copy()))
            .collect();
        for eqn in &eqn_spec.equations {
            let equation_id = eqn.id.expect("assign_declaration_ids ran on system before lowering");
            let typing = ctx
                .system_equation_typing
                .get(&(eqn_spec_id, equation_id))
                .expect("system equation typings are all resolved during from_untyped")
                .as_ref()
                .expect("a well-typed specification has no system equation inference errors");
            let lowered = lower_equation(ctx, spec, typing, eqn.condition.as_ref(), &eqn.lhs, &eqn.rhs, encoding)
                .unwrap_or_else(|| panic!("system equation '{eqn}' passed sort inference but failed lowering"));
            system_equations.push(DataEquation::new(&vars, lowered.condition, lowered.lhs, lowered.rhs));
        }
    }

    // The instantiations are computed for this call only and are not stored in `data`.
    let (scratch_ctx, generated) = instantiate_used_templates(data);

    for decl in &generated.constructor_declarations {
        system_constructors.push(DataFunctionSymbol::with_sort(
            decl.identifier.as_str(),
            lower_syntax_sort(&decl.sort).copy(),
        ));
    }
    for decl in &generated.map_declarations {
        system_mappings.push(DataFunctionSymbol::with_sort(
            decl.identifier.as_str(),
            lower_syntax_sort(&decl.sort).copy(),
        ));
    }

    for eqn_spec in &generated.equation_declarations {
        let eqn_spec_id = eqn_spec
            .id
            .expect("assign_declaration_ids ran on the generated content above");
        let vars: Vec<DataVariable> = eqn_spec
            .variables
            .iter()
            .map(|var| DataVariable::with_sort(var.identifier.as_str(), lower_syntax_sort(&var.sort).copy()))
            .collect();
        for eqn in &eqn_spec.equations {
            let equation_id = eqn
                .id
                .expect("assign_declaration_ids ran on the generated content above");
            let typing = scratch_ctx
                .system_equation_typing
                .get(&(eqn_spec_id, equation_id))
                .expect("generated equation typings are all resolved by instantiate_used_templates")
                .as_ref()
                .expect("a well-typed template specializes to a well-typed instantiation");
            let lowered = lower_equation(
                &scratch_ctx,
                spec,
                typing,
                eqn.condition.as_ref(),
                &eqn.lhs,
                &eqn.rhs,
                encoding,
            )
            .unwrap_or_else(|| panic!("generated equation '{eqn}' passed sort inference but failed lowering"));
            system_equations.push(DataEquation::new(&vars, lowered.condition, lowered.lhs, lowered.rhs));
        }
    }

    Mcrl2DataSpecification::new(sorts, aliases, constructors, mappings, equations).with_system_defined(
        system_constructors,
        system_mappings,
        system_equations,
    )
}

#[cfg(test)]
mod tests {
    use merc_data::is_container_sort;
    use merc_data::is_function_sort;
    use merc_syntax::DataExpr;
    use merc_syntax::EqnSpecId;
    use merc_syntax::EquationId;
    use merc_syntax::Sort;
    use merc_syntax::SourceMap;
    use merc_syntax::UntypedDataSpecification;
    use merc_typecheck::DataSpecification;
    use merc_typecheck::NumberEncoding;
    use merc_typecheck::internal::context;
    use merc_typecheck::internal::equation_typing;

    use super::DataExpression;
    use super::LoweredEquation;
    use super::decimal_bits_lsb_first;
    use super::lower_equation;
    use super::lower_number_literal;
    use super::lower_sort;
    use super::numeric_coerce;
    use crate::lower_data_specification;
    use crate::lower_expression;

    fn typed(text: &str, encoding: NumberEncoding) -> DataSpecification {
        let untyped = UntypedDataSpecification::parse(text).unwrap();
        DataSpecification::from_untyped_with(untyped, encoding, &mut SourceMap::new()).unwrap()
    }

    /// Lowers the single equation of `text`'s only `eqn` block (the shape
    /// every test spec here uses).
    fn lower(text: &str) -> Option<LoweredEquation> {
        let spec = typed(text, NumberEncoding::default());
        let eqn_spec = &spec.data_specification().equation_declarations[0];
        let eqn = &eqn_spec.equations[0];
        let typing = equation_typing(&spec, (EqnSpecId::new(0), EquationId::new(0)));
        lower_equation(
            context(&spec),
            spec.data_specification(),
            typing,
            eqn.condition.as_ref(),
            &eqn.lhs,
            &eqn.rhs,
            spec.number_encoding(),
        )
    }

    #[test]
    #[cfg_attr(miri, ignore)] // Test is too slow under miri
    fn test_lower_primitive_sort() {
        let spec = typed("map f: Nat;", NumberEncoding::default());
        let sort = lower_sort(
            context(&spec),
            spec.data_specification(),
            context(&spec).sort_of_map[&merc_syntax::MapId::new(0)],
        );
        assert_eq!(sort.to_string(), "Nat");
    }

    #[test]
    #[cfg_attr(miri, ignore)] // Test is too slow under miri
    fn test_lower_generic_sort() {
        let spec = typed("map f: List(Nat);", NumberEncoding::default());
        let sort = lower_sort(
            context(&spec),
            spec.data_specification(),
            context(&spec).sort_of_map[&merc_syntax::MapId::new(0)],
        );
        assert!(is_container_sort(&sort));
    }

    #[test]
    #[cfg_attr(miri, ignore)] // Test is too slow under miri
    fn test_lower_function_sort() {
        let spec = typed("map f: Nat -> Bool;", NumberEncoding::default());
        let sort = lower_sort(
            context(&spec),
            spec.data_specification(),
            context(&spec).sort_of_map[&merc_syntax::MapId::new(0)],
        );
        assert!(is_function_sort(&sort));
    }

    #[test]
    #[cfg_attr(miri, ignore)] // Test is too slow under miri
    fn test_lower_def_sort() {
        let spec = typed("sort D; map f: D;", NumberEncoding::default());
        let sort = lower_sort(
            context(&spec),
            spec.data_specification(),
            context(&spec).sort_of_map[&merc_syntax::MapId::new(0)],
        );
        assert_eq!(sort.to_string(), "D");
    }

    #[test]
    #[cfg_attr(miri, ignore)] // Test is too slow under miri
    fn test_pos_literals() {
        let binary = NumberEncoding::Binary;
        assert_eq!(literal("1", binary), "@c1");
        assert_eq!(literal("2", binary), "@cDub(false, @c1)");
        assert_eq!(literal("3", binary), "@cDub(true, @c1)");
        assert_eq!(literal("5", binary), "@cDub(true, @cDub(false, @c1))");
        assert_eq!(
            literal("255", binary),
            format!("{}@c1{}", "@cDub(true, ".repeat(7), ")".repeat(7))
        );

        let word = NumberEncoding::MachineWord;
        assert_eq!(literal("1", word), "@most_significant_digit(1)");
        assert_eq!(literal("255", word), "@most_significant_digit(255)");
        // Two and three digits, most significant innermost.
        assert_eq!(
            literal(TWO_POW_64, word),
            "@concat_digit(@most_significant_digit(1), 0)"
        );
        assert_eq!(
            literal(TWO_POW_128, word),
            "@concat_digit(@concat_digit(@most_significant_digit(1), 0), 0)"
        );
    }

    #[test]
    #[cfg_attr(miri, ignore)] // Test is too slow under miri
    fn test_leading_zeros_do_not_change_the_value() {
        assert_eq!(decimal_bits_lsb_first("00"), decimal_bits_lsb_first("0"));
        assert_eq!(decimal_bits_lsb_first("007"), decimal_bits_lsb_first("7"));
        for encoding in [NumberEncoding::Binary, NumberEncoding::MachineWord] {
            for sort in [Sort::Nat, Sort::Int, Sort::Real] {
                assert_eq!(
                    lower_number_literal("000", sort, encoding),
                    lower_number_literal("0", sort, encoding)
                );
            }
            for sort in [Sort::Pos, Sort::Nat, Sort::Int, Sort::Real] {
                assert_eq!(
                    lower_number_literal("0042", sort, encoding),
                    lower_number_literal("42", sort, encoding)
                );
            }
        }
        let equation = lower("map n: Nat; eqn n = 00;").expect("00 is a Nat literal");
        assert_eq!(equation.rhs.to_string(), "@c0");
    }

    /// `2^64` and `2^128`, the first values needing two and three machine words.
    const TWO_POW_64: &str = "18446744073709551616";

    const TWO_POW_128: &str = "340282366920938463463374607431768211456";

    #[test]
    #[cfg_attr(miri, ignore)] // Test is too slow under miri
    fn test_nat_literals_machine_word() {
        let e = NumberEncoding::MachineWord;
        // Zero is a single zero digit, not `@c0` as in the binary encoding.
        assert_eq!(
            lower_number_literal("0", Sort::Nat, e).to_string(),
            "@most_significant_digitNat(0)"
        );
        assert_eq!(
            lower_number_literal("42", Sort::Nat, e).to_string(),
            "@most_significant_digitNat(42)"
        );
        assert_eq!(
            lower_number_literal(TWO_POW_64, Sort::Nat, e).to_string(),
            "@concat_digit(@most_significant_digitNat(1), 0)"
        );
    }

    #[test]
    #[cfg_attr(miri, ignore)] // Test is too slow under miri
    fn test_int_and_real_literals_machine_word() {
        let e = NumberEncoding::MachineWord;
        // `@cInt` / `@cReal` are shared with the binary encoding; only the
        // `Nat`/`Pos` payload changes.
        assert_eq!(
            lower_number_literal("0", Sort::Int, e).to_string(),
            "@cInt(@most_significant_digitNat(0))"
        );
        assert_eq!(
            lower_number_literal("7", Sort::Int, e).to_string(),
            "@cInt(@most_significant_digitNat(7))"
        );
        assert_eq!(
            lower_number_literal("1", Sort::Real, e).to_string(),
            "@cReal(@cInt(@most_significant_digitNat(1)), @most_significant_digit(1))"
        );
    }

    #[test]
    #[cfg_attr(miri, ignore)] // Test is too slow under miri
    fn test_pos_to_nat_coercion_differs_per_encoding() {
        // The binary encoding embeds `Pos` into `Nat` with the `@cNat`
        // constructor; the machine-word `Nat` has no such constructor, so it
        // uses the `Pos2Nat` mapping instead.
        let pos: DataExpression = lower_number_literal("1", Sort::Pos, NumberEncoding::Binary);
        let widened = numeric_coerce(pos, Sort::Pos, Sort::Nat, NumberEncoding::Binary);
        assert_eq!(widened.to_string(), "@cNat(@c1)");

        let pos = lower_number_literal("1", Sort::Pos, NumberEncoding::MachineWord);
        let widened = numeric_coerce(pos, Sort::Pos, Sort::Nat, NumberEncoding::MachineWord);
        assert_eq!(widened.to_string(), "Pos2Nat(@most_significant_digit(1))");
    }

    /// The `@cDub` function symbol carries its own function sort `Bool # Pos -> Pos`.
    #[test]
    #[cfg_attr(miri, ignore)] // Test is too slow under miri
    fn test_literal_sort_is_embedded() {
        let mut spec = typed("map f: Bool;", NumberEncoding::Binary);
        let typed = spec.typecheck_expression(&DataExpr::parse("2").unwrap()).unwrap();
        let cdub = lower_expression(&spec, &typed);
        let sort = cdub.data_function_symbol().sort();
        assert!(is_function_sort(&sort));
        assert_eq!(sort.to_string(), "[Bool,Pos] -> Pos");
    }

    #[test]
    #[cfg_attr(miri, ignore)] // Test is too slow under miri
    fn test_user_op_application_no_coercion() {
        assert_eq!(rhs_of("map f: Bool -> Bool; var x: Bool; eqn f(x) = x;", "f(x)"), "x");
    }

    #[test]
    #[cfg_attr(miri, ignore)] // Test is too slow under miri
    fn test_argument_coercion_widens_to_domain() {
        assert_eq!(rhs_of("map f: Nat -> Bool; eqn f(1) = true;", "f(@cNat(@c1))"), "true");
    }

    /// The `[]` constant carries its `List(Nat)` sort.
    #[test]
    #[cfg_attr(miri, ignore)] // Test is too slow under miri
    fn test_empty_list_sort_is_embedded() {
        let lowered = lower_data_specification(&typed("map s: List(Nat); eqn s = [];", NumberEncoding::Binary));
        let equation = lowered
            .equations()
            .iter()
            .find(|equation| equation.lhs().to_string() == "s")
            .unwrap();
        let sort = equation.rhs().data_sort();
        assert!(is_container_sort(&sort));
        assert_eq!(sort.to_string(), "List(Nat)");
    }

    #[test]
    #[cfg_attr(miri, ignore)] // Test is too slow under miri
    fn test_declared_sorts_are_lowered() {
        let text = "sort D; map f: Nat; g: List(Nat); h: Nat -> Bool; k: D; m: Nat # Bool -> List(Nat);";
        assert_eq!(mapping_sort(text, "f"), "Nat");
        assert_eq!(mapping_sort(text, "g"), "List(Nat)");
        assert_eq!(mapping_sort(text, "h"), "[Nat] -> Bool");
        assert_eq!(mapping_sort(text, "k"), "D");
        assert_eq!(mapping_sort(text, "m"), "[Nat,Bool] -> List(Nat)");
    }

    /// A literal is rebuilt at the sort of the equation it occurs in, not wrapped in a coercion.
    #[test]
    #[cfg_attr(miri, ignore)] // Test is too slow under miri
    fn test_literals_at_the_equation_sort() {
        assert_eq!(rhs_of("map p: Pos; eqn p = 1;", "p"), "@c1");
        assert_eq!(rhs_of("map n: Nat; eqn n = 0;", "n"), "@c0");
        assert_eq!(rhs_of("map n: Nat; eqn n = 2;", "n"), "@cNat(@cDub(false, @c1))");
        assert_eq!(rhs_of("map i: Int; eqn i = 0;", "i"), "@cInt(@c0)");
        assert_eq!(rhs_of("map r: Real; eqn r = 0;", "r"), "@cReal(@cInt(@c0), @c1)");
        assert_eq!(rhs_of("map r: Real; eqn r = 1;", "r"), "@cReal(@cInt(@cNat(@c1)), @c1)");
    }

    #[test]
    #[cfg_attr(miri, ignore)] // Test is too slow under miri
    fn test_comparison_and_if_on_declared_sort() {
        assert_eq!(
            rhs_of("sort D; cons d: D; map b: Bool; eqn b = (d == d);", "b"),
            "==(d, d)"
        );
        assert_eq!(
            rhs_of("sort D; cons d: D; map f: D; eqn f = if(true, d, d);", "f"),
            "if(true, d, d)"
        );
    }

    /// The narrower side of an equation is widened, by the constructors directly (`@cNat`), not by a
    /// call to a conversion function such as `Pos2Nat`.
    #[test]
    #[cfg_attr(miri, ignore)] // Test is too slow under miri
    fn test_equation_level_coercion() {
        assert_eq!(rhs_of("map n: Nat; eqn n = 1;", "n"), "@cNat(@c1)");
        assert_eq!(rhs_of("map n: Nat; eqn 1 = n;", "@cNat(@c1)"), "n");
    }

    /// A finite set or bag argument is widened by the `@set`/`@bag` constructor directly, not by the
    /// rewrite-system-only `@setfset`.
    #[test]
    #[cfg_attr(miri, ignore)] // Test is too slow under miri
    fn test_finite_container_argument_widens() {
        assert_eq!(
            rhs_of(
                "map e: FSet(Nat); map s: Set(Nat) -> Bool; eqn s(e) = true;",
                "s(@set(@false_, e))"
            ),
            "true"
        );
        assert_eq!(
            rhs_of(
                "map e: FBag(Nat); map s: Bag(Nat) -> Bool; eqn s(e) = true;",
                "s(@bag(@zero_, e))"
            ),
            "true"
        );
    }

    #[test]
    #[cfg_attr(miri, ignore)] // Test is too slow under miri
    fn test_container_literals() {
        assert_eq!(rhs_of("map s: List(Nat); eqn s = [];", "s"), "[]");
        assert_eq!(rhs_of("map s: FSet(Nat); eqn s = {};", "s"), "{}");
        assert_eq!(rhs_of("map b: FBag(Nat); eqn b = {:};", "b"), "{:}");
        assert_eq!(
            rhs_of("map s: Nat -> FSet(Nat); var n: Nat; eqn s(n) = {n};", "s(n)"),
            "@fset_insert(n, {})"
        );
        assert_eq!(
            rhs_of(
                "map s: Nat # Nat -> FSet(Nat); var n: Nat; m: Nat; eqn s(n, m) = {n, m};",
                "s(n, m)"
            ),
            "@fset_insert(n, @fset_insert(m, {}))"
        );
        // The multiplicity `1` infers `Pos` and is widened to `Nat`, as is the element of `{1}`.
        assert_eq!(
            rhs_of("map b: Nat -> FBag(Nat); var n: Nat; eqn b(n) = {n: 1};", "b(n)"),
            "@fbag_cinsert(n, @cNat(@c1), {:})"
        );
        assert_eq!(
            rhs_of("map s: FSet(Nat); eqn s = {1};", "s"),
            "@fset_insert(@cNat(@c1), {})"
        );
    }

    /// Binders keep their bound variables with the declared sort.
    #[test]
    #[cfg_attr(miri, ignore)] // Test is too slow under miri
    fn test_binders() {
        let x = "DataVarId(x, SortId(Bool))";
        assert_eq!(
            rhs_of("map f: Bool -> Bool; eqn f = lambda x: Bool. x;", "f"),
            format!("Binder(Lambda, [{x}], {x})")
        );
        assert_eq!(
            rhs_of("map b: Bool; eqn b = forall x: Bool. x;", "b"),
            format!("Binder(Forall, [{x}], {x})")
        );
        assert_eq!(
            rhs_of("map b: Bool; eqn b = exists x: Bool. x;", "b"),
            format!("Binder(Exists, [{x}], {x})")
        );
        assert_eq!(
            rhs_of("map f: Bool; var x: Bool; eqn f = x whr x = true end;", "f"),
            format!("Whr({x}, [DataVarIdInit({x}, OpIdNoIndex(true, SortId(Bool)))])")
        );
    }

    /// A comprehension becomes the `@set`/`@bag` constructor applied to its characteristic function,
    /// not a `SetComp` binder.
    #[test]
    #[cfg_attr(miri, ignore)] // Test is too slow under miri
    fn test_comprehensions() {
        assert_eq!(
            rhs_of("map s: Set(Nat); eqn s = { x: Nat | x == 0 };", "s"),
            "@set(Binder(Lambda, [DataVarId(x, SortId(Nat))], DataAppl(OpIdNoIndex(==, SortArrow([SortId(Nat),SortId(Nat)], SortId(Bool))), DataVarId(x, SortId(Nat)), OpIdNoIndex(@c0, SortId(Nat)))), {})"
        );
        // The body counts multiplicities, so it has sort `Nat`.
        assert_eq!(
            rhs_of("map b: Bag(Nat); eqn b = { x: Nat | x + 0 };", "b"),
            "@bag(Binder(Lambda, [DataVarId(x, SortId(Nat))], DataAppl(OpIdNoIndex(+, SortArrow([SortId(Nat),SortId(Nat)], SortId(Nat))), DataVarId(x, SortId(Nat)), OpIdNoIndex(@c0, SortId(Nat)))), {:})"
        );
        // A `Pos` body is widened to `Nat`.
        assert_eq!(
            rhs_of("map b: Bag(Nat); eqn b = { x: Nat | 1 };", "b"),
            "@bag(Binder(Lambda, [DataVarId(x, SortId(Nat))], DataAppl(OpIdNoIndex(@cNat, SortArrow([SortId(Pos)], SortId(Nat))), OpIdNoIndex(@c1, SortId(Pos)))), {:})"
        );
    }

    #[test]
    #[cfg_attr(miri, ignore)] // Test is too slow under miri
    fn test_builtin_operators() {
        assert_eq!(
            rhs_of(
                "map n: Nat # Nat -> Nat; var a: Nat; b: Nat; eqn n(a, b) = a + b;",
                "n(a, b)"
            ),
            "+(a, b)"
        );
        assert_eq!(
            rhs_of(
                "map b: Nat # Set(Nat) -> Bool; var n: Nat; s: Set(Nat); eqn b(n, s) = n in s;",
                "b(n, s)"
            ),
            "in(n, s)"
        );
        assert_eq!(
            rhs_of(
                "map f: Nat -> Bool; map g: Nat -> Nat -> Bool; var n: Nat; eqn g(n) = f[n -> true];",
                "g(n)"
            ),
            "@func_update(f, n, true)"
        );
    }

    /// The right-hand side of the only lowered equation of `text` whose left-hand side prints as
    /// `lhs`; that equation must have no condition.
    #[track_caller]
    fn rhs_of(text: &str, lhs: &str) -> String {
        let lowered = lower_data_specification(&typed(text, NumberEncoding::Binary));
        let equations: Vec<_> = lowered
            .equations()
            .iter()
            .filter(|equation| equation.lhs().to_string() == lhs)
            .collect();
        assert_eq!(equations.len(), 1, "expected one equation with left-hand side {lhs}");
        assert!(equations[0].condition().is_none());
        equations[0].rhs().to_string()
    }

    /// The lowered sort of the only mapping named `name` in `text`.
    #[track_caller]
    fn mapping_sort(text: &str, name: &str) -> String {
        let lowered = lower_data_specification(&typed(text, NumberEncoding::Binary));
        let mappings: Vec<_> = lowered
            .mappings()
            .iter()
            .filter(|mapping| mapping.name().value() == name)
            .collect();
        assert_eq!(mappings.len(), 1, "expected one mapping {name}");
        mappings[0].sort().to_string()
    }

    /// The standalone literal `text` lowered under `encoding`, at its own inferred sort.
    fn literal(text: &str, encoding: NumberEncoding) -> String {
        let mut spec = typed("map f: Bool;", encoding);
        let typed = spec.typecheck_expression(&DataExpr::parse(text).unwrap()).unwrap();
        lower_expression(&spec, &typed).to_string()
    }
}
