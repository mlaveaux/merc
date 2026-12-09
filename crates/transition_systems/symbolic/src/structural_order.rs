#![forbid(unsafe_code)]

//! A variable and transition group order derived from the structure of the summands: their
//! read/write patterns together with the conjuncts of their guards and the closed values they
//! assign.

use std::collections::HashMap;

use merc_utilities::MercError;

use crate::ReadWritePattern;

/// The fraction of summands that two roles must share to be considered related, see
/// [`StructuralOrder::new`].
const RELATED: f64 = 0.9;

/// The minimum splitting entropy, in bits, of a selector and the maximum of a background position.
const SPLITTING_BITS: f64 = 1.0;

/// What a conjunct of a summand's guard requires of the state vector.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GuardTest {
    /// The conjunct is `p == c` for position `position` and a closed value `c`; equal values have
    /// equal `value`s.
    Equals { position: usize, value: usize },

    /// The conjunct is the Boolean position `position`, or its negation when `value` is false.
    Holds { position: usize, value: bool },

    /// Any other conjunct.
    Other,
}

/// A conjunct of a summand's guard.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GuardConjunct {
    /// The positions of the state vector that the conjunct mentions.
    pub positions: Vec<usize>,

    /// What the conjunct requires of them.
    pub test: GuardTest,
}

/// The syntactic structure of one summand, in terms of the positions of the state vector.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SummandStructure {
    /// The top-level conjuncts of the guard.
    pub conjuncts: Vec<GuardConjunct>,

    /// The written positions that are assigned a closed value.
    pub constant_writes: Vec<usize>,
}

/// The roles of the positions of a state vector, derived from the structure of the summands, from
/// which [`Self::order`] and [`Self::group_order`] are computed.
///
/// - A *background* position is tested by at least 90% of the summands, but splits them by less
///   than 1 bit (the entropy of the distribution of the summands over the value they require), like
///   the equation index of a PBES with a single main equation.
/// - A *control-flow* position (a program counter) is only tested by conjuncts `p == c`, and every
///   summand that writes it tests it so and assigns it a closed value.
/// - A *scheduler pair* is a selector (not a control-flow position, at least 1 bit of splitting
///   entropy) and a control-flow position that are both tested by at least 90% of the summands that
///   test either.
/// - A *local* position is only used by summands that test one control-flow position.
pub struct StructuralOrder {
    /// The number of positions of the state vector.
    num_positions: usize,

    /// `used[p]` are the summands that read or write position `p`.
    used: Vec<Vec<usize>>,

    /// `tested[p]` are the summands whose guard mentions position `p`, in increasing order.
    tested: Vec<Vec<usize>>,

    /// `written[i]` are the positions that summand `i` writes.
    written: Vec<Vec<usize>>,

    /// `mentioned[i]` are the positions that the guard of summand `i` mentions.
    mentioned: Vec<Vec<usize>>,

    /// The positions with each role, in increasing order.
    background: Vec<usize>,
    control_flow: Vec<bool>,

    /// The scheduler pairs (selector, control-flow position).
    pairs: Vec<(usize, usize)>,
}

impl StructuralOrder {
    /// Analyses the summands with the given read/write `patterns` and `structure`, which must have
    /// the same length and be over the same positions.
    pub fn new(patterns: &[ReadWritePattern], structure: &[SummandStructure]) -> Result<Self, MercError> {
        if patterns.len() != structure.len() {
            return Err(format!(
                "{} read/write pattern(s) but the structure of {} summand(s)",
                patterns.len(),
                structure.len()
            )
            .into());
        }

        let num_positions = patterns.first().map_or(0, ReadWritePattern::num_positions);
        let check = |position: usize| -> Result<usize, MercError> {
            if position < num_positions {
                Ok(position)
            } else {
                Err(format!("position {position} of the summand structure is out of range").into())
            }
        };

        let mut used = vec![Vec::new(); num_positions];
        let mut tested = vec![Vec::new(); num_positions];
        let mut written = Vec::with_capacity(patterns.len());
        let mut mentioned = Vec::with_capacity(patterns.len());

        // Per position, the number of summands that require each value class of it, and the counts
        // that decide whether it is a control-flow position.
        let mut classes: Vec<HashMap<Class, usize>> = vec![HashMap::new(); num_positions];
        let mut equality_tests = vec![0usize; num_positions];
        let mut other_tests = vec![0usize; num_positions];
        let mut good_writes = vec![0usize; num_positions];
        let mut bad_writes = vec![0usize; num_positions];

        for (index, (pattern, summand)) in patterns.iter().zip(structure).enumerate() {
            for (position, users) in used.iter_mut().enumerate() {
                if pattern.uses(position) {
                    users.push(index);
                }
            }

            // The class of every tested position is decided by its first conjunct.
            let mut class: HashMap<usize, Class> = HashMap::new();
            let mut equal: Vec<usize> = Vec::new();
            for conjunct in &summand.conjuncts {
                for &position in &conjunct.positions {
                    let position = check(position)?;
                    let required = match conjunct.test {
                        GuardTest::Equals { position: p, value } if p == position => {
                            equality_tests[position] += 1;
                            equal.push(position);
                            Class::Value(value)
                        }
                        GuardTest::Holds { position: p, value } if p == position => {
                            other_tests[position] += 1;
                            Class::Bool(value)
                        }
                        _ => {
                            other_tests[position] += 1;
                            Class::Other
                        }
                    };
                    class.entry(position).or_insert(required);
                }
            }

            let mut positions: Vec<usize> = class.keys().copied().collect();
            positions.sort_unstable();
            for &position in &positions {
                tested[position].push(index);
                *classes[position].entry(class[&position]).or_default() += 1;
            }

            for position in pattern.write_positions() {
                if equal.contains(&position) && summand.constant_writes.contains(&position) {
                    good_writes[position] += 1;
                } else {
                    bad_writes[position] += 1;
                }
            }

            written.push(pattern.write_positions().collect());
            mentioned.push(positions);
        }

        let entropy: Vec<f64> = classes.iter().map(entropy).collect();
        let num_summands = patterns.len() as f64;
        let background: Vec<usize> = (0..num_positions)
            .filter(|&p| tested[p].len() as f64 >= RELATED * num_summands && entropy[p] < SPLITTING_BITS)
            .collect();

        let control_flow: Vec<bool> = (0..num_positions)
            .map(|p| {
                !background.contains(&p)
                    && equality_tests[p] > 0
                    && other_tests[p] == 0
                    && good_writes[p] > 0
                    && bad_writes[p] == 0
            })
            .collect();

        let mut pairs = Vec::new();
        for selector in 0..num_positions {
            if control_flow[selector] || background.contains(&selector) || entropy[selector] < SPLITTING_BITS {
                continue;
            }
            for counter in (0..num_positions).filter(|&c| control_flow[c]) {
                let both = intersection(&tested[counter], &tested[selector]) as f64;
                if !tested[counter].is_empty()
                    && both >= RELATED * tested[counter].len() as f64
                    && both >= RELATED * tested[selector].len() as f64
                {
                    pairs.push((selector, counter));
                }
            }
        }

        Ok(StructuralOrder {
            num_positions,
            used,
            tested,
            written,
            mentioned,
            background,
            control_flow,
            pairs,
        })
    }

    /// Returns the variable order: an edit of the input order that keeps the components together.
    ///
    /// 1. Every scheduler pair moves, counter first, to just above the first control-flow position
    ///    that it guards: one of which at least 90% of the testing summands also test the selector.
    /// 2. The pairs split the order into blocks, and the local positions of every block move to its
    ///    bottom.
    /// 3. The background positions move to the bottom of the order.
    ///
    /// The result is a permutation of the positions, where `order[level]` is the position stored at
    /// that level.
    pub fn order(&self) -> Vec<usize> {
        let mut order: Vec<usize> = (0..self.num_positions)
            .filter(|p| !self.background.contains(p))
            .collect();

        for &(selector, counter) in &self.pairs {
            let guarded = (0..self.num_positions).filter(|&p| {
                self.control_flow[p]
                    && p != counter
                    && !self.tested[p].is_empty()
                    && intersection(&self.tested[p], &self.tested[selector]) as f64
                        >= RELATED * self.tested[p].len() as f64
            });

            let Some(first) = guarded
                .filter(|p| *p != selector)
                .min_by_key(|p| order.iter().position(|q| q == p))
            else {
                continue;
            };

            order.retain(|&p| p != counter && p != selector);
            let at = order
                .iter()
                .position(|&p| p == first)
                .expect("a guarded position is not part of a pair being moved");
            order.splice(at..at, [counter, selector]);
        }

        let counters: Vec<usize> = self.pairs.iter().map(|&(_, counter)| counter).collect();
        let selectors: Vec<usize> = self.pairs.iter().map(|&(selector, _)| selector).collect();
        let owners: Vec<usize> = (0..self.num_positions)
            .filter(|&p| self.control_flow[p] && !counters.contains(&p))
            .collect();
        let local: Vec<bool> = (0..self.num_positions)
            .map(|x| {
                !self.control_flow[x]
                    && !selectors.contains(&x)
                    && !self.used[x].is_empty()
                    && owners.iter().any(|&p| is_subset(&self.used[x], &self.tested[p]))
            })
            .collect();

        let mut starts: Vec<usize> = counters
            .iter()
            .filter_map(|c| order.iter().position(|p| p == c))
            .collect();
        starts.sort_unstable();
        starts.dedup();

        let mut bounds = vec![0];
        bounds.extend(starts.into_iter().skip(1));
        bounds.push(order.len());

        let mut result = Vec::with_capacity(self.num_positions);
        for window in bounds.windows(2) {
            let block = &order[window[0]..window[1]];
            result.extend(block.iter().copied().filter(|&p| !local[p]));
            result.extend(block.iter().copied().filter(|&p| local[p]));
        }
        result.extend(&self.background);
        result
    }

    /// Returns the `groups` of summands in the order in which saturation should fire them under the
    /// variable `order`: by their top level, then by the level of the control-flow position that
    /// owns them, then in their given order.
    ///
    /// The owner of a group is the control-flow position (not the counter of a scheduler pair) that
    /// its first summand tests and writes, or otherwise the highest such position that it tests.
    pub fn group_order(&self, order: &[usize], groups: Vec<Vec<usize>>) -> Vec<Vec<usize>> {
        let mut level = vec![0; self.num_positions];
        for (l, &position) in order.iter().enumerate() {
            level[position] = l;
        }

        let counters: Vec<usize> = self.pairs.iter().map(|&(_, counter)| counter).collect();
        let owner = |p: usize| self.control_flow[p] && !counters.contains(&p);

        let mut keyed: Vec<((usize, usize, usize), Vec<usize>)> = groups
            .into_iter()
            .enumerate()
            .map(|(index, group)| {
                let first = *group.first().expect("a transition group is not empty");
                let tested = &self.mentioned[first];
                let mut own: Vec<usize> = self.written[first]
                    .iter()
                    .copied()
                    .filter(|&p| owner(p) && tested.contains(&p))
                    .collect();
                if own.is_empty() {
                    own = tested.iter().copied().filter(|&p| owner(p)).collect();
                }

                let top = self
                    .used_by(first)
                    .map(|p| level[p])
                    .min()
                    .unwrap_or(self.num_positions);
                let own = own.iter().map(|&p| level[p]).min().unwrap_or(self.num_positions);
                ((top, own, index), group)
            })
            .collect();

        keyed.sort_by_key(|(key, _)| *key);
        keyed.into_iter().map(|(_, group)| group).collect()
    }

    /// Returns the number of control-flow positions and of scheduler pairs, for logging.
    pub fn summary(&self) -> String {
        format!(
            "{} control-flow position(s), scheduler pairs {:?}, background position(s) {:?}",
            self.control_flow.iter().filter(|c| **c).count(),
            self.pairs,
            self.background
        )
    }

    /// The positions that summand `index` reads or writes.
    fn used_by(&self, index: usize) -> impl Iterator<Item = usize> + '_ {
        (0..self.num_positions).filter(move |&p| self.used[p].binary_search(&index).is_ok())
    }
}

/// The value class that a summand requires of a position, for the splitting entropy.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Class {
    Value(usize),
    Bool(bool),
    Other,
}

/// The entropy, in bits, of the distribution of the summands over the classes.
fn entropy(classes: &HashMap<Class, usize>) -> f64 {
    let total: usize = classes.values().sum();
    classes
        .values()
        .map(|&count| {
            let p = count as f64 / total as f64;
            -p * p.log2()
        })
        .sum()
}

/// The size of the intersection of two increasing sequences.
fn intersection(a: &[usize], b: &[usize]) -> usize {
    a.iter().filter(|x| b.binary_search(x).is_ok()).count()
}

/// Whether the increasing sequence `a` is a subset of the increasing sequence `b`.
fn is_subset(a: &[usize], b: &[usize]) -> bool {
    a.iter().all(|x| b.binary_search(x).is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn equals(position: usize, value: usize) -> GuardConjunct {
        GuardConjunct {
            positions: vec![position],
            test: GuardTest::Equals { position, value },
        }
    }

    /// Two components with a scheduler pair each. Positions: 0 a background index, 1 and 2 the program
    /// counters of the components, 3 a local variable of component 1, 4/5 the selector and counter of
    /// component 2's scheduler. Component 1 comes first in the input.
    fn model() -> (Vec<ReadWritePattern>, Vec<SummandStructure>) {
        let mut patterns = Vec::new();
        let mut structure = Vec::new();
        let mut add = |reads: &[usize], writes: &[usize], conjuncts: Vec<GuardConjunct>, constant: &[usize]| {
            patterns.push(ReadWritePattern::from_indices(6, reads, writes).unwrap());
            structure.push(SummandStructure {
                conjuncts,
                constant_writes: constant.to_vec(),
            });
        };

        for value in 0..4 {
            // Component 1: moves its program counter and updates its local variable.
            add(&[0, 1, 3], &[1, 3], vec![equals(0, 0), equals(1, value)], &[1]);
            // Component 2: guarded by the scheduler pair.
            add(
                &[0, 2, 4, 5],
                &[2, 5],
                vec![equals(0, 0), equals(2, value), equals(4, value % 3), equals(5, 0)],
                &[2, 5],
            );
            // The scheduler: the selector 4 is assigned a non-closed value.
            add(
                &[0, 4, 5],
                &[4, 5],
                vec![equals(0, 0), equals(4, value % 3), equals(5, 1)],
                &[5],
            );
        }
        (patterns, structure)
    }

    #[test]
    fn test_scheduler_pair_moves_above_its_counter() {
        let (patterns, structure) = model();
        let analysis = StructuralOrder::new(&patterns, &structure).unwrap();
        let order = analysis.order();

        // The pair (counter 5, selector 4) is lifted above program counter 2. The first block starts at
        // the top, so the local position 3 moves below the pair; the background position 0 goes last.
        assert_eq!(order, vec![1, 5, 4, 2, 3, 0]);
    }

    #[test]
    fn test_group_order_follows_the_owner() {
        let (patterns, structure) = model();
        let analysis = StructuralOrder::new(&patterns, &structure).unwrap();
        let order = analysis.order();

        let groups = vec![vec![1, 4, 7, 10], vec![0, 3, 6, 9], vec![2, 5, 8, 11]];
        let ordered = analysis.group_order(&order, groups);

        // Component 1's group starts at the top level; the other two both start at the pair, and the
        // one owned by program counter 2 comes before the scheduler-only one.
        assert_eq!(ordered, vec![vec![0, 3, 6, 9], vec![1, 4, 7, 10], vec![2, 5, 8, 11]]);
    }

    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_order_is_a_permutation() {
        merc_utilities::random_test(100, |rng| {
            use rand::RngExt;
            let n = rng.random_range(1..8);
            let mut patterns = Vec::new();
            let mut structure = Vec::new();
            for _ in 0..rng.random_range(1..10) {
                let reads: Vec<usize> = (0..n).filter(|_| rng.random_bool(0.5)).collect();
                let writes: Vec<usize> = (0..n).filter(|_| rng.random_bool(0.3)).collect();
                let conjuncts = reads
                    .iter()
                    .map(|&p| match rng.random_range(0..3) {
                        0 => equals(p, rng.random_range(0..3)),
                        1 => GuardConjunct {
                            positions: vec![p],
                            test: GuardTest::Holds {
                                position: p,
                                value: true,
                            },
                        },
                        _ => GuardConjunct {
                            positions: vec![p],
                            test: GuardTest::Other,
                        },
                    })
                    .collect();
                patterns.push(ReadWritePattern::from_indices(n, &reads, &writes).unwrap());
                structure.push(SummandStructure {
                    conjuncts,
                    constant_writes: writes.iter().copied().filter(|_| rng.random_bool(0.7)).collect(),
                });
            }

            let analysis = StructuralOrder::new(&patterns, &structure).unwrap();
            let mut order = analysis.order();
            order.sort_unstable();
            assert_eq!(order, (0..n).collect::<Vec<_>>());

            let groups: Vec<Vec<usize>> = (0..patterns.len()).map(|i| vec![i]).collect();
            let mut ordered: Vec<usize> = analysis
                .group_order(&analysis.order(), groups)
                .into_iter()
                .flatten()
                .collect();
            ordered.sort_unstable();
            assert_eq!(ordered, (0..patterns.len()).collect::<Vec<_>>());
        });
    }

    #[test]
    fn test_mismatched_structure_is_rejected() {
        let (patterns, structure) = model();
        assert!(StructuralOrder::new(&patterns, &structure[1..]).is_err());
    }
}
