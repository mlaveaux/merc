//! Diagnostics of the decision diagrams built by symbolic PBES exploration: the number of LDD nodes
//! at every level of the explored set, and the values that every state vector position takes in it.

use std::collections::BTreeSet;
use std::collections::HashSet;
use std::ops::ControlFlow;

use log::info;
use mcrl2::DataRewriter;
use mcrl2::SrfPbes;
use oxidd::ldd::LDDFunction;
use oxidd::ldd::LDDManagerRef;
use oxidd::ldd::Value;

use merc_symbolic::ExplorationStrategy;
use merc_symbolic::LddLenCache;
use merc_symbolic::ReachabilityOptions;
use merc_symbolic::SymbolicLps;
use merc_symbolic::SymbolicLpsOptions;
use merc_symbolic::VariableOrder;
use merc_symbolic::ldd_len;
use merc_symbolic::reachability_with_callback;
use merc_utilities::MercError;
use merc_utilities::Timing;

use crate::explore_srf::PbesSrfLps;

/// The shape of an LDD over the levels of a state vector.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LevelShape {
    /// The number of distinct inner nodes at every level.
    pub nodes: Vec<usize>,

    /// The distinct LDD values at every level.
    pub values: Vec<BTreeSet<Value>>,
}

/// Returns the number of distinct nodes and the distinct values at each of the `num_levels` levels
/// of `ldd`, where level 0 is the root.
pub fn level_shape(ldd: &LDDFunction, num_levels: usize) -> LevelShape {
    let mut shape = LevelShape {
        nodes: vec![0; num_levels],
        values: vec![BTreeSet::new(); num_levels],
    };

    // Every node is visited once; the right siblings stay at the level, the down children go one
    // level deeper.
    let mut visited: HashSet<LDDFunction> = HashSet::new();
    let mut stack = vec![(ldd.clone(), 0usize)];
    while let Some((node, level)) = stack.pop() {
        let Some((value, down, right)) = node.node() else {
            continue;
        };
        if !visited.insert(node) {
            continue;
        }
        shape.nodes[level] += 1;
        shape.values[level].insert(value);
        stack.push((right, level));
        stack.push((down, level + 1));
    }
    shape
}

/// One state vector level of [`PbesLevelStats`].
pub struct LevelStats {
    /// The position of the unpermuted state vector stored at this level: 0 is the equation index
    /// and `i > 0` is SRF parameter `i - 1`.
    pub position: usize,

    /// The number of distinct LDD nodes at this level.
    pub nodes: usize,

    /// The pretty printed values at this level that occur in the explored states.
    pub values: Vec<String>,
}

/// The explored set of a bounded symbolic exploration, level by level.
pub struct PbesLevelStats {
    /// The number of iterations that were completed.
    pub iterations: usize,

    /// Whether the exploration reached the fixpoint.
    pub complete: bool,

    /// The number of explored states.
    pub states: String,

    /// The node counts after every iteration, one entry per level.
    pub nodes_per_iteration: Vec<Vec<usize>>,

    /// Every level of the final explored set.
    pub levels: Vec<LevelStats>,
}

/// Explores `srf_pbes` symbolically like [`crate::explore_pbes_symbolic`], but stops after
/// `max_iterations` iterations of `strategy`, and returns the number of LDD nodes at every level
/// after each iteration and the values of every level of the explored set.
///
/// The explored set after `k` iterations of breadth-first search does not depend on the variable
/// order, so the node counts of two orders can be compared directly.
pub fn explore_pbes_symbolic_level_stats(
    storage: &LDDManagerRef,
    srf_pbes: SrfPbes,
    rewriter: DataRewriter,
    encoding: &SymbolicLpsOptions,
    strategy: ExplorationStrategy,
    max_iterations: usize,
    timing: &Timing,
) -> Result<PbesLevelStats, MercError> {
    let lps = PbesSrfLps::new(srf_pbes, rewriter)?;
    let num_positions = 1 + lps.num_params();

    // The default order of explore_pbes_symbolic: the equation index last.
    let mut encoding = encoding.clone();
    if encoding.order == VariableOrder::None {
        encoding.order = VariableOrder::Explicit((1..num_positions).chain([0]).collect());
    }
    let symbolic = SymbolicLps::with_options(storage, lps, &encoding)?;

    let options = ReachabilityOptions {
        strategy,
        detect_deadlocks: false,
        cached: false,
    };

    let mut nodes_per_iteration = Vec::new();
    let mut len_cache = LddLenCache::new();
    let result = reachability_with_callback(storage, &symbolic, &options, timing, |iteration, states| {
        let shape = level_shape(states, num_positions);
        info!(
            "iteration {iteration}: {} state(s), {} node(s)",
            ldd_len(states, &mut len_cache),
            shape.nodes.iter().sum::<usize>()
        );
        nodes_per_iteration.push(shape.nodes);
        if iteration >= max_iterations {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    })?;

    let shape = level_shape(&result.states, num_positions);
    let order = symbolic.lps().order();
    let inner = symbolic.lps().inner();
    let levels = (0..num_positions)
        .map(|level| {
            let position = order[level];
            let interned = symbolic.interning().values(level);
            let values = shape.values[level]
                .iter()
                .map(|&value| {
                    let index = interned[value as usize];
                    if position == 0 {
                        inner.equation_name(index)
                    } else {
                        inner.value_text(index).unwrap_or_else(|| format!("?{index}"))
                    }
                })
                .collect();
            LevelStats {
                position,
                nodes: shape.nodes[level],
                values,
            }
        })
        .collect();

    Ok(PbesLevelStats {
        iterations: nodes_per_iteration.len(),
        complete: result.complete,
        states: ldd_len(&result.states, &mut len_cache).to_string(),
        nodes_per_iteration,
        levels,
    })
}

#[cfg(test)]
mod tests {
    use oxidd::Manager;
    use oxidd::ManagerRef;
    use oxidd::ldd::new_manager;

    use super::*;

    #[test]
    fn test_level_shape_counts_shared_nodes_once() {
        let manager = new_manager(1 << 10, 1 << 10, 1);
        manager.with_manager_exclusive(|m| {
            m.add_vars(2);
        });
        manager.with_manager_shared(|m| {
            // {[0, 5], [1, 5]}: the two first-level nodes share the node of value 5 below them.
            let set = LDDFunction::singleton(m, &[0, 5])
                .unwrap()
                .union(&LDDFunction::singleton(m, &[1, 5]).unwrap())
                .unwrap();
            let shape = level_shape(&set, 2);
            assert_eq!(shape.nodes, vec![2, 1]);
            assert_eq!(shape.values[0], BTreeSet::from([0, 1]));
            assert_eq!(shape.values[1], BTreeSet::from([5]));
        });
    }
}
