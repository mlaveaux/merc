use std::fs::File;
use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use clap::Subcommand;
use log::info;

use merc_explore::ExplorationStrategy;
use merc_pbes::EXPLICIT_PBES_PREPROCESSING;
use merc_pbes::Pbes;
use merc_pbes::PbesGame;
use merc_pbes::PbesTransformation;
use merc_pbes::SYMBOLIC_PBES_PREPROCESSING;
use merc_pbes::SrfExplorer;
use merc_pbes::SrfPbes;
use merc_pbes::TransformedPbes;
use merc_pbes::explore_pbes;
use merc_pbes::explore_pbes_parallel;
use merc_pbes::explore_pbes_symbolic;
use merc_pbes::explore_pbes_symbolic_game;
use merc_pbes::pbes_to_srf;
use merc_pbes::read_pbes;
use merc_rewriter::InnerDataRewriter;
use merc_rewriter::RewriterKind;
use merc_symbolic::BddBackend;
use merc_symbolic::ExplorationArgs;
use merc_symbolic::LddBackend;
use merc_symbolic::ReachabilityOptions;
use merc_symbolic::ReorderArgs;
use merc_symbolic::SummandGrouping;
use merc_symbolic::SymbolicArgs;
use merc_symbolic::SymbolicLpsOptions;
use merc_symbolic::WithBackend;
use merc_tools::VerbosityFlag;
use merc_tools::Version;
use merc_tools::VersionFlag;
use merc_tools::report_error;
use merc_unsafety::print_allocator_metrics;
use merc_utilities::MercError;
use merc_utilities::Timing;
use merc_vpg::AttractorAlgorithm;
use merc_vpg::ExtendedParityGame;
use merc_vpg::PG;
use merc_vpg::Player;
use merc_vpg::Solver;
use merc_vpg::convert_symbolic_parity_game;
use merc_vpg::solve_priority_promotion;
use merc_vpg::solve_symbolic_zielonka;
use merc_vpg::solve_zielonka;
use merc_vpg::verify_solution;
use merc_vpg::verify_symbolic_strategy;
use merc_vpg::write_pg;

/// A command line tool for parameterised boolean equation systems (PBESs)
#[derive(clap::Parser, Debug)]
#[command(arg_required_else_help = true)]
struct Cli {
    #[command(flatten)]
    version: VersionFlag,

    #[command(flatten)]
    verbosity: VerbosityFlag,

    #[arg(long, global = true)]
    timings: bool,

    /// Skip the transformations that only make the exploration faster. The global variables of the
    /// PBES are still instantiated, so its solution must not depend on their values.
    #[arg(long, global = true, default_value_t = false)]
    no_preprocess: bool,

    /// The rewrite engine used to evaluate data expressions.
    #[arg(long, global = true, value_enum, default_value_t = RewriterKind::default())]
    rewriter: RewriterKind,

    #[command(flatten)]
    symbolic: SymbolicArgs,

    #[command(subcommand)]
    commands: Option<Commands>,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Explores a PBES explicitly into a parity game
    ExploreExplicit(ExploreArgs),
    /// Explores a PBES symbolically, and prints the number of reachable instantiations
    ExploreSymbolic(ExploreSymbolicArgs),
    /// Solves a PBES by exploring it explicitly into a parity game and solving the game
    SolveExplicit(SolveArgs),
    /// Solves a PBES by exploring it into a symbolic parity game and solving that
    SolveSymbolic(SolveSymbolicArgs),
    /// Pretty print the PBES.
    Print(InputArgs),
}

/// The input PBES shared by every subcommand.
#[derive(clap::Args, Debug)]
struct InputArgs {
    /// The input PBES file, in the binary format of mCRL2.
    filename: PathBuf,
}

impl InputArgs {
    /// Reads the binary PBES.
    fn read(&self, timing: &Timing) -> Result<Pbes, MercError> {
        timing.measure("load PBES", || read_pbes(File::open(&self.filename)?))
    }
}

/// How to turn a PBES into a parity game, shared by the explicit subcommands.
#[derive(clap::Args, Debug)]
struct ExploreArgs {
    #[command(flatten)]
    input: InputArgs,

    /// Order in which discovered vertices are explored. Ignored when `--threads` is more than 1.
    #[arg(long, short('s'), value_enum, default_value_t = ExplorationStrategy::Bfs)]
    strategy: ExplorationStrategy,

    /// Pin each worker thread round-robin to the available CPU cores. Ignored when `--threads` is 1.
    #[arg(long, default_value_t = false)]
    pinned: bool,

    /// Write the parity game to this file in the PGSolver `.pg` format. If not given, the game is not written.
    #[arg(long, short('o'))]
    output: Option<PathBuf>,
}

impl ExploreArgs {
    /// Explores the input PBES, and writes the game to `--output`.
    fn explore(&self, cli: &Cli, timing: &Timing) -> Result<PbesGame, MercError> {
        let pbes = self.input.read(timing)?;
        let rewriter = InnerDataRewriter::new(cli.rewriter, &pbes.data_specification)?;
        let transformations = if cli.no_preprocess {
            &[PbesTransformation::InstantiateGlobalVariables]
        } else {
            EXPLICIT_PBES_PREPROCESSING
        };

        let threads = cli.symbolic.threads();
        let game = if threads > 1 {
            explore_pbes_parallel(&pbes, &rewriter, transformations, None, threads, self.pinned, timing)?
        } else {
            explore_pbes(&pbes, &rewriter, transformations, None, self.strategy, timing)?
        };

        if let Some(output) = &self.output {
            write_pg(&mut File::create(output)?, &game)?;
            info!("Parity game written to '{}'", output.display());
        }
        Ok(game)
    }
}

#[derive(clap::Args, Debug)]
struct SolveArgs {
    #[command(flatten)]
    explore: ExploreArgs,

    /// The algorithm that solves the parity game.
    #[arg(long, value_enum, default_value_t = Solver::Zielonka)]
    solver: Solver,

    /// Verify the solution after computing it.
    #[arg(long, default_value_t = false)]
    verify_solution: bool,
}

/// How to explore a PBES symbolically, shared by the symbolic subcommands.
#[derive(clap::Args, Debug)]
struct ExploreSymbolicArgs {
    #[command(flatten)]
    input: InputArgs,

    #[command(flatten)]
    exploration: ExplorationArgs,

    /// How the summands of the equations are distributed over the transition groups: 'none' (one
    /// group per summand), 'used' (join summands using the same parameters), 'simple' (join summands
    /// with the same read/write pattern) or a partition of the summand indices, e.g. '0; 1 3 4; 2 5'.
    #[arg(long, default_value_t = SummandGrouping::default(), value_parser = parse_grouping)]
    groups: SummandGrouping,

    #[command(flatten)]
    reorder: ReorderArgs,

    /// Cache the domain of every transition relation, so that successors are only learned for
    /// parameter values that a group has not seen before.
    #[arg(long)]
    cached: bool,

    /// Give the parameters that an equation does not have a fixed value, instead of leaving them
    /// unchanged.
    #[arg(long, default_value_t = false)]
    reset: bool,

    /// Write the PBES in standard recursive form that is explored to this file, as mCRL2 text.
    #[arg(long, value_name = "FILE")]
    dump_srf: Option<PathBuf>,
}

/// Parses the `--groups` argument, since [`MercError`] is not a [`std::error::Error`] that clap accepts.
fn parse_grouping(text: &str) -> Result<SummandGrouping, String> {
    text.parse::<SummandGrouping>().map_err(|error| error.to_string())
}

/// What the symbolic subcommands explore: the input PBES in standard recursive form, with its rewriter.
struct SymbolicInput {
    srf: SrfPbes,
    rewriter: InnerDataRewriter,
    encoding: SymbolicLpsOptions,
    options: ReachabilityOptions,
}

impl ExploreSymbolicArgs {
    /// Reads the input PBES and converts it to standard recursive form, which is written to
    /// `--dump-srf`.
    fn prepare(&self, cli: &Cli, timing: &Timing) -> Result<SymbolicInput, MercError> {
        let encoding = SymbolicLpsOptions {
            grouping: self.groups.clone(),
            order: self.reorder.variable_order()?,
        };

        let pbes = self.input.read(timing)?;
        let rewriter = InnerDataRewriter::new(cli.rewriter, &pbes.data_specification)?;
        // The conversion to standard recursive form requires a normalised PBES without shadowing.
        let transformations = if cli.no_preprocess {
            &[
                PbesTransformation::InstantiateGlobalVariables,
                PbesTransformation::RenameShadowing,
                PbesTransformation::Normalise,
            ]
        } else {
            SYMBOLIC_PBES_PREPROCESSING
        };
        let pbes = TransformedPbes::new(&pbes, &rewriter, transformations)?.to_pbes();
        let srf = pbes_to_srf(&pbes, true)?;

        if let Some(output) = &self.dump_srf {
            write!(File::create(output)?, "{}", srf.to_pbes())?;
            info!("SRF PBES written to '{}'", output.display());
        }

        Ok(SymbolicInput {
            srf,
            rewriter,
            encoding,
            options: ReachabilityOptions {
                strategy: self.exploration.strategy,
                detect_deadlocks: false,
                cached: self.cached,
                saturation_rounds: self.exploration.saturation_rounds(),
            },
        })
    }
}

#[derive(clap::Args, Debug)]
struct SolveSymbolicArgs {
    #[command(flatten)]
    explore: ExploreSymbolicArgs,

    /// Write the symbolic parity game as an explicit one to this file in the PGSolver `.pg` format, for
    /// debugging. Its first vertex is not necessarily the initial one, and vertices without successors
    /// stay without them. If not given, the game is not written.
    #[arg(long, short('o'))]
    output: Option<PathBuf>,

    /// Verify the solution after computing it.
    #[arg(long, default_value_t = false)]
    verify_solution: bool,
}

fn main() -> ExitCode {
    let cli = Cli::parse();

    env_logger::Builder::new()
        .filter_level(cli.verbosity.log_level_filter())
        .parse_default_env()
        .init();

    if cli.version.into() {
        eprintln!("{}", Version);
        return ExitCode::SUCCESS;
    }

    let timing = Timing::new();
    let result = handle_command(&cli, &timing);

    if cli.timings {
        timing.print();
    }

    print_allocator_metrics();
    report_error(result)
}

fn handle_command(cli: &Cli, timing: &Timing) -> Result<(), MercError> {
    if let Some(command) = &cli.commands {
        match command {
            Commands::ExploreExplicit(args) => {
                let game = args.explore(cli, timing)?;
                println!("Number of vertices: {}", game.num_of_vertices());
                println!("Number of edges: {}", game.num_of_edges());
            }
            Commands::ExploreSymbolic(args) => handle_explore_symbolic(cli, args, timing)?,
            Commands::SolveExplicit(args) => handle_solve_explicit(cli, args, timing)?,
            Commands::SolveSymbolic(args) => handle_solve_symbolic(cli, args, timing)?,
            Commands::Print(args) => print!("{}", args.read(timing)?),
        }
    }

    Ok(())
}

/// Solves the input PBES explicitly, and prints whether its initial instantiation is true.
fn handle_solve_explicit(cli: &Cli, args: &SolveArgs, timing: &Timing) -> Result<(), MercError> {
    let game = args.explore.explore(cli, timing)?;

    let (solution, strategy) = timing.measure("solve", || match args.solver {
        Solver::Zielonka => solve_zielonka(&game, args.verify_solution),
        Solver::PriorityPromotion => solve_priority_promotion(&game, args.verify_solution),
    });
    if let Some(strategy) = strategy {
        verify_solution(&game, &solution, &strategy);
    }

    let winner = if solution[Player::Even.to_index()][*game.initial_vertex()] {
        Player::Even
    } else {
        Player::Odd
    };
    println!("{}", winner.solution());
    Ok(())
}

/// Explores the input PBES symbolically with the decision diagram library of `--backend`.
fn handle_explore_symbolic(cli: &Cli, args: &ExploreSymbolicArgs, timing: &Timing) -> Result<(), MercError> {
    let input = args.prepare(cli, timing)?;
    cli.symbolic.with_backend(ExploreSymbolic { args, input, timing })
}

/// Explores a PBES symbolically, and prints the number of reachable instantiations.
struct ExploreSymbolic<'a> {
    args: &'a ExploreSymbolicArgs,
    input: SymbolicInput,
    timing: &'a Timing,
}

impl WithBackend for ExploreSymbolic<'_> {
    type Output = ();

    fn run<L: LddBackend, B: BddBackend>(self, storage: &L, _new_bdd: &dyn Fn() -> B) -> Result<(), MercError> {
        let ExploreSymbolic { args, input, timing } = self;
        let explorer = SrfExplorer::new(&input.srf, &input.rewriter, args.reset)?;
        let states = explore_pbes_symbolic(storage, explorer, &input.encoding, &input.options, timing)?;
        println!(
            "Number of states: {}",
            storage.len_cached(&states, &mut L::LenCache::default())
        );
        Ok(())
    }
}

/// Solves the input PBES symbolically with the decision diagram library of `--backend`, and prints whether
/// its initial instantiation is true, as [`handle_solve_explicit`] does.
fn handle_solve_symbolic(cli: &Cli, args: &SolveSymbolicArgs, timing: &Timing) -> Result<(), MercError> {
    let input = args.explore.prepare(cli, timing)?;
    cli.symbolic.with_backend(SolveSymbolic { args, input, timing })
}

/// Explores a PBES into a symbolic parity game, solves it, and prints the solution.
struct SolveSymbolic<'a> {
    args: &'a SolveSymbolicArgs,
    input: SymbolicInput,
    timing: &'a Timing,
}

impl WithBackend for SolveSymbolic<'_> {
    type Output = ();

    fn run<L: LddBackend, B: BddBackend>(self, storage: &L, _new_bdd: &dyn Fn() -> B) -> Result<(), MercError> {
        let SolveSymbolic { args, input, timing } = self;
        let explorer = SrfExplorer::new(&input.srf, &input.rewriter, args.explore.reset)?;
        let symbolic = explore_pbes_symbolic_game(
            storage,
            explorer,
            &input.encoding,
            &input.options,
            args.verify_solution,
            timing,
        )?;
        info!("{}", symbolic.game);

        if let Some(output) = &args.output {
            let (game, _) = convert_symbolic_parity_game(storage, &symbolic.game, &symbolic.vertices)?;
            write_pg(&mut File::create(output)?, &game)?;
            info!("Parity game written to '{}'", output.display());
        }

        let game = ExtendedParityGame::new(
            symbolic
                .game
                .with_attractor_algorithm(AttractorAlgorithm::from(args.explore.exploration.strategy)),
            symbolic.initial_vertex,
            symbolic.sinks,
        );

        // Verifying needs the winner of every vertex, so the solver cannot stop at the initial one.
        let (winner, solution) = timing.measure("solve", || solve_symbolic_zielonka(&game, !args.verify_solution))?;
        if args.verify_solution {
            timing.measure("verify", || {
                verify_symbolic_strategy(&game.game, &game.initial_vertex, &solution)
            })?;
        }

        println!("{}", winner.solution());
        Ok(())
    }
}
