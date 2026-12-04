use log::debug;
use mcrl2::DataRewriter;
use mcrl2::SrfPbes;
use oxidd::ldd::LDDFunction;
use oxidd::ldd::LDDManagerRef;
use oxidd::ldd::Value;

use merc_symbolic::ExplorationStrategy;
use merc_symbolic::ReachabilityOptions;
use merc_symbolic::SymbolicLPS;
use merc_symbolic::SymbolicLps;
use merc_symbolic::SymbolicLpsOptions;
use merc_symbolic::VariableOrder;
use merc_symbolic::reachability_with_options;
use merc_utilities::MercError;
use merc_utilities::Timing;
use merc_vpg::Player;
use merc_vpg::Priority;
use merc_vpg::SymbolicParityGame;

use crate::explore_srf::PbesSrfLps;

/// A PBES explored symbolically into the ingredients of a parity game.
pub struct SymbolicPbes {
    /// The reachable states (BES equations).
    pub vertices: LDDFunction,

    /// The encoded initial state.
    pub initial_vertex: LDDFunction,

    /// Reachable states without an enabled summand.
    pub sinks: LDDFunction,

    /// The symbolic parity game built from `vertices`, `initial_vertex`'s owner/priority partition
    /// and the transition groups learned during exploration.
    pub game: SymbolicParityGame,
}

/// Explores a PBES in SRF normal form into a symbolic parity game, using LDD-based reachability.
///
/// State vectors have layout `[equation_index, param_0, …, param_{n-1}]`. The summand machinery
/// (equation-index gating via `prepare`, condition enumeration, read/write positions) is reused
/// from the explicit [`PbesSrfLps`] through the generic [`SymbolicLps`] adapter, shared with LPS
/// symbolic exploration.
///
/// The `encoding` decides how the equations are distributed over the transition groups and in
/// which order their parameters are stored, mirroring the `--groups` and `--reorder` options of
/// mCRL2's `pbessolvesymbolic`, and `cached` its `--cached` option: every group then remembers the
/// parameter values it has already learned successors for, instead of re-enumerating them.
/// `strategy` selects how the transition groups are applied, as for LPS symbolic exploration.
///
/// Without an explicit variable order ([`VariableOrder::None`]) the equation index is stored at the
/// last level, see [`equation_index_last`]. Every summand reads the equation index, so at the first
/// level it would be the top position of every transition group, and saturation would then fire all
/// groups at the root and lose its locality. An explicit or MINCE order is used as given.
///
/// Deadlock detection is always requested internally regardless of `strategy`, since the resulting
/// sinks are needed to build the game; there is no `--detect-deadlocks` flag here, unlike
/// `merc-sym`/`merc-lps`.
///
/// Builds the game from the interning of the same `SymbolicLps` that reachability ran with; the
/// value → equation-index mapping is only valid for that one `SymbolicLps` and must not be
/// recombined with states obtained from a different one.
#[allow(clippy::too_many_arguments)]
pub fn explore_pbes_symbolic_game(
    storage: &LDDManagerRef,
    srf_pbes: SrfPbes,
    rewriter: DataRewriter,
    encoding: &SymbolicLpsOptions,
    strategy: ExplorationStrategy,
    cached: bool,
    compute_strategy: bool,
    timing: &Timing,
) -> Result<SymbolicPbes, MercError> {
    debug_assert!(
        srf_pbes.is_unified(),
        "explore_pbes_symbolic requires a PBES whose equations share one parameter vector; \
         call `SrfPbes::unify_parameters` on it first"
    );
    let lps = PbesSrfLps::new(srf_pbes, rewriter)?;
    // [EXPERIMENT: see plan/learn-relations-before-saturation.md]
    #[cfg(feature = "metrics")]
    for (position, parameter) in lps.parameters().iter().enumerate() {
        debug!("parameter {}: {parameter}", position + 1);
    }
    let encoding = equation_index_last(encoding, 1 + lps.num_params());
    let symbolic = SymbolicLps::with_options(storage, lps, &encoding)?;
    debug!("{symbolic:?}");

    // `with_options` wraps the LPS in a `PermutedLps` to realise `--reorder`, so the equation
    // index (position 0 of the unpermuted state vector) is not necessarily at level 0.
    let level = symbolic
        .lps()
        .order()
        .iter()
        .position(|&position| position == 0)
        .expect("the equation index (position 0) must appear somewhere in the permutation");

    let options = ReachabilityOptions {
        strategy,
        detect_deadlocks: true,
        cached,
    };
    let result = reachability_with_options(storage, &symbolic, &options, timing)?;
    let sinks = result
        .deadlocks
        .expect("detect_deadlocks was requested, so deadlocks must be Some");

    let info = symbolic.lps().inner().equation_info();
    let blocks: Vec<(Value, Player, Priority)> = symbolic
        .interning()
        .values(level)
        .into_iter()
        .enumerate()
        .map(|(value, equation)| (value as Value, info[equation].player, info[equation].priority))
        .collect();

    let game = SymbolicParityGame::from_block_index(
        storage,
        &result.groups,
        result.states.clone(),
        level,
        &blocks,
        compute_strategy,
    )?;

    Ok(SymbolicPbes {
        vertices: result.states,
        initial_vertex: symbolic.initial_state().clone(),
        sinks,
        game,
    })
}

/// Returns `encoding` where the default order ([`VariableOrder::None`]) is replaced by the order that
/// stores the equation index (position 0 of the `num_positions` positions) at the last level and
/// keeps the parameters in their order, i.e. `1 2 … n-1 0`. Other orders are kept unchanged.
fn equation_index_last(encoding: &SymbolicLpsOptions, num_positions: usize) -> SymbolicLpsOptions {
    let mut encoding = encoding.clone();
    if encoding.order == VariableOrder::None {
        encoding.order = VariableOrder::Explicit((1..num_positions).chain([0]).collect());
    }
    encoding
}

/// Explores a PBES in SRF normal form using symbolic LDD-based reachability, returning only the
/// reachable states.
///
/// A thin wrapper around [`explore_pbes_symbolic_game`] for callers that only need the state count
/// (`--explore-symbolic`), not the game.
pub fn explore_pbes_symbolic(
    storage: &LDDManagerRef,
    srf_pbes: SrfPbes,
    rewriter: DataRewriter,
    encoding: &SymbolicLpsOptions,
    strategy: ExplorationStrategy,
    cached: bool,
    timing: &Timing,
) -> Result<LDDFunction, MercError> {
    Ok(explore_pbes_symbolic_game(storage, srf_pbes, rewriter, encoding, strategy, cached, false, timing)?.vertices)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_equation_index_last_replaces_default_order() {
        let encoding = equation_index_last(&SymbolicLpsOptions::default(), 4);
        assert_eq!(encoding.order, VariableOrder::Explicit(vec![1, 2, 3, 0]));

        // Without parameters only the equation index remains.
        let encoding = equation_index_last(&SymbolicLpsOptions::default(), 1);
        assert_eq!(encoding.order, VariableOrder::Explicit(vec![0]));
    }

    #[test]
    fn test_equation_index_last_keeps_explicit_order() {
        let options = SymbolicLpsOptions {
            order: VariableOrder::Explicit(vec![0, 2, 1]),
            ..SymbolicLpsOptions::default()
        };
        assert_eq!(equation_index_last(&options, 3).order, options.order);
    }
}
