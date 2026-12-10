/// The options of a [Lineariser](crate::Lineariser).
///
/// Every flag after `control_state` is an optimisation that keeps the behaviour of the
/// result: [LineariseOptions::default] enables all of them, and [LineariseOptions::naive]
/// disables all of them, which gives the textbook linearisation from the same phases.
#[derive(Clone, Debug)]
pub struct LineariseOptions {
    /// The number of fresh equations for sequences of processes that regularisation (Phase 8) may
    /// introduce before the specification is rejected as not regular.
    pub max_regular: usize,

    /// Keep a single `true -> delta` summand, as `mcrl22lps` does, instead of removing every
    /// deadlock summand.
    pub keep_deadlock_summand: bool,

    /// How the control state is encoded in the parameters of the linear process.
    pub control_state: ControlState,

    /// Phase 2: merge the equations that are equal up to their name and the names of their
    /// parameters.
    pub remove_duplicate_equations: bool,

    /// Phase 6: give a fresh equation only the variables that occur free in its body as
    /// parameters, instead of every variable in scope.
    pub minimal_fresh_parameters: bool,

    /// Phase 6: use one fresh equation for equal right operands of `.`.
    pub share_fresh_equations: bool,

    /// Phase 6: distribute the left operand of `.` over a conditional right operand, so that
    /// `p . (c -> q <> r)` becomes `c -> p . q + !c -> p . r`, as `mcrl22lps` does, and branches
    /// that are process instances need no fresh equation.
    pub distribute_conditions: bool,

    /// Phase 6: replace every instance `P(g)` in a tail, and the start of every component, by
    /// `Q(e[d := g])` when the equation of `P` is `P(d) = Q(e)`, following such equations, so
    /// that `P` does not become a control state of its own whose summands are those of `Q`. A
    /// component that is a process instance `P(e)` then starts in the equation of `P` with the
    /// values `e`.
    pub forward_instances: bool,

    /// Phase 7: bring every equation into GNF once, instead of again for every head that calls
    /// it.
    pub memoise_gnf: bool,

    /// Simplify conditions as they are built, and drop summands whose condition is `false`.
    pub simplify_conditions: bool,

    /// Phase 9: replace the parameters of every component that keep their initial value by that
    /// value, as `mcrl22lps` does unless `--no-constelm` is given, so that the conditions of
    /// `||` and `comm` that compare them can be decided.
    pub eliminate_constant_parameters: bool,

    /// Phases 8 and 9: let equations share a parameter of the linear process when their
    /// parameters have the same sort, preferring the same name, and give the equation of a
    /// sequence one parameter for every class of equal arguments of its tail, so that a value
    /// that is passed on unchanged stays in one parameter.
    pub share_parameters: bool,

    /// Phase 9: reset the parameters that the next equation does not use to a fixed value, their
    /// initial value when that is closed and otherwise a representative of their sort, so that
    /// stale values do not enlarge the state space and constant parameters stay constant.
    pub reset_parameters: bool,

    /// Phase 10: apply an `allow` or `block` directly above `||` or `comm` while the summands of
    /// that operator are built, so that the summands that the filter removes are never built.
    pub inline_filters: bool,

    /// Phases 10 and 12: rewrite the conditions of the summands to normal form with the rewriter
    /// of the [Lineariser](crate::Lineariser), and drop the summands whose condition rewrites to
    /// `false`. Disabling it is the `-o` (`--no-rewrite`) of `mcrl22lps`.
    pub rewrite_conditions: bool,

    /// Phase 10: pass to every operator below an `allow` or `block` the multi-actions that can
    /// still become an allowed one above it, through `comm`, `rename` and the operands of `||`,
    /// and leave out every summand with another multi-action while the operator is built, as the
    /// alphabet reduction of `mcrl22lps` does. Without it, only the operator directly below an
    /// `allow` or `block` is filtered (see [LineariseOptions::inline_filters]).
    pub alphabet_reduction: bool,

    /// Phase 10: after `comm`, eliminate every summation variable `d` with a conjunct `d == e` of
    /// its condition by replacing it with `e`, as `mcrl22lps` does unless `-m` (`--no-sumelm`)
    /// is given, so that the operators above have fewer summation variables to combine. It needs
    /// [LineariseOptions::rewrite_conditions], since the one-point rule works on conditions in
    /// normal form.
    pub eliminate_sums: bool,

    /// Phase 10: before a `||` whose operands have more than this many pairs of summands, merge
    /// the summands of each operand with the same action labels into one, so that `||` combines
    /// the clusters instead of every pair of summands; `None` never clusters. The summands of a
    /// cluster are told apart by fresh summation variables of sort `Bool`, see
    /// `merc_lps::transformations::cluster_summands`.
    ///
    /// The default, `Some(0)`, clusters before every `||`, as `mcrl22lps` does unless `-n`
    /// (`--no-cluster`) is given. Clustering every level keeps the conditions of a composition
    /// factorised, a conjunction of small trees, one per operand, which an explorer decides one
    /// selector at a time; clustering only the large compositions builds one tree over complete
    /// products instead, which is much slower to explore (flexray: not explored in 900 s, against
    /// 450 s). The price is that the condition of `comm` on a cluster is no longer decided by
    /// constant elimination, so fewer summands are pruned: `allow` has 198 summands instead of
    /// 28 (`mcrl22lps` has 458).
    pub cluster_above: Option<usize>,

    /// Phase 12: remove the summation variables that do not occur in their summand.
    pub remove_unused_summation_variables: bool,
}

impl LineariseOptions {
    /// Every optimisation disabled.
    pub fn naive() -> Self {
        Self {
            remove_duplicate_equations: false,
            minimal_fresh_parameters: false,
            share_fresh_equations: false,
            distribute_conditions: false,
            memoise_gnf: false,
            simplify_conditions: false,
            forward_instances: false,
            eliminate_constant_parameters: false,
            share_parameters: false,
            reset_parameters: false,
            inline_filters: false,
            alphabet_reduction: false,
            eliminate_sums: false,
            cluster_above: None,
            rewrite_conditions: false,
            remove_unused_summation_variables: false,
            ..Self::default()
        }
    }
}

impl Default for LineariseOptions {
    fn default() -> Self {
        Self {
            max_regular: 1000,
            keep_deadlock_summand: false,
            control_state: ControlState::Counter,
            remove_duplicate_equations: true,
            minimal_fresh_parameters: true,
            share_fresh_equations: true,
            distribute_conditions: true,
            memoise_gnf: true,
            simplify_conditions: true,
            forward_instances: true,
            eliminate_constant_parameters: true,
            share_parameters: true,
            reset_parameters: true,
            inline_filters: true,
            alphabet_reduction: true,
            eliminate_sums: true,
            cluster_above: Some(DEFAULT_CLUSTER_ABOVE),
            rewrite_conditions: true,
            remove_unused_summation_variables: true,
        }
    }
}

/// The encoding of the control state of the linear process, which records which equation of the
/// regular specification the process is in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ControlState {
    /// One parameter of sort `Pos`, which is `k + 1` in the equation with index `k`.
    Counter,
}

/// The default of [LineariseOptions::cluster_above]: the pairs of summands of a `||` above which
/// its operands are clustered, here every `||`.
pub const DEFAULT_CLUSTER_ABOVE: usize = 0;
