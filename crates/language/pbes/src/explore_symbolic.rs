use log::debug;

use merc_explore::LPS;
use merc_symbolic::LddBackend;
use merc_symbolic::OxiddBackend;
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

use crate::explore_srf::SrfExplorer;

/// A PBES that is explored symbolically, with what is needed to solve its parity game.
pub struct SymbolicPbes<B: LddBackend = OxiddBackend> {
    /// The reachable instantiations, which are the vertices of the game.
    pub vertices: B::Ldd,

    /// The singleton set of the initial instantiation.
    pub initial_vertex: B::Ldd,

    /// The vertices without successors, which are won by the player that does not own them.
    pub sinks: B::Ldd,

    /// The parity game.
    pub game: SymbolicParityGame<B>,
}

/// Explores `pbes` into a symbolic parity game.
///
/// The `encoding` decides how the summands are distributed over the transition groups, and in which
/// order the positions of the states are stored. Without an explicit order ([VariableOrder::None])
/// the equation is stored at the last level. Every summand reads it, so at the first level it would be
/// the top of every transition group, and saturation would lose its locality.
///
/// The `options` select how the transition groups are applied. The vertices without successors are
/// always computed, regardless of [ReachabilityOptions::detect_deadlocks]. The game can be solved with
/// a strategy if `compute_strategy` is true.
pub fn explore_pbes_symbolic_game<B: LddBackend>(
    storage: &B,
    pbes: SrfExplorer<'_>,
    encoding: &SymbolicLpsOptions,
    options: &ReachabilityOptions,
    compute_strategy: bool,
    timing: &Timing,
) -> Result<SymbolicPbes<B>, MercError> {
    let encoding = equation_last(&pbes, encoding);
    let symbolic = SymbolicLps::with_options(storage, pbes, &encoding)?;
    debug!("{symbolic:?}");

    let options = ReachabilityOptions {
        detect_deadlocks: true,
        ..*options
    };
    let result = reachability_with_options(storage, &symbolic, &options, timing)?;
    let sinks = result.deadlocks.expect("the deadlocks are requested");

    // The order of the variables determines the level that stores the equation.
    let level = symbolic.lps().position_of(0);
    let info = symbolic.lps().inner().equation_info();
    let blocks: Vec<(u32, Player, Priority)> = symbolic
        .interning()
        .values(level)
        .into_iter()
        .zip(0..)
        .map(|(equation, value)| {
            let (player, priority) = info[equation];
            (value, player, priority)
        })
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

/// Explores `pbes` symbolically and returns its reachable instantiations, without building a game. The
/// arguments are as for [explore_pbes_symbolic_game].
pub fn explore_pbes_symbolic<B: LddBackend>(
    storage: &B,
    pbes: SrfExplorer<'_>,
    encoding: &SymbolicLpsOptions,
    options: &ReachabilityOptions,
    timing: &Timing,
) -> Result<B::Ldd, MercError> {
    let encoding = equation_last(&pbes, encoding);
    let symbolic = SymbolicLps::with_options(storage, pbes, &encoding)?;
    debug!("{symbolic:?}");

    Ok(reachability_with_options(storage, &symbolic, options, timing)?.states)
}

/// Replaces the default order of `encoding` by the one that stores the equation, which is position 0
/// of the states of `pbes`, at the last level and keeps the order of the parameters.
fn equation_last(pbes: &SrfExplorer<'_>, encoding: &SymbolicLpsOptions) -> SymbolicLpsOptions {
    let mut encoding = encoding.clone();
    if encoding.order == VariableOrder::None {
        let num_positions = pbes.initial_state().len();
        encoding.order = VariableOrder::Explicit((1..num_positions).chain([0]).collect());
    }
    encoding
}
