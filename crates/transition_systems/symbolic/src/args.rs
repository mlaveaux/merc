//! Default sizes of the decision diagram managers, and the command-line arguments shared by the
//! tools that build a decision diagram, so that they can be adapted in a single place.

/// The number of inner nodes that a BDD manager is initialised with.
pub const BDD_NODE_CAPACITY: usize = 1 << 22;

/// The capacity of the apply cache that a BDD manager is initialised with.
pub const BDD_CACHE_CAPACITY: usize = 1 << 22;

/// The number of inner nodes that an LDD manager is initialised with.
pub const LDD_NODE_CAPACITY: usize = 1 << 22;

/// The capacity of the apply cache that an LDD manager is initialised with.
pub const LDD_CACHE_CAPACITY: usize = 1 << 22;

#[cfg(feature = "clap")]
pub use cli::*;

#[cfg(feature = "clap")]
mod cli {
    use std::ops::ControlFlow;

    use merc_utilities::MercError;

    use crate::BddBackend;
    use crate::ExplorationStrategy;
    use crate::KaHyParArgs;
    use crate::LddBackend;
    use crate::Order;
    use crate::VariableOrder;
    use crate::parse_order;

    /// The decision diagram library that explores the state space symbolically.
    #[derive(clap::ValueEnum, Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub enum BackendKind {
        /// OxiDD, which also has saturation.
        #[default]
        Oxidd,
        /// Sylvan, which needs a build with the `sylvan` feature.
        Sylvan,
    }

    /// Code that runs on the backends of `--backend`, see [`OxiddArgs::with_backend`]. A trait, since a closure cannot
    /// be generic over the backend types.
    pub trait WithBackend {
        /// The result of [`WithBackend::run`].
        type Output;

        /// Runs with the LDD backend `ldd`; `new_bdd` returns a BDD backend without variables, created on demand
        /// since a BDD manager of OxiDD allocates its tables up front.
        fn run<L: LddBackend, B: BddBackend>(self, ldd: &L, new_bdd: &dyn Fn() -> B)
        -> Result<Self::Output, MercError>;
    }

    /// The default memory limit of a decision diagram manager, in gigabytes.
    const DEFAULT_MEMORY_GIB: f64 = 3.0;

    /// Command-line arguments for initialising an oxidd decision diagram manager.
    #[derive(clap::Args, Debug)]
    pub struct OxiddArgs {
        /// Number of worker threads, for the decision diagram manager and for explicit exploration.
        #[arg(long = "threads", alias = "oxidd-workers", global = true, default_value_t = 1)]
        threads: u32,

        /// The decision diagram library to use for symbolic exploration.
        #[arg(long = "backend", global = true, value_enum, default_value_t = BackendKind::Oxidd)]
        backend: BackendKind,

        /// Approximate memory limit of the decision diagram manager in gigabytes, split between the
        /// node table and the apply cache. This is only an estimate based on the entry sizes, not a
        /// hard limit.
        #[arg(long = "memory", short = 'm', global = true, default_value_t = DEFAULT_MEMORY_GIB)]
        memory_gib: f64,

        /// Number of inner nodes in millions, overriding the amount derived from `--memory`.
        #[arg(long = "oxidd-capacity", global = true, value_parser = clap::value_parser!(u64).range(1..))]
        capacity: Option<u64>,

        /// Number of apply cache entries in millions, overriding the amount derived from `--memory`.
        #[arg(long = "oxidd-cache-capacity", global = true, value_parser = clap::value_parser!(u64).range(1..))]
        cache_capacity: Option<u64>,
    }

    impl OxiddArgs {
        /// The number of worker threads given by `--threads`.
        pub fn threads(&self) -> usize {
            self.threads.max(1) as usize
        }

        /// The decision diagram library given by `--backend`.
        pub fn backend(&self) -> BackendKind {
            self.backend
        }

        /// Runs `code` with the backends of `--backend`, initialised from these arguments.
        ///
        /// With Sylvan the LDD and BDD backends are handles to the one Sylvan instance of the process, which stops
        /// when the last handle is dropped at the end of this call, also when `code` panics.
        pub fn with_backend<C: WithBackend>(&self, code: C) -> Result<C::Output, MercError> {
            match self.backend {
                BackendKind::Oxidd => {
                    let ldd = self.init_ldd_manager();
                    code.run(&ldd, &|| self.init_bdd_manager())
                }
                #[cfg(feature = "sylvan")]
                BackendKind::Sylvan => {
                    let backend = self.init_sylvan_backend();
                    code.run(&backend, &|| self.init_sylvan_backend())
                }
                #[cfg(not(feature = "sylvan"))]
                BackendKind::Sylvan => {
                    let _ = code;
                    Err(
                        "This build does not include Sylvan, rebuild with `--features sylvan` to use --backend sylvan"
                            .into(),
                    )
                }
            }
        }

        /// Starts Sylvan with the number of workers of `--threads` and the memory limit of `--memory`.
        ///
        /// Sylvan starts once per process, so this ignores the arguments when it already runs.
        #[cfg(feature = "sylvan")]
        pub fn init_sylvan_backend(&self) -> crate::SylvanBackend {
            crate::SylvanBackend::new(&merc_sylvan::SylvanConfig {
                workers: self.threads.max(1),
                memory_cap: (self.memory_gib.max(0.0) * GIB) as usize,
                ..Default::default()
            })
        }

        /// Initializes an oxidd BDD manager based on these arguments.
        pub fn init_bdd_manager(&self) -> oxidd::bdd::BDDManagerRef {
            let (nodes, cache) = self.capacities(BDD_TABLE_BYTES);
            oxidd::bdd::new_manager(nodes, cache, self.threads)
        }

        /// Initializes an oxidd LDD manager based on these arguments.
        pub fn init_ldd_manager(&self) -> oxidd::ldd::LDDManagerRef {
            let (nodes, cache) = self.capacities(LDD_TABLE_BYTES);
            oxidd::ldd::new_manager(nodes, cache, self.threads)
        }

        /// Returns the node and apply cache capacities that fit in the memory limit, unless they
        /// are given explicitly.
        fn capacities(&self, bytes: TableBytes) -> (usize, usize) {
            let (nodes, cache) = bytes.capacities((self.memory_gib.max(0.0) * GIB) as usize);
            let nodes = self.capacity.map_or(nodes, |m| (m * 1_000_000) as usize);
            let cache = self.cache_capacity.map_or(cache, |m| (m * 1_000_000) as usize);
            log::info!(
                "oxidd tables: {nodes} inner nodes ({:.2} GiB at most), {cache} apply cache entries ({:.2} GiB)",
                (nodes * bytes.node) as f64 / GIB,
                (cache * bytes.cache_entry) as f64 / GIB,
            );
            (nodes, cache)
        }
    }

    /// The number of bytes in a gigabyte (GiB).
    const GIB: f64 = (1u64 << 30) as f64;

    /// Approximate bytes per entry of the oxidd tables, measured with `size_of` on the current oxidd
    /// version.
    #[derive(Clone, Copy, Debug)]
    struct TableBytes {
        /// Bytes per inner node, including its share of the unique table.
        node: usize,
        /// Bytes per apply cache entry.
        cache_entry: usize,
    }

    const BDD_TABLE_BYTES: TableBytes = TableBytes {
        node: 25,
        cache_entry: 20,
    };

    const LDD_TABLE_BYTES: TableBytes = TableBytes {
        node: 25,
        cache_entry: 28,
    };

    impl TableBytes {
        /// Returns the number of nodes and apply cache entries that fit in `memory` bytes. The cache
        /// gets the largest power of two `c` such that `c` nodes and `c` cache entries fit (oxidd
        /// rounds the cache capacity up to a power of two anyway), and the nodes get the rest.
        fn capacities(&self, memory: usize) -> (usize, usize) {
            let pairs = (memory / (self.node + self.cache_entry)).max(1);
            let cache = 1usize << pairs.ilog2();
            let nodes = memory.saturating_sub(cache * self.cache_entry) / self.node;
            (nodes, cache)
        }
    }

    /// Command-line arguments selecting how the parameters of the structure being encoded (the
    /// process parameters of an LPS, or the equation parameters of a PBES) are ordered before it is
    /// turned into a decision diagram.
    #[derive(clap::Args, Debug)]
    pub struct ReorderArgs {
        /// Reorder the parameters before exploring: 'mince' runs the MINCE algorithm, which requires
        /// the KaHyPar tool, or an explicit order can be given as a whitespace separated string of
        /// numbers. The reachable states are unaffected, only the size of the decision diagrams.
        #[arg(long, default_value_t = Order::None, value_parser = parse_order)]
        reorder: Order,

        #[command(flatten)]
        kahypar: KaHyParArgs,
    }

    impl ReorderArgs {
        /// Returns the variable order to explore with, resolving the KaHyPar tool when `--reorder`
        /// is set.
        pub fn variable_order(&self) -> Result<VariableOrder, MercError> {
            self.reorder.resolve(|| self.kahypar.resolve())
        }
    }

    /// Command-line argument selecting the strategy used to apply the transition groups during
    /// LDD-based reachability, see [`crate::reachability_with_options`].
    #[derive(clap::Args, Debug)]
    pub struct ExplorationArgs {
        /// Strategy used to apply the transition groups during reachability.
        #[arg(long, short('s'), value_enum, default_value_t = ExplorationStrategy::default())]
        pub strategy: ExplorationStrategy,
    }

    /// Command-line argument that stops reachability early after a fixed number of iterations.
    #[derive(clap::Args, Debug)]
    pub struct MaxIterationsArgs {
        /// Stop the exploration after this many iterations (rounds for saturation), and report what
        /// has been found until then. The reported states and deadlocks may then be incomplete.
        #[arg(long, value_parser = clap::value_parser!(u32).range(1..))]
        pub max_iterations: Option<u32>,
    }

    impl MaxIterationsArgs {
        /// Returns an `on_iteration` callback for [`crate::reachability_with_callback`] that stops
        /// the exploration once `--max-iterations` iterations have completed. Whether it stopped
        /// before the fixpoint is reported by [`crate::ReachabilityResult::complete`].
        pub fn on_iteration<S: ?Sized>(&self) -> impl FnMut(usize, &S) -> ControlFlow<()> + use<S> {
            let max_iterations = self.max_iterations;
            move |iteration, _states| match max_iterations {
                Some(max) if iteration >= max as usize => ControlFlow::Break(()),
                _ => ControlFlow::Continue(()),
            }
        }

        /// Logs a warning when the exploration did not reach the fixpoint, i.e. `--max-iterations`
        /// cut it short, so the reported states and deadlocks may be incomplete.
        pub fn warn_if_incomplete(&self, complete: bool) {
            if !complete {
                log::warn!(
                    "Stopped after {} iteration(s) because of --max-iterations, the reported states and \
                     deadlocks may be incomplete",
                    self.max_iterations.unwrap_or_default()
                );
            }
        }
    }
}
