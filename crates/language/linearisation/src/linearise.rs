use log::debug;
use log::info;
use merc_lps::LinearProcessSpecification;
use merc_lps::transformations::RepresentativeGenerator;
use merc_sabre::RewriteEngine;

use crate::LinearisationError;
use crate::LineariseOptions;
use crate::Mcrl2ProcessSpecification;
use crate::ProcessExpression;
use crate::linear::ControlEncoding;
use crate::linear::LinearProcess;
use crate::linear::TERMINATE;
use crate::linear::cleanup;
use crate::linear::eliminate_constant_parameters;
use crate::linear::specification;
use crate::linear::to_linear_process;
use crate::normal_form::Call;
use crate::normal_form::forward;
use crate::normal_form::forward_instances;
use crate::normal_form::regularise;
use crate::normal_form::to_gnf;
use crate::normal_form::to_pre_gnf;
use crate::operators;
use crate::operators::MultiActionFilter;
use crate::operators::alphabet;
use crate::operators::cluster;
use crate::operators::communication;
use crate::operators::eliminate_sums;
use crate::operators::hide;
use crate::operators::merge;
use crate::operators::rename;
use crate::preprocess::ParallelTerm;
use crate::preprocess::ProcessTable;
use crate::preprocess::TableExpression;
use crate::preprocess::check_fragment;
use crate::preprocess::classify;
use crate::preprocess::make_hygienic;
use crate::preprocess::remove_duplicate_equations;
use crate::utilities::ConditionRewriter;
use crate::utilities::Naming;
use crate::utilities::Simplifier;

/// Linearises process specifications into linear process specifications with the same
/// behaviour, up to strong bisimilarity.
///
/// The rewriter is given to the constructor, so that the caller chooses the rewrite engine and
/// builds it once. It rewrites the conditions of the summands with
/// [LineariseOptions::rewrite_conditions], and is not used otherwise.
pub struct Lineariser<R> {
    rewriter: R,
    options: LineariseOptions,
}

impl<R: RewriteEngine> Lineariser<R> {
    /// A lineariser with the given options that rewrites with `rewriter`.
    ///
    /// # Preconditions
    ///
    /// `rewriter` is built from the data specification of the specifications that are linearised,
    /// such as the `data_specification` of a [Mcrl2ProcessSpecification].
    pub fn new(rewriter: R, options: LineariseOptions) -> Self {
        Self { rewriter, options }
    }

    /// Linearises the process specification `spec` into a linear process specification with the
    /// same behaviour, up to strong bisimilarity.
    ///
    /// Time, `<<`, `||_` and `dist` are not supported yet and are rejected with
    /// [LinearisationError::UnsupportedConstruct]. The operators `||`, `comm`, `allow`, `block`,
    /// `hide` and `rename` are supported above the sequential processes, as in `mcrl22lps`.
    /// Successful termination is the action `Terminate` followed by deadlock, as in `mcrl22lps`,
    /// and a specification that declares an action `Terminate` itself is rejected with
    /// [LinearisationError::ReservedActionName].
    ///
    /// The result has no name clashes, and its parameters, summation variables and fresh names do
    /// not occur in `spec`.
    pub fn linearise(
        &mut self,
        spec: &Mcrl2ProcessSpecification,
    ) -> Result<LinearProcessSpecification, LinearisationError> {
        let mut rewriter = if self.options.rewrite_conditions {
            ConditionRewriter::new(&mut self.rewriter)
        } else {
            ConditionRewriter::disabled()
        };
        linearise(spec, &self.options, &mut rewriter)
    }
}

/// [Lineariser::linearise], with conditions rewritten by `rewriter`.
fn linearise<R: RewriteEngine>(
    spec: &Mcrl2ProcessSpecification,
    options: &LineariseOptions,
    rewriter: &mut ConditionRewriter<R>,
) -> Result<LinearProcessSpecification, LinearisationError> {
    if spec.action_labels.iter().any(|label| label.name.value() == TERMINATE) {
        return Err(LinearisationError::ReservedActionName {
            name: TERMINATE.to_string(),
        });
    }

    let simplifier = if options.simplify_conditions {
        Simplifier::Syntactic
    } else {
        Simplifier::None
    };
    let mut names = Naming::new(spec);
    info!(
        "Linearising a specification with {} process equations",
        spec.equations.len()
    );

    let mut table = ProcessTable::new(spec);
    debug!("Phase 1: {} equations are reachable from init", table.equations.len());
    if options.remove_duplicate_equations {
        let before = table.equations.len();
        table = remove_duplicate_equations(table);
        debug!("Phase 2: merged {} duplicate equations", before - table.equations.len());
    }
    check_fragment(&table)?;
    debug!("Phase 3: the specification is in the supported fragment");
    let term = classify(&table, &mut names)?;
    info!(
        "Phase 4: {} sequential components, below {} operators",
        components(&term),
        operators(&term)
    );
    let process = linearise_term(&term, None, &table, spec, options, &mut names, simplifier, rewriter)?;

    let lps = specification(spec, process, options);
    let lps = cleanup(lps, options, simplifier, rewriter);
    debug!(
        "Phase 12: {} action summands remain after the cleanup",
        lps.action_summands.len()
    );
    debug_assert!(!lps.has_name_clashes(), "the linearisation has name clashes");
    info!(
        "The linear process has {} parameters and {} action summands",
        lps.process_parameters.len(),
        lps.action_summands.len()
    );
    Ok(lps)
}

/// The linear process of `term`, whose components are sequential process expressions over the
/// equations of `table`: every component is linearised on its own, and the operators above it
/// are applied to its linear process.
///
/// `prune`, when given, keeps every multi-action of `term` that can still contribute to the
/// result of the operators above it, so that the summands with another multi-action are left
/// out. With [LineariseOptions::alphabet_reduction], it is passed down through `comm`, `rename`
/// and the operands of `||` (see [alphabet]). Without it, but with
/// [LineariseOptions::inline_filters], an `allow` or `block` directly above `||` or `comm` is
/// applied while that operator builds its summands.
#[allow(clippy::too_many_arguments)]
fn linearise_term<R: RewriteEngine>(
    term: &ParallelTerm,
    prune: Option<&MultiActionFilter>,
    table: &ProcessTable,
    spec: &Mcrl2ProcessSpecification,
    options: &LineariseOptions,
    names: &mut Naming,
    simplifier: Simplifier,
    rewriter: &mut ConditionRewriter<R>,
) -> Result<LinearProcess, LinearisationError> {
    let reduce = options.alphabet_reduction;
    let operand = |term: &ParallelTerm,
                   prune: Option<&MultiActionFilter>,
                   names: &mut Naming,
                   rewriter: &mut ConditionRewriter<R>| {
        linearise_term(term, prune, table, spec, options, names, simplifier, rewriter)
    };
    // The process of an operator that does not filter itself, without the summands that `prune`
    // removes.
    let pruned = |process: LinearProcess| match prune {
        Some(prune) => operators::filter(process, prune),
        None => process,
    };

    let process = match term {
        ParallelTerm::Allow(..) | ParallelTerm::Block(..) => {
            let (filter, body) = match term {
                ParallelTerm::Allow(set, body) => (MultiActionFilter::allow(set), body),
                ParallelTerm::Block(set, body) => (MultiActionFilter::block(set), body),
                _ => unreachable!("matched above"),
            };
            let below = if reduce {
                Some(alphabet::both(filter.clone(), prune))
            } else if options.inline_filters && matches!(**body, ParallelTerm::Merge(..) | ParallelTerm::Comm(..)) {
                Some(filter.clone())
            } else {
                None
            };
            let process = operand(body, below.as_ref(), names, rewriter)?;
            pruned(operators::filter(process, &filter))
        }
        ParallelTerm::Merge(lhs, rhs) => {
            let below = prune.filter(|_| reduce).map(alphabet::below_merge);
            let mut lhs = operand(lhs, below.as_ref(), names, rewriter)?;
            let mut rhs = operand(rhs, below.as_ref(), names, rewriter)?;
            if let Some(limit) = options.cluster_above
                && lhs.action_summands.len() * rhs.action_summands.len() > limit
            {
                let mut representatives = RepresentativeGenerator::new(&spec.data_specification);
                lhs = cluster(lhs, names, &mut representatives);
                rhs = cluster(rhs, names, &mut representatives);
            }
            let (left, right) = (lhs.action_summands.len(), rhs.action_summands.len());
            let process = merge(lhs, rhs, prune, names, simplifier, rewriter);
            debug!(
                "Phase 10: || of {left} and {right} summands gives {} summands",
                process.action_summands.len()
            );
            process
        }
        ParallelTerm::Comm(set, body) => {
            let below = prune
                .filter(|_| reduce)
                .and_then(|prune| alphabet::before_communication(prune, set));
            let process = operand(body, below.as_ref(), names, rewriter)?;
            let before = process.action_summands.len();
            let process = communication(process, set, prune, simplifier, rewriter);
            debug!(
                "Phase 10: comm on {before} summands gives {} summands",
                process.action_summands.len()
            );
            if options.eliminate_sums {
                eliminate_sums(process, rewriter, names)
            } else {
                process
            }
        }
        ParallelTerm::Hide(set, body) => pruned(hide(operand(body, None, names, rewriter)?, set)),
        ParallelTerm::Rename(set, body) => {
            let below = prune
                .filter(|_| reduce)
                .and_then(|prune| alphabet::before_renaming(prune, set));
            pruned(rename(operand(body, below.as_ref(), names, rewriter)?, set))
        }
        ParallelTerm::Component(body) => {
            let process = linearise_component(body, table, spec, options, names, simplifier)?;
            let process = if options.eliminate_constant_parameters {
                let before = process.parameters.len();
                let process = eliminate_constant_parameters(process, names, simplifier, rewriter);
                debug!(
                    "Phase 9: eliminated {} constant parameters",
                    before - process.parameters.len()
                );
                process
            } else {
                process
            };
            let before = process.action_summands.len();
            let process = pruned(process);
            if process.action_summands.len() < before {
                debug!(
                    "Phase 10: the alphabet of the operators above leaves {} of {before} summands",
                    process.action_summands.len()
                );
            }
            process
        }
    };
    Ok(process)
}

/// The linear process of the sequential process expression `body` over the equations of `table`,
/// by `regular2`: hygiene, pre-GNF, GNF, regularisation, and the assembly with the control state
/// of `options`.
fn linearise_component(
    body: &TableExpression,
    table: &ProcessTable,
    spec: &Mcrl2ProcessSpecification,
    options: &LineariseOptions,
    names: &mut Naming,
    simplifier: Simplifier,
) -> Result<LinearProcess, LinearisationError> {
    let globals = &spec.global_variables;
    let component = table.component(&table.equations[table.init].name, body);
    let component = make_hygienic(component, globals, names);
    let start = Call::new(component.init, Vec::new());
    debug!(
        "Phase 5: a component with {} reachable equations",
        component.equations.len()
    );
    let pre_gnf = to_pre_gnf(component, globals, options, simplifier);
    debug!("Phase 6: {} equations in pre-GNF", pre_gnf.equations.len());
    // A component that is an instance `P(e)` starts in the equation of `P`, and every tail
    // instance of an equation that only calls another calls that one instead.
    let (pre_gnf, start) = if options.forward_instances {
        let start = forward(&pre_gnf, start, names);
        (forward_instances(pre_gnf, names), start)
    } else {
        (pre_gnf, start)
    };
    let gnf = to_gnf(pre_gnf, globals, options, names, simplifier)?;
    debug!(
        "Phase 7: {} summands in GNF",
        gnf.equations
            .iter()
            .map(|equation| equation.summands.len())
            .sum::<usize>()
    );
    let regular = regularise(gnf, start, options.max_regular, options.share_parameters, names)?;
    debug!("Phase 8: {} regular equations", regular.equations.len());
    // The control state is named after the process that the component starts in, as in mcrl22lps.
    let process = match body {
        ProcessExpression::Instance(process, _) => &table.equations[*process].name,
        _ => &table.equations[table.init].name,
    };
    let control = ControlEncoding::new(options.control_state, process, names, spec.number_encoding);
    let process = to_linear_process(&regular, &control, &spec.data_specification, options, names, simplifier);
    debug!(
        "Phase 9: the component has {} parameters and {} action summands",
        process.parameters.len(),
        process.action_summands.len()
    );
    Ok(process)
}

/// The number of sequential components of `term`.
fn components(term: &ParallelTerm) -> usize {
    match term {
        ParallelTerm::Component(_) => 1,
        ParallelTerm::Merge(lhs, rhs) => components(lhs) + components(rhs),
        ParallelTerm::Comm(_, body)
        | ParallelTerm::Allow(_, body)
        | ParallelTerm::Block(_, body)
        | ParallelTerm::Hide(_, body)
        | ParallelTerm::Rename(_, body) => components(body),
    }
}

/// The number of operators of `term` above its components.
fn operators(term: &ParallelTerm) -> usize {
    match term {
        ParallelTerm::Component(_) => 0,
        ParallelTerm::Merge(lhs, rhs) => 1 + operators(lhs) + operators(rhs),
        ParallelTerm::Comm(_, body)
        | ParallelTerm::Allow(_, body)
        | ParallelTerm::Block(_, body)
        | ParallelTerm::Hide(_, body)
        | ParallelTerm::Rename(_, body) => 1 + operators(body),
    }
}
