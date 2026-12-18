use std::cell::Cell;
use std::collections::HashMap;
use std::fmt;
use std::hash::Hash;
use std::ops::ControlFlow;

use itertools::Itertools;
use log::debug;
use log::info;

use merc_aterm::ATerm;
use merc_aterm::ATermList;
use merc_aterm::ATermSend;
use merc_aterm::ConcurrentTermSet;
use merc_aterm::ConcurrentTermSetWriter;
use merc_aterm::Symb;
use merc_aterm::Term;
use merc_aterm::structural_cmp;
use merc_data::DataExpression;
use merc_data::DataVariable;
use merc_data::is_bool_literal;
use merc_data::is_undefined_real;
use merc_data::mark_occurrences;
use merc_data::undefined_real;
use merc_enumerate::Outcome;
use merc_explore::CacheLPS;
use merc_explore::CachingStrategy;
use merc_explore::ExplorationStrategy;
use merc_explore::LPS;
use merc_explore::StateEffect;
use merc_explore::Summand;
use merc_explore::configure_rayon_thread_pool;
use merc_explore::explore;
use merc_explore::explore_parallel;
use merc_io::TimeProgress;
use merc_lowering::Pretty;
use merc_lts::ConcurrentLtsBuilder;
use merc_lts::DedupTransitions;
use merc_lts::LtsAction;
use merc_lts::LtsBuilder;
use merc_lts::LtsMultiAction;
use merc_lts::LtsTermLabel;
use merc_lts::MCRL2Action;
use merc_lts::MCRL2ActionLabel;
use merc_lts::MCRL2TimedMultiAction;
use merc_lts::PerStateDedup;
use merc_lts::TransitionLabel;
use merc_rewriter::DataRewriterContext;
use merc_rewriter::InnerDataRewriter;
use merc_sabre::BoundRewriter;
use merc_sabre::InnerRewriter;
use merc_sabre::Rewriter;
use merc_sabre::utilities::SliceSubstitution;
use merc_sabre::utilities::VecSubstitution;
use merc_utilities::MercError;
use merc_utilities::ShardedCounter;
use merc_utilities::Timing;

use crate::ActionSummand;
use crate::LinearProcessSpecification;
use crate::cfg_lps::CfgLinearProcessSpecification;
use crate::io_lps::action_label_term;
use crate::transformations::LpsTransformation;
use crate::transformations::TransformedLps;

/// Periodic progress reporter for LPS exploration, printing the number of
/// discovered states and transitions.
pub fn lps_progress() -> TimeProgress<(usize, usize)> {
    TimeProgress::new(
        |(states, transitions): (usize, usize)| {
            info!("Explored {states} states, {transitions} transitions...");
        },
        1,
    )
}

/// Explore the linear process specification explicitly, forwarding the
/// discovered transitions to `builder`.
///
/// The `transformations` are applied to the LPS first, and `rewriter` evaluates its data expressions,
/// see [`ExplicitLinearProcessSpecification::new`] for the requirements on both.
///
/// When `control_flow` is set, a [`ControlFlowGraph`](crate::ControlFlowGraph)
/// is layered on top of the explicit LPS to prune summands whose control flow
/// guard cannot hold in the current state (see [`CfgLinearProcessSpecification`]).
/// The pruning never changes the explored transition system.
#[allow(clippy::too_many_arguments)]
pub fn explore_lps_explicit<B>(
    builder: &mut B,
    lps: &LinearProcessSpecification,
    rewriter: &InnerDataRewriter,
    transformations: &[LpsTransformation],
    caching: CachingStrategy,
    strategy: ExplorationStrategy,
    control_flow: bool,
    timing: &Timing,
) -> Result<B::LTS, MercError>
where
    B: LtsBuilder<LpsMultiActionLabel>,
{
    if control_flow {
        let lps = CfgLinearProcessSpecification::new(lps, rewriter, transformations)?;
        info!(
            "Control flow analysis identified {} control flow parameter(s)",
            lps.control_flow_parameters().len()
        );
        let result = explore_lps_explicit_impl(builder, &lps, caching, strategy, timing);
        debug!("{}", lps.metrics());
        result
    } else {
        let lps = ExplicitLinearProcessSpecification::new(lps, rewriter, transformations)?;
        debug!("{lps:?}");
        explore_lps_explicit_impl(builder, &lps, caching, strategy, timing)
    }
}

/// Shared exploration driver over any explicit-state [`LPS`] view producing
/// multi-action labels, used by both the plain explicit explorer and the
/// control-flow-pruning variant.
fn explore_lps_explicit_impl<'r, B, L>(
    builder: &mut B,
    lps: &L,
    caching: CachingStrategy,
    strategy: ExplorationStrategy,
    timing: &Timing,
) -> Result<B::LTS, MercError>
where
    B: LtsBuilder<LpsMultiActionLabel>,
    L: LPS<Value = usize, Label = LpsMultiActionLabel, StateInfo = (), Summand = ExplicitSummand<'r>>,
{
    // Only layer the enumeration cache on top of the LPS when a caching strategy
    // is actually requested; otherwise explore the bare LPS directly.
    match caching {
        CachingStrategy::None => run_explore_explicit(builder, lps, strategy, timing),
        _ => {
            let cached = CacheLPS::new(lps, caching);
            let result = run_explore_explicit(builder, &cached, strategy, timing)?;
            debug!("{}", cached.metrics());
            Ok(result)
        }
    }
}

/// Runs the sequential explicit exploration loop over any [`LPS`] view producing
/// multi-action labels, counting states and transitions and finalising the
/// builder. The view is either the bare LPS or one wrapped in [`CacheLPS`].
fn run_explore_explicit<B, M>(
    builder: &mut B,
    lps: &M,
    strategy: ExplorationStrategy,
    timing: &Timing,
) -> Result<B::LTS, MercError>
where
    B: LtsBuilder<LpsMultiActionLabel>,
    M: LPS<Value = usize, Label = LpsMultiActionLabel, StateInfo = ()>,
{
    // Count states and transitions in the exploration closures, driving the periodic progress
    // reporter from `on_transition`.
    let progress = lps_progress();
    let states = Cell::new(0usize);
    let transitions = Cell::new(0usize);

    // Different summands can instantiate to the same (label, successor) pair
    // for a given state, so deduplicate them.
    let mut dedup = PerStateDedup::new();

    let initial = explore(
        lps,
        strategy,
        timing,
        builder,
        |_b: &mut B, _state, _info: &()| {
            states.set(states.get() + 1);
            Ok(())
        },
        |b: &mut B, from, label: &LpsMultiActionLabel, to| {
            dedup.add(from, label, to, |from, label, to| {
                transitions.set(transitions.get() + 1);
                b.add_transition(from, label, to)
            })?;
            progress.print((states.get(), transitions.get() + dedup.len()));
            Ok(())
        },
    )?;

    dedup.flush(|from, label, to| {
        transitions.set(transitions.get() + 1);
        builder.add_transition(from, label, to)
    })?;

    info!(
        "Exploration complete: {} states, {} transitions",
        states.get(),
        transitions.get(),
    );
    builder.require_num_of_states(states.get());

    builder.finish(initial)
}

/// Explores the linear process specification explicitly in parallel across
/// `threads` worker threads, streaming the discovered transitions into
/// `builder`.
///
/// The `rewriter` and `transformations` are as for [`explore_lps_explicit`]; the threads share the
/// rewriter.
#[allow(clippy::too_many_arguments)]
pub fn explore_lps_explicit_parallel<B>(
    builder: &mut B,
    lps: &LinearProcessSpecification,
    rewriter: &InnerDataRewriter,
    transformations: &[LpsTransformation],
    caching: CachingStrategy,
    threads: usize,
    control_flow: bool,
    pinned: bool,
    timing: &Timing,
) -> Result<B::LTS, MercError>
where
    B: ConcurrentLtsBuilder<LpsMultiActionLabel>,
{
    if control_flow {
        let lps = CfgLinearProcessSpecification::new(lps, rewriter, transformations)?;
        info!(
            "Control flow analysis identified {} control flow parameter(s)",
            lps.control_flow_parameters().len()
        );
        let result = explore_lps_explicit_parallel_impl(builder, &lps, caching, threads, pinned, timing);
        debug!("{}", lps.metrics());
        result
    } else {
        let lps = ExplicitLinearProcessSpecification::new(lps, rewriter, transformations)?;
        explore_lps_explicit_parallel_impl(builder, &lps, caching, threads, pinned, timing)
    }
}

/// Shared parallel exploration driver over any explicit-state [`LPS`] view,
/// used by both the plain explicit explorer and the control-flow-pruning
/// variant.
fn explore_lps_explicit_parallel_impl<'r, B, L>(
    builder: &mut B,
    lps: &L,
    caching: CachingStrategy,
    threads: usize,
    pinned: bool,
    timing: &Timing,
) -> Result<B::LTS, MercError>
where
    B: ConcurrentLtsBuilder<LpsMultiActionLabel>,
    L: LPS<Value = usize, Label = LpsMultiActionLabel, StateInfo = (), Summand = ExplicitSummand<'r>> + Sync,
{
    let pool = configure_rayon_thread_pool(threads, pinned)?;

    // Only layer the enumeration cache on top of the LPS when a caching strategy
    // is actually requested; otherwise explore the bare LPS directly.
    match caching {
        CachingStrategy::None => run_explore_explicit_parallel(builder, lps, &pool, timing),
        _ => {
            let cached = CacheLPS::new(lps, caching);
            let result = run_explore_explicit_parallel(builder, &cached, &pool, timing)?;
            debug!("{}", cached.metrics());
            Ok(result)
        }
    }
}

/// Runs the parallel explicit exploration loop over any [`LPS`] view producing
/// multi-action labels, streaming the discovered transitions into the
/// concurrent builder. The view is either the bare LPS or one wrapped in
/// [`CacheLPS`].
fn run_explore_explicit_parallel<B, M>(
    builder: &mut B,
    lps: &M,
    pool: &rayon::ThreadPool,
    timing: &Timing,
) -> Result<B::LTS, MercError>
where
    B: ConcurrentLtsBuilder<LpsMultiActionLabel>,
    M: LPS<Value = usize, Label = LpsMultiActionLabel, StateInfo = ()> + Sync,
{
    // Shared (immutable) reference to the builder used by the worker threads;
    // `ConcurrentLtsBuilder` requires `Sync`, so the workers can add transitions
    // concurrently while the builder synchronises internally.
    let builder_ref: &B = builder;

    // Shared state/transition counts.
    let states = ShardedCounter::new();
    let transitions = ShardedCounter::new();
    let progress = lps_progress();

    // Forwards a state's deduplicated transitions into the shared builder at once, so a locking
    // builder is locked once per state rather than once per transition. Transitions are only
    // counted once they are actually written.
    let flush_state = |from, state_transitions: DedupTransitions<'_, LpsMultiActionLabel>| {
        transitions.add(state_transitions.len() as u64);
        builder_ref.add_transitions_shared(from, state_transitions)
    };

    let initial = timing.measure("explore", || -> Result<_, MercError> {
        pool.install(|| {
            // Each worker gets its own `PerStateDedup`: work is distributed per *state*.
            let (initial, mut locals) = explore_parallel(
                lps,
                PerStateDedup::<LpsMultiActionLabel>::new,
                |_local: &mut PerStateDedup<LpsMultiActionLabel>, _state, _info: &()| {
                    states.increment();
                    Ok(())
                },
                |local: &mut PerStateDedup<LpsMultiActionLabel>, from, label: &LpsMultiActionLabel, to| {
                    if progress.is_due() {
                        progress.print((states.get() as usize, transitions.get() as usize));
                    }
                    local.add_batched(from, label, to, flush_state)
                },
            )?;

            // Each worker's last state is still sitting in its buffer; flush them all now that
            // exploration is complete.
            for local in &mut locals {
                local.flush_batched(flush_state)?;
            }

            Ok(initial)
        })
    })?;

    let total_states = states.get() as usize;
    let total_transitions = transitions.get() as usize;
    info!("Exploration complete: {total_states} states, {total_transitions} transitions");

    // Finalise the builder, recording the total number of states so isolated
    // (deadlock) states are still reflected in the result.
    builder.require_num_of_states(total_states);

    builder.finish(initial)
}

/// The multi-action of a transition, as a `TimedMultAct(actions, time)` term in which the actions
/// are ordered, so that equal multi-actions are the same term.
///
/// Backed by an [ATermSend], so a label can be created on one worker thread and stored in the
/// enumeration cache and the concurrent LTS builders that are shared between threads.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LpsMultiActionLabel {
    term: ATermSend,
}

impl LpsMultiActionLabel {
    /// The multi-action term of this label on the current thread.
    pub fn as_aterm(&self) -> ATerm {
        self.term.protect()
    }

    /// Converts this label into the typed multi-action used by the binary `.lts` format.
    ///
    /// # Errors
    ///
    /// Fails for a timed multi-action, which that format does not support.
    pub fn to_lts_multi_action(&self) -> Result<LtsMultiAction<LtsAction>, MercError> {
        LtsMultiAction::from_mcrl2_aterm(self.as_aterm())
    }
}

impl LtsTermLabel for LpsMultiActionLabel {
    /// Converts through [`LpsMultiActionLabel::to_lts_multi_action`], which checks that the
    /// multi-action is untimed and that its arguments match the sorts of its labels.
    /// [`merc_lts::LtsStream`] does this once per distinct label.
    fn to_lts_term(&self) -> Result<ATerm, MercError> {
        self.to_lts_multi_action()?.to_mcrl2_aterm()
    }
}

impl fmt::Display for LpsMultiActionLabel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let term = self.as_aterm();
        let actions = ATermList::<ATerm>::from(term.arg(0).protect());
        if actions.is_empty() {
            write!(f, "tau")?;
        } else {
            let actions = actions.iter().format_with("|", |action, f| {
                f(&action.arg(0).arg(0).get_head_symbol().name())?;
                let arguments: Vec<DataExpression> = ATermList::<DataExpression>::from(action.arg(1).protect())
                    .iter()
                    .map(|argument| DataExpression::from(argument.protect()))
                    .collect();
                if !arguments.is_empty() {
                    f(&format_args!("({})", arguments.iter().map(Pretty::from).format(", ")))?;
                }
                Ok(())
            });
            write!(f, "{actions}")?;
        }

        let time = DataExpression::from(term.arg(1).protect());
        if !is_undefined_real(&time) {
            write!(f, " @ {}", Pretty::from(&time))?;
        }
        Ok(())
    }
}

impl fmt::Debug for LpsMultiActionLabel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self}")
    }
}

impl TransitionLabel for LpsMultiActionLabel {
    fn tau_label() -> Self {
        LpsMultiActionLabel {
            term: ATermSend::from(multi_action_term(Vec::new(), &undefined_real()).into()),
        }
    }

    fn is_tau_label(&self) -> bool {
        ATermList::<ATerm>::from(self.as_aterm().arg(0).protect()).is_empty()
    }

    fn matches_label(&self, label: &str) -> bool {
        ATermList::<ATerm>::from(self.as_aterm().arg(0).protect())
            .iter()
            .any(|action| action.arg(0).arg(0).get_head_symbol().name() == label)
    }

    fn from_index(_i: usize) -> Self {
        panic!("Cannot generate a random multi-action label for an LPS");
    }
}

/// The term `TimedMultAct(actions, time)`, in which `actions` are put in a canonical order.
fn multi_action_term(mut actions: Vec<MCRL2Action>, time: &DataExpression) -> MCRL2TimedMultiAction {
    actions.sort_by(|left, right| structural_cmp(&left.copy().into(), &right.copy().into()));
    MCRL2TimedMultiAction::new(ATermList::from_double_iter(actions.into_iter()), time.copy())
}

/// Explicit-state view of a linear process that implements the [merc_explore::LPS] trait.
///
/// State vectors are indices into a shared table of the parameter values in normal form. The view
/// is `Sync`: the worker threads read (and clone) its terms, and only the value table is shared
/// mutable state.
pub struct ExplicitLinearProcessSpecification<'r> {
    lps: TransformedLps,
    /// Shared by the worker threads, which each have a context for it.
    rewriter: &'r InnerDataRewriter,
    summands: Vec<ExplicitSummand<'r>>,
    values: ConcurrentTermSet,
    initial_state: Vec<usize>,
}

impl<'r> ExplicitLinearProcessSpecification<'r> {
    /// Prepares `lps` for exploration by applying `transformations`, see [TransformedLps::new] for
    /// what that changes, for the requirements on `lps` and `rewriter`, and for the errors. The
    /// `rewriter` evaluates the data expressions, also during the exploration.
    pub fn new(
        lps: &LinearProcessSpecification,
        rewriter: &'r InnerDataRewriter,
        transformations: &[LpsTransformation],
    ) -> Result<Self, MercError> {
        let lps = TransformedLps::new(lps, rewriter, transformations)?;
        let summands = lps
            .lps()
            .action_summands
            .iter()
            .enumerate()
            .map(|(index, summand)| {
                ExplicitSummand::new(index, summand, &lps.lps().process_parameters, lps.sigma(), rewriter)
            })
            .collect();

        let mut result = ExplicitLinearProcessSpecification {
            lps,
            rewriter,
            summands,
            values: ConcurrentTermSet::new(),
            initial_state: Vec::new(),
        };

        let mut context = result.create_context();
        result.initial_state = result
            .lps
            .lps()
            .initial_state
            .iter()
            .map(|value| result.intern_normal_form(&mut context, value))
            .collect();
        Ok(result)
    }

    /// The LPS that is explored, with the values of its constants.
    pub fn transformed(&self) -> &TransformedLps {
        &self.lps
    }

    /// The process parameter variables in declaration order.
    pub fn parameters(&self) -> &[DataVariable] {
        &self.lps.lps().process_parameters
    }

    /// The value interned at `index`.
    pub fn value(&self, index: usize) -> DataExpression {
        self.values
            .read()
            .get_by_index(index)
            .expect("an interned value must be present")
            .protect()
            .into()
    }

    /// Rewrites `term`, in which at most the constants of [TransformedLps::sigma] occur free.
    pub(crate) fn rewrite_closed(&self, context: &mut ExplicitContext, term: &DataExpression) -> DataExpression {
        self.rewriter
            .rewrite_with(&mut context.rewriter, term, &context.constants)
    }

    /// Rewrites `value` to normal form and interns it, returning its index as used in the state
    /// vectors.
    pub fn intern_normal_form(&self, context: &mut ExplicitContext, value: &DataExpression) -> usize {
        let normal_form = self.rewrite_closed(context, value);
        context.values.insert(&normal_form)
    }
}

/// Per-thread enumeration context for an [ExplicitLinearProcessSpecification].
pub struct ExplicitContext {
    rewriter: DataRewriterContext,
    /// For every summand, the image of its substitution, see [ExplicitSummand::variables].
    images: Vec<Vec<DataExpression>>,
    constants: VecSubstitution,
    values: ConcurrentTermSetWriter,
    labels: HashMap<ATerm, LpsMultiActionLabel>,
    next_state: Vec<usize>,
}

/// A single summand of the LPS, prepared for explicit enumeration.
pub struct ExplicitSummand<'r> {
    index: usize,
    read_indices: Vec<usize>,
    write_indices: Vec<usize>,
    condition: DataExpression,
    summation_variables: Vec<DataVariable>,
    /// The domain of the substitution: the summation variables, followed by the parameters that
    /// are read, followed by the constants that occur in this summand.
    variables: Vec<DataVariable>,
    /// The initial image of the substitution, parallel to `variables`: placeholders for the
    /// summation variables and read parameters, followed by the values of the constants.
    image: Vec<DataExpression>,
    /// The new values of the written parameters, parallel to `write_indices`.
    writes: Vec<DataExpression>,
    actions: Vec<(MCRL2ActionLabel, Vec<DataExpression>)>,
    time: Option<DataExpression>,
    rewriter: &'r InnerDataRewriter,
}

impl<'r> ExplicitSummand<'r> {
    fn new(
        index: usize,
        summand: &ActionSummand,
        parameters: &[DataVariable],
        constants: &VecSubstitution,
        rewriter: &'r InnerDataRewriter,
    ) -> Self {
        debug_assert!(
            summand
                .summation_variables
                .iter()
                .all(|variable| !parameters.contains(variable)),
            "A summation variable shadows a process parameter"
        );

        // An assignment `d := d` leaves `d` unchanged.
        let (write_indices, writes): (Vec<usize>, Vec<DataExpression>) = summand
            .next_state
            .iter()
            .enumerate()
            .filter_map(|(position, value)| Some((position, value.as_ref()?)))
            .filter(|(position, value)| DataExpression::from(parameters[*position].clone()) != **value)
            .map(|(position, value)| (position, value.clone()))
            .unzip();

        let mut terms: Vec<&DataExpression> = writes.iter().collect();
        terms.push(&summand.condition);
        terms.extend(summand.action.time.iter());
        for action in &summand.action.actions {
            terms.extend(action.arguments.iter());
        }

        let occurring = |variables: &[DataVariable]| -> Vec<usize> {
            let mut occurs = vec![false; variables.len()];
            for term in &terms {
                mark_occurrences(*term, variables, &mut occurs);
            }
            (0..variables.len()).filter(|&position| occurs[position]).collect()
        };
        let read_indices = occurring(parameters);
        let used_constants = occurring(constants.variables());

        let summation_variables = summand.summation_variables.clone();
        let mut variables = summation_variables.clone();
        variables.extend(read_indices.iter().map(|&position| parameters[position].clone()));
        variables.extend(used_constants.iter().map(|&index| constants.variables()[index].clone()));

        let placeholder = DataExpression::bool_literal(false);
        let mut image = vec![placeholder; summation_variables.len() + read_indices.len()];
        image.extend(used_constants.iter().map(|&index| constants.values()[index].clone()));

        Self {
            index,
            read_indices,
            write_indices,
            condition: summand.condition.clone(),
            summation_variables,
            variables,
            image,
            writes,
            actions: summand
                .action
                .actions
                .iter()
                .map(|action| (action_label_term(&action.label), action.arguments.clone()))
                .collect(),
            time: summand.action.time.clone(),
            rewriter,
        }
    }

    /// The parameters that are written, as positions in the state vector, parallel to
    /// [ExplicitSummand::writes].
    pub(crate) fn write_indices(&self) -> &[usize] {
        &self.write_indices
    }

    /// The new values of the parameters that this summand writes.
    pub(crate) fn writes(&self) -> &[DataExpression] {
        &self.writes
    }

    /// The summation variables of this summand, in the order in which they are enumerated.
    pub(crate) fn summation_variables(&self) -> &[DataVariable] {
        &self.summation_variables
    }

    /// The condition of this summand.
    pub(crate) fn condition(&self) -> &DataExpression {
        &self.condition
    }
}

impl<'r> LPS for ExplicitLinearProcessSpecification<'r> {
    type Value = usize;
    type Label = LpsMultiActionLabel;
    type StateInfo = ();
    type Summand = ExplicitSummand<'r>;

    fn initial_state(&self) -> Vec<usize> {
        self.initial_state.clone()
    }

    fn summands(&self) -> &[Self::Summand] {
        &self.summands
    }

    fn create_context(&self) -> ExplicitContext {
        ExplicitContext {
            rewriter: self.rewriter.create_context(),
            images: self.summands.iter().map(|summand| summand.image.clone()).collect(),
            constants: self.lps.sigma().clone(),
            values: self.values.writer(),
            labels: HashMap::new(),
            next_state: Vec::new(),
        }
    }

    fn prepare<'a>(&'a self, _context: &mut ExplicitContext, _state: &'a [usize]) -> impl Iterator<Item = usize> + 'a {
        0..self.summands.len()
    }

    fn state_info(&self, _state: &[usize], _context: &ExplicitContext) -> Self::StateInfo {}
}

/// Rewrites the effects of `summand` under the substitution of its variables by `image`, and
/// reports the resulting transition.
fn report_solution<R, F>(
    summand: &ExplicitSummand<'_>,
    rewriter: &mut R,
    image: &[DataExpression],
    values: &mut ConcurrentTermSetWriter,
    labels: &mut HashMap<ATerm, LpsMultiActionLabel>,
    next_state: &mut [usize],
    report: &mut F,
) -> Result<(), MercError>
where
    R: Rewriter,
    F: FnMut(&LpsMultiActionLabel, &[usize]) -> Result<(), MercError>,
{
    let sigma = SliceSubstitution::new(&summand.variables, image);
    for (&position, write) in summand.write_indices.iter().zip(&summand.writes) {
        let value = rewriter.rewrite_with(write, &sigma);
        next_state[position] = values.insert(&value);
    }

    let action_terms = summand
        .actions
        .iter()
        .map(|(label, arguments)| {
            MCRL2Action::new(
                label.copy(),
                ATermList::from_double_iter(
                    arguments
                        .iter()
                        .map(|argument| rewriter.rewrite_with(argument, &sigma))
                        .collect::<Vec<_>>()
                        .into_iter(),
                ),
            )
        })
        .collect();
    let time = match &summand.time {
        Some(time) => rewriter.rewrite_with(time, &sigma),
        None => undefined_real(),
    };
    let term: ATerm = multi_action_term(action_terms, &time).into();

    let label = labels.entry(term).or_insert_with_key(|term| LpsMultiActionLabel {
        term: ATermSend::from(term.clone()),
    });
    report(label, next_state)
}

impl Summand for ExplicitSummand<'_> {
    type Value = usize;
    type Label = LpsMultiActionLabel;
    type Context = ExplicitContext;

    fn read_positions(&self) -> &[usize] {
        &self.read_indices
    }

    fn effect(&self) -> StateEffect<'_> {
        StateEffect::Positions(&self.write_indices)
    }

    fn enumerate<F>(&self, context: &mut Self::Context, state: &[usize], mut report: F) -> Result<(), MercError>
    where
        F: FnMut(&Self::Label, &[usize]) -> Result<(), MercError>,
    {
        let ExplicitContext {
            rewriter: rewriter_context,
            images,
            values,
            labels,
            next_state,
            ..
        } = context;
        let image = &mut images[self.index];

        let num_summation_variables = self.summation_variables.len();
        {
            let values = values.set().read();
            for (offset, &position) in self.read_indices.iter().enumerate() {
                image[num_summation_variables + offset] = values
                    .get_by_index(state[position])
                    .expect("an interned value must be present")
                    .protect()
                    .into();
            }
        }

        let condition = self.rewriter.rewrite_with(
            rewriter_context,
            &self.condition,
            &SliceSubstitution::new(
                &self.variables[num_summation_variables..],
                &image[num_summation_variables..],
            ),
        );
        if is_bool_literal(&condition, false) {
            return Ok(());
        }

        next_state.clear();
        next_state.extend_from_slice(state);

        if self.summation_variables.is_empty() {
            if !is_bool_literal(&condition, true) {
                return Err(undecided_condition(&condition));
            }
            let mut rewriter = BoundRewriter::new(self.rewriter, rewriter_context);
            return report_solution(self, &mut rewriter, image, values, labels, next_state, &mut report);
        }

        let outcome = self.rewriter.enumerate_normalized(
            rewriter_context,
            &self.summation_variables,
            condition,
            |rewriter, solution| {
                image[..num_summation_variables].clone_from_slice(solution.values());
                match report_solution(self, rewriter, image, values, labels, next_state, &mut report) {
                    Ok(()) => ControlFlow::Continue(()),
                    Err(error) => ControlFlow::Break(error),
                }
            },
        );

        match outcome {
            Outcome::Exhausted => Ok(()),
            Outcome::Stopped(error) => Err(error),
            Outcome::LimitReached => Err("The enumeration of a summation variable hit a limit".into()),
            Outcome::Undecided(condition) => Err(undecided_condition(&condition)),
            Outcome::NotEnumerable(variable, reason) => Err(format!(
                "Summation variable {} cannot be enumerated: {reason:?}",
                variable.name()
            )
            .into()),
        }
    }
}

/// The error for a closed condition that did not rewrite to a boolean.
fn undecided_condition(condition: &DataExpression) -> MercError {
    format!(
        "The condition of a summand did not rewrite to true or false: {}",
        Pretty::from(condition)
    )
    .into()
}

impl fmt::Debug for ExplicitLinearProcessSpecification<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "ExplicitLinearProcessSpecification:")?;
        for summand in &self.summands {
            writeln!(
                f,
                "  summand {}: read {:?}, write {:?}",
                summand.index, summand.read_indices, summand.write_indices
            )?;
        }
        Ok(())
    }
}
