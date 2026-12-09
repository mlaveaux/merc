use std::fmt;
use std::path::PathBuf;

use log::debug;
use log::info;

use merc_explore::validate_permutation;
use merc_utilities::MercError;

use crate::DependencyGraph;
use crate::ReadWritePattern;
use crate::Relation;
use crate::reorder;
use crate::wes_order;

/// The order in which the positions of a state vector are stored in a decision diagram.
///
/// A variable order is a permutation `order` where `order[level]` is the state vector position stored
/// at level `level` of the diagram. It does not change the represented set of states, only the size of
/// the diagram: the closer the positions that a transition group reads and writes are together, the
/// smaller its relation tends to be.
///
/// The order is applied by permuting the state vector of the LPS itself, with
/// [`merc_explore::PermutedLps`], before it is encoded symbolically. Position `i` of the permuted LPS
/// is then stored at level `i`, so nothing downstream of that step has to know the order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum VariableOrder {
    /// Keeps the positions in the order of the state vector.
    #[default]
    None,

    /// Computes an order with the MINCE algorithm from the read/write matrix, which requires the
    /// [KaHyPar](https://github.com/kahypar/kahypar) hypergraph partitioner.
    Mince {
        /// Path to the `KaHyPar` executable.
        kahypar_path: PathBuf,

        /// Path to the `kahypar.ini` configuration file it is invoked with.
        kahypar_ini_path: PathBuf,
    },

    /// The WES(1) algorithm for reordering parameters.
    WES,

    /// An explicit permutation, e.g. `1 3 2 0 4`.
    Explicit(Vec<usize>),

    /// Derived from the read/write patterns and the guards of the summands by
    /// [`crate::StructuralOrder`], which also orders the transition groups. Requires
    /// [`crate::SymbolicLpsOptions::structure`].
    Structural,
}

impl VariableOrder {
    /// Computes the order for a state vector of `num_positions` positions, whose summands have the
    /// given read/write `patterns`.
    ///
    /// The result is always a permutation of `0..num_positions`; positions that no summand uses are
    /// appended in increasing order, since they do not occur in the dependency graph that MINCE works
    /// on. Fails when [Self::Explicit] is not such a permutation, or when MINCE cannot be run.
    pub fn compute(&self, patterns: &[ReadWritePattern], num_positions: usize) -> Result<Vec<usize>, MercError> {
        let order = match self {
            VariableOrder::None => (0..num_positions).collect(),
            VariableOrder::Mince {
                kahypar_path,
                kahypar_ini_path,
            } => {
                let graph = dependency_graph(patterns);
                let mut order = reorder(kahypar_path, kahypar_ini_path, &graph)?;

                // MINCE only orders the positions that occur in the dependency graph, so the unused
                // trailing positions have to be put back.
                let missing: Vec<usize> = (0..num_positions)
                    .filter(|position| !order.contains(position))
                    .collect();
                order.extend(missing);

                // Printed in the `--reorder` syntax, so that the order can be reused without MINCE.
                info!("Variable order computed by MINCE: '{}'", Order::Explicit(order.clone()));
                order
            }
            VariableOrder::WES => {
                let mut order = wes_order(patterns, num_positions);

                // WES only orders the positions that occur in the dependency graph, so the unused
                // trailing positions have to be put back.
                let missing: Vec<usize> = (0..num_positions)
                    .filter(|position| !order.contains(position))
                    .collect();
                order.extend(missing);

                info!("Variable order computed by WES: '{}'", Order::WES);
                order
            }
            VariableOrder::Explicit(order) => order.clone(),
            VariableOrder::Structural => {
                return Err("the structural variable order needs the structure of the summands, which this input does not provide"
                    .into());
            }
        };

        validate_permutation(&order, num_positions)?;
        debug!("Variable order = {order:?}");
        Ok(order)
    }
}

/// The order in which parameters are considered for reordering, as given on the command line.
///
/// Kept separate from [`VariableOrder`] so that the `kahypar` tool is only resolved, via
/// [`Order::resolve`], when [`Self::Mince`] is actually selected.
#[derive(Debug, Clone)]
pub enum Order {
    /// Do not reorder the parameters, the default.
    None,

    /// The MINCE algorithm for reordering parameters, requires the 'kahypar' tool.
    Mince,

    /// The WES(1) algorithm for reordering parameters.
    WES,

    /// An explicit order given as a whitespace separated string of numbers.
    Explicit(Vec<usize>),

    /// The order derived from the structure of the summands, see [`VariableOrder::Structural`].
    Structural,
}

impl Order {
    /// Resolves this into the [`VariableOrder`] to explore with. `resolve_kahypar` locates the
    /// `kahypar` executable and its configuration, and is only invoked when [`Self::Mince`] is
    /// selected.
    pub fn resolve<F>(&self, resolve_kahypar: F) -> Result<VariableOrder, MercError>
    where
        F: FnOnce() -> Result<(PathBuf, PathBuf), MercError>,
    {
        match self {
            Order::None => Ok(VariableOrder::None),
            Order::Mince => {
                let (kahypar_path, kahypar_ini_path) = resolve_kahypar()?;
                Ok(VariableOrder::Mince {
                    kahypar_path,
                    kahypar_ini_path,
                })
            }
            Order::WES => Ok(VariableOrder::WES),
            Order::Explicit(order) => Ok(VariableOrder::Explicit(order.clone())),
            Order::Structural => Ok(VariableOrder::Structural),
        }
    }
}

impl fmt::Display for Order {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::None => write!(f, "none"),
            Self::Mince => write!(f, "MINCE"),
            Self::WES => write!(f, "WES(1)"),
            Self::Structural => write!(f, "structural"),
            Self::Explicit(order) => {
                for (i, index) in order.iter().enumerate() {
                    if i > 0 {
                        write!(f, " ")?;
                    }
                    write!(f, "{index}")?;
                }
                Ok(())
            }
        }
    }
}

/// Parses the `--reorder` argument into an [`Order`]. Behind the `clap` feature since the
/// `Result<_, String>` signature is a `clap::value_parser` convention rather than a general API.
#[cfg(feature = "clap")]
pub fn parse_order(s: &str) -> Result<Order, String> {
    match s.to_lowercase().as_str() {
        "none" => Ok(Order::None),
        "mince" => Ok(Order::Mince),
        "structural" => Ok(Order::Structural),
        _ => {
            // Parse the permutation
            let permutation = s
                .split_whitespace()
                .map(|s| s.parse::<usize>())
                .collect::<Result<Vec<_>, _>>()
                .map_err(|error| format!("Failed to parse explicit order: {error}"))?;
            Ok(Order::Explicit(permutation))
        }
    }
}

/// Returns the dependency graph of the read/write matrix, with one hyper-edge per summand.
fn dependency_graph(patterns: &[ReadWritePattern]) -> DependencyGraph {
    DependencyGraph::new(
        patterns
            .iter()
            .map(|pattern| Relation::new(pattern.read_positions().collect(), pattern.write_positions().collect()))
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::ReadWritePattern;
    use super::VariableOrder;

    fn patterns() -> Vec<ReadWritePattern> {
        vec![
            ReadWritePattern::from_indices(4, &[0], &[1]).unwrap(),
            ReadWritePattern::from_indices(4, &[1], &[2]).unwrap(),
        ]
    }

    #[test]
    fn test_default_order_is_the_identity() {
        assert_eq!(VariableOrder::None.compute(&patterns(), 4).unwrap(), vec![0, 1, 2, 3]);
    }

    #[test]
    fn test_explicit_order() {
        let order = VariableOrder::Explicit(vec![1, 3, 2, 0]);
        assert_eq!(order.compute(&patterns(), 4).unwrap(), vec![1, 3, 2, 0]);

        // Not a permutation of the positions of the state vector.
        assert!(VariableOrder::Explicit(vec![0, 1, 2]).compute(&patterns(), 4).is_err());
        assert!(
            VariableOrder::Explicit(vec![0, 1, 1, 2])
                .compute(&patterns(), 4)
                .is_err()
        );
        assert!(
            VariableOrder::Explicit(vec![0, 1, 2, 4])
                .compute(&patterns(), 4)
                .is_err()
        );
    }
}
