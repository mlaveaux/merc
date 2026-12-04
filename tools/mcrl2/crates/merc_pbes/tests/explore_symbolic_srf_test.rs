use std::path::Path;

use mcrl2::Pbes;
use mcrl2::SrfPbes;
use merc_explore::CachingStrategy;
use merc_explore::ExplorationStrategy;
use merc_symbolic::ExplorationStrategy as SymbolicExplorationStrategy;
use merc_symbolic::LDD_CACHE_CAPACITY;
use merc_symbolic::LDD_NODE_CAPACITY;
use merc_symbolic::LddLenCache;
use merc_symbolic::SymbolicLpsOptions;
use merc_symbolic::VariableOrder;
use merc_symbolic::ldd_len;
use merc_utilities::Timing;
use merc_vpg::PG;
use merc_vpg::ParityGameBuilder;
use merc_vpg::VertexIndex;

use mcrl2::DataRewriter;
use mcrl2::RewriteStrategy;
use merc_pbes::explore_pbes_symbolic;
use merc_pbes::explore_srf_pbes;

/// Converts `pbes` to SRF form and unifies its parameter lists, as every
/// SRF-based explorer requires (see `PbesSrfLps::new`).
fn unified_srf(pbes: &Pbes) -> SrfPbes {
    let mut srf = SrfPbes::from(pbes).expect("Failed to convert to SRF");
    srf.unify_parameters(false, true).expect("Failed to unify parameters");
    srf
}

/// Reads a textual PBES, explores it both explicitly (into a parity game)
/// and symbolically (into an LDD), and asserts the number of reachable BES
/// equations agrees. The explicit parity game has exactly one vertex per
/// reachable equation, so its vertex count must equal the symbolic state
/// count.
fn assert_symbolic_matches_explicit(text_pbes_relative_path: &str) {
    let text_pbes_path = Path::new(env!("CARGO_MANIFEST_DIR")).join(text_pbes_relative_path);
    assert!(
        text_pbes_path.exists(),
        "Text PBES file not found: {}",
        text_pbes_path.display()
    );

    let pbes = Pbes::from_text_file(text_pbes_path.to_str().unwrap()).expect("Failed to read text PBES");

    let input_spec = unified_srf(&pbes);
    let rewriter = DataRewriter::new(&input_spec.data_specification(), RewriteStrategy::default())
        .expect("the rewriter should be built");
    let game = explore_srf_pbes(
        input_spec,
        rewriter,
        ExplorationStrategy::Bfs,
        CachingStrategy::None,
        false,
        &Timing::new(),
        ParityGameBuilder::new(VertexIndex::new(0)),
    )
    .expect("Failed to build parity game");

    let storage = oxidd::ldd::new_manager(LDD_NODE_CAPACITY, LDD_CACHE_CAPACITY, 1);
    let timing = Timing::new();
    let mut symbolic_srf = SrfPbes::from(&pbes).expect("Failed to convert to SRF");
    symbolic_srf
        .unify_parameters(true, false)
        .expect("Failed to unify parameters");
    let rewriter = DataRewriter::new(&symbolic_srf.data_specification(), RewriteStrategy::default())
        .expect("the rewriter should be built");
    let states = explore_pbes_symbolic(
        &storage,
        symbolic_srf,
        rewriter,
        &SymbolicLpsOptions::default(),
        SymbolicExplorationStrategy::default(),
        false,
        &timing,
    )
    .expect("Failed to explore PBES symbolically");

    let num_states = ldd_len(&states, &mut LddLenCache::new())
        .exact()
        .expect("The number of states fits in a u128");
    assert_eq!(
        num_states,
        game.num_of_vertices() as u128,
        "Symbolic state count and explicit vertex count differ for {text_pbes_relative_path}"
    );
}

#[test]
#[cfg_attr(miri, ignore)]
fn test_symbolic_a_text_pbes() {
    assert_symbolic_matches_explicit("../../../../examples/pbes/a.text.pbes");
}

#[test]
#[cfg_attr(miri, ignore)]
fn test_symbolic_b_text_pbes() {
    assert_symbolic_matches_explicit("../../../../examples/pbes/b.text.pbes");
}

#[test]
#[cfg_attr(miri, ignore)]
fn test_symbolic_c_text_pbes() {
    assert_symbolic_matches_explicit("../../../../examples/pbes/c.text.pbes");
}

/// Explores `pbes` symbolically with the given variable `order` and returns the number of reachable
/// states.
fn symbolic_state_count(pbes: &Pbes, order: VariableOrder) -> u128 {
    let storage = oxidd::ldd::new_manager(LDD_NODE_CAPACITY, LDD_CACHE_CAPACITY, 1);
    let mut srf = SrfPbes::from(pbes).expect("Failed to convert to SRF");
    srf.unify_parameters(true, false).expect("Failed to unify parameters");
    let rewriter =
        DataRewriter::new(&srf.data_specification(), RewriteStrategy::default()).expect("the rewriter should be built");
    let options = SymbolicLpsOptions {
        order,
        ..SymbolicLpsOptions::default()
    };
    let states = explore_pbes_symbolic(
        &storage,
        srf,
        rewriter,
        &options,
        SymbolicExplorationStrategy::Saturation,
        false,
        &Timing::new(),
    )
    .expect("Failed to explore PBES symbolically");
    ldd_len(&states, &mut LddLenCache::new())
        .exact()
        .expect("The number of states fits in a u128")
}

/// The default order stores the equation index at the last level instead of the first; this must not
/// change the reachable states compared to the identity order, which keeps it at the first level.
#[test]
#[cfg_attr(miri, ignore)]
fn test_symbolic_default_order_matches_identity_order() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../examples/pbes/c.text.pbes");
    let pbes = Pbes::from_text_file(path.to_str().unwrap()).expect("Failed to read text PBES");

    let mut srf = SrfPbes::from(&pbes).expect("Failed to convert to SRF");
    srf.unify_parameters(true, false).expect("Failed to unify parameters");
    let num_positions = 1 + srf.equations()[0].variable().parameters().iter().count();
    assert!(num_positions > 1, "the example should have parameters to reorder");

    let identity = VariableOrder::Explicit((0..num_positions).collect());
    assert_eq!(
        symbolic_state_count(&pbes, VariableOrder::None),
        symbolic_state_count(&pbes, identity),
        "the equation index order changed the reachable states"
    );
}
