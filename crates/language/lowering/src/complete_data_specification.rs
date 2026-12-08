use std::collections::HashSet;

use merc_aterm::ATerm;
use merc_aterm::Term;
use merc_data::DataEquation;
use merc_data::DataFunctionSymbol;
use merc_data::Mcrl2DataSpecification;
use merc_data::SortExpression;
use merc_data::is_sort_expression;
use merc_data::is_structured_sort;
use merc_syntax::IdDecl;
use merc_syntax::SortDecl;
use merc_syntax::SortId;
use merc_syntax::SourceMap;
use merc_syntax::UntypedDataSpecification;
use merc_typecheck::DataSpecification;
use merc_utilities::MercError;
use merc_utilities::Span;

use crate::lower_data_specification;
use crate::number_encoding;
use crate::raise_sort;

/// The prefix of the placeholder mappings that make the context sorts known to the type checker.
/// These never go through the parser, and the space guarantees that they cannot clash with a name
/// from the file.
const CONTEXT_MAPPING_PREFIX: &str = "context ";

/// Returns true iff `data` already contains the system defined part of a data specification, as
/// the LPS of merc's linearisation does, which stores the complete data specification.
///
/// A `.lps` or `.pbes` file of the mCRL2 toolset stores only the user defined part, whose names
/// are identifiers and so never start with `@`; the system defined part always has such a sort or
/// function symbol, such as `@word`, `@c1` or `@cDub`.
pub fn is_complete(data: &Mcrl2DataSpecification) -> bool {
    data.sorts().iter().any(|sort| sort.name().starts_with('@'))
        || data
            .constructors()
            .iter()
            .chain(data.mappings())
            .any(|symbol| symbol.name().value().starts_with('@'))
}

/// Returns `data` extended with the system defined sorts, constructors, mappings and equations,
/// from which a rewriter can be built. `terms` are the terms of the specification outside `data`,
/// such as the summands of an LPS or the equations of a PBES.
///
/// A `.lps` or `.pbes` file stores only the user defined part of the data specification, and mCRL2
/// generates the rest when it loads one. Here that is done by handing the declarations to the type
/// checker, which instantiates the templates of every sort that it is told about, also the sorts
/// that only occur in `terms` (mCRL2's context sorts), and appending the equations of `data` as
/// they are, so that these are not type checked a second time. The number encoding is the one of
/// these terms, see [number_encoding].
///
/// Expects the sorts of `data` and `terms` to be normalised.
pub fn complete_data_specification<I>(
    data: &Mcrl2DataSpecification,
    terms: I,
) -> Result<Mcrl2DataSpecification, MercError>
where
    I: IntoIterator<Item = ATerm>,
{
    let terms: Vec<ATerm> = data
        .constructors()
        .iter()
        .cloned()
        .map(ATerm::from)
        .chain(data.mappings().iter().cloned().map(ATerm::from))
        .chain(data.equations().iter().cloned().map(ATerm::from))
        .chain(terms)
        .collect();

    let mut untyped = UntypedDataSpecification::default();
    for sort in data.sorts() {
        untyped
            .sort_declarations
            .push(SortDecl::new(sort.name().to_string(), None, Span::default()));
    }
    // An alias of any other sort has been expanded, so it occurs nowhere anymore.
    for alias in data.aliases() {
        let definition = alias.reference().protect();
        if is_structured_sort(&definition) {
            untyped.sort_declarations.push(SortDecl::new(
                alias.name().name().to_string(),
                Some(raise_sort(&definition)),
                Span::default(),
            ));
        }
    }

    let declare = |symbol: &DataFunctionSymbol| {
        IdDecl::<SortId>::new(
            symbol.name().to_string(),
            raise_sort(&symbol.sort().protect()),
            Span::default(),
        )
    };
    untyped.constructor_declarations = data
        .constructors()
        .iter()
        .map(|symbol| declare(symbol).retag())
        .collect();
    untyped.map_declarations = data.mappings().iter().map(|symbol| declare(symbol).retag()).collect();

    let context_sorts = collect_context_sorts(terms.iter().cloned());
    let encoding = number_encoding(terms.iter().cloned());
    untyped
        .map_declarations
        .extend(context_sorts.iter().enumerate().map(|(index, sort)| {
            IdDecl::<SortId>::new(
                format!("{CONTEXT_MAPPING_PREFIX}{index}"),
                raise_sort(sort),
                Span::default(),
            )
            .retag()
        }));

    let typed = DataSpecification::from_untyped_with(untyped, encoding, &mut SourceMap::new())
        .map_err(|error| format!("The data specification is not well typed: {error}"))?;
    let lowered = lower_data_specification(&typed);

    let mut equations: Vec<DataEquation> = data.equations().to_vec();
    equations.extend_from_slice(lowered.equations());
    Ok(Mcrl2DataSpecification::new(
        lowered.sorts().to_vec(),
        lowered.aliases().to_vec(),
        lowered
            .constructors()
            .iter()
            .filter(|symbol| !symbol.name().value().starts_with(CONTEXT_MAPPING_PREFIX))
            .cloned()
            .collect(),
        lowered
            .mappings()
            .iter()
            .filter(|symbol| !symbol.name().value().starts_with(CONTEXT_MAPPING_PREFIX))
            .cloned()
            .collect(),
        equations,
    ))
}

/// Collects the sorts that occur in `terms`. For an LPS these are mCRL2's "context sorts": those
/// for which the system defined operations must exist even when no declaration mentions them.
fn collect_context_sorts<I: IntoIterator<Item = ATerm>>(terms: I) -> Vec<SortExpression> {
    let mut visited: HashSet<ATerm> = HashSet::new();
    let mut sorts: Vec<SortExpression> = Vec::new();
    let mut stack: Vec<ATerm> = terms.into_iter().collect();

    while let Some(term) = stack.pop() {
        if !visited.insert(term.clone()) {
            continue;
        }

        if is_sort_expression(&term) {
            sorts.push(SortExpression::from(term));
        } else {
            stack.extend(term.arguments().map(|argument| argument.protect()));
        }
    }

    sorts
}
