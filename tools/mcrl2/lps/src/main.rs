use std::fs::File;
use std::io::BufWriter;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use clap::Subcommand;
use log::info;

use merc_explore::CachingStrategy;
use merc_explore::ExplorationStrategy;
use merc_lps::LpsFormat;
use merc_lts::AutFormat;
use merc_lts::AutStream;
use merc_lts::LtsFormat;
use merc_lts::LtsStream;
use merc_lts::MutexLtsBuilder;
use merc_lts::guess_lts_output_format;
use merc_symbolic::BackendKind;
use merc_symbolic::ExplorationArgs;
use merc_symbolic::LddBackend;
use merc_symbolic::LddLenCache;
use merc_symbolic::MaxIterationsArgs;
use merc_symbolic::OxiddArgs;
use merc_symbolic::ReachabilityOptions;
use merc_symbolic::ReorderArgs;
use merc_symbolic::SummandGrouping;
use merc_symbolic::SymbolicLTS;
use merc_symbolic::SymbolicLpsOptions;
use merc_symbolic::ldd_len;
use merc_symbolic::write_symbolic_lts;
use merc_tools::VerbosityFlag;
use merc_tools::Version;
use merc_tools::VersionFlag;
use merc_tools::report_error;
use merc_unsafety::print_allocator_metrics;
use merc_utilities::MercError;
use merc_utilities::Timing;

use mcrl2::DataRewriter;
use mcrl2::LinearProcessSpecification;
use mcrl2::PreprocessOptions;
use mcrl2::RewriteStrategy;
use mcrl2::preprocess;
use mcrl2::read_lps;
use mcrl2::read_lps_text;
use mcrl2::set_reporting_level;
use mcrl2::verbosity_to_log_level;

use merc_lps::Mcrl2MultiActionLabel;
use merc_lps::convert_data_specification;
use merc_lps::explore_lps_explicit;
use merc_lps::explore_lps_explicit_parallel;
use merc_lps::explore_lps_symbolic;
use merc_lps::explore_lps_symbolic_to_sym;

/// A command line tool for linear process specifications (LPSs)
#[derive(clap::Parser, Debug)]
#[command(arg_required_else_help = true)]
struct Cli {
    #[command(flatten)]
    version: VersionFlag,

    #[command(flatten)]
    verbosity: VerbosityFlag,

    #[arg(long, global = true)]
    timings: bool,

    /// Skip the preprocessing that mCRL2 applies to an LPS before exploring it.
    #[arg(long, global = true, default_value_t = false)]
    no_preprocess: bool,

    /// The rewrite strategy of the mCRL2 data rewriter.
    #[arg(long, global = true, value_enum, default_value_t = RewriteStrategy::Jitty)]
    rewriter: RewriteStrategy,

    #[command(flatten)]
    oxidd: OxiddArgs,

    #[command(subcommand)]
    commands: Option<Commands>,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Explores the state space of an LPS symbolically
    Explore(ExploreArgs),
    /// Explores the state space of an LPS explicitly
    ExploreExplicit(ExploreExplicitArgs),
}

/// The input LPS shared by every subcommand.
#[derive(clap::Args, Debug)]
struct InputArgs {
    /// The input LPS file.
    filename: String,

    /// Explicitly choose the format of the input LPS file.
    #[arg(long, short('i'), value_enum)]
    format: Option<LpsFormat>,
}

impl InputArgs {
    /// Reads the LPS in the explicitly chosen format, or the binary LPS format
    /// when no format is given.
    ///
    /// If `preprocess_lps` is true, the LPS is preprocessed using the default
    /// preprocessing options.
    fn read(&self, timing: &Timing, preprocess_lps: bool) -> Result<LinearProcessSpecification, MercError> {
        let lps = timing.measure("load LPS", || match self.format.unwrap_or(LpsFormat::Lps) {
            LpsFormat::Lps => read_lps(&self.filename),
            LpsFormat::Text => read_lps_text(&self.filename),
        })?;

        if preprocess_lps {
            timing.measure("preprocess LPS", || preprocess(&lps, &PreprocessOptions::default()))
        } else {
            info!("Skipping LPS preprocessing (--no-preprocess)");
            Ok(lps)
        }
    }
}

#[derive(clap::Args, Debug)]
struct ExploreArgs {
    #[command(flatten)]
    input: InputArgs,

    #[command(flatten)]
    exploration: ExplorationArgs,

    /// How the summands are distributed over the transition groups: 'none' (one group per summand),
    /// 'used' (join summands using the same parameters), 'simple' (join summands with the same
    /// read/write pattern) or a partition of the summand indices, e.g. '0; 1 3 4; 2 5'.
    #[arg(long, default_value_t = SummandGrouping::default(), value_parser = parse_grouping)]
    groups: SummandGrouping,

    #[command(flatten)]
    reorder: ReorderArgs,

    /// Detect and report deadlock states (reachable states with no outgoing transition).
    #[arg(long)]
    deadlocks: bool,

    /// Cache the domain of every transition relation, so that successors are only learned for
    /// process parameter values that a group has not seen before.
    #[arg(long)]
    cached: bool,

    #[command(flatten)]
    max_iterations: MaxIterationsArgs,

    /// Write the reachable symbolic LTS to this .sym file, including the data specification,
    /// process parameters, parameter values and action labels. If not given, the LTS is not written.
    #[arg(long, short('o'))]
    output: Option<PathBuf>,
}

/// Parses the `--groups` argument, since [`MercError`] is not a [`std::error::Error`] that clap accepts.
fn parse_grouping(text: &str) -> Result<SummandGrouping, String> {
    text.parse::<SummandGrouping>().map_err(|error| error.to_string())
}

#[derive(clap::Args, Debug)]
struct ExploreExplicitArgs {
    #[command(flatten)]
    input: InputArgs,

    /// Explicitly specify the output LTS file format.
    #[arg(long, short('o'), value_enum)]
    out_format: Option<LtsFormat>,

    /// Specify the output LTS. If not given, the LTS is not written.
    #[arg(long)]
    output: Option<PathBuf>,

    #[arg(long, short('c'), value_enum, default_value_t = CachingStrategy::None)]
    caching: CachingStrategy,

    /// Order in which discovered states are explored.
    #[arg(long, short('s'), value_enum, default_value_t = ExplorationStrategy::Dfs)]
    strategy: ExplorationStrategy,

    /// Use a control flow graph analysis to prune summands whose control flow
    /// guard cannot hold in the current state. The explored transition system is
    /// unchanged.
    #[arg(long)]
    control_flow: bool,

    /// Number of worker threads, taken from the global `--threads`.
    #[arg(skip)]
    threads: usize,

    /// Pin each worker thread round-robin to the available CPU cores.
    #[arg(long, default_value_t = false)]
    pinned: bool,
}

fn main() -> ExitCode {
    let mut cli = Cli::parse();
    let threads = cli.oxidd.threads();
    if let Some(Commands::ExploreExplicit(args)) = &mut cli.commands {
        args.threads = threads;
    }

    env_logger::Builder::new()
        .filter_level(cli.verbosity.log_level_filter())
        .parse_default_env()
        .init();

    // Enable logging on the mCRL2 side
    set_reporting_level(verbosity_to_log_level(cli.verbosity.verbosity()));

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
    let preprocess_lps = !cli.no_preprocess;

    if let Some(command) = &cli.commands {
        match command {
            Commands::Explore(args) => handle_explore(cli, args, timing, preprocess_lps)?,
            Commands::ExploreExplicit(args) => handle_explore_explicit(args, cli.rewriter, timing, preprocess_lps)?,
        }
    }

    Ok(())
}

/// Handles symbolic exploration of an LPS, with the decision diagram library of `--backend`.
fn handle_explore(cli: &Cli, args: &ExploreArgs, timing: &Timing, preprocess_lps: bool) -> Result<(), MercError> {
    let lps = args.input.read(timing, preprocess_lps)?;
    let rewriter = DataRewriter::new(&lps.data_specification(), cli.rewriter)?;

    let options = ReachabilityOptions {
        strategy: args.exploration.strategy,
        detect_deadlocks: args.deadlocks,
        cached: args.cached,
    };

    let encoding = SymbolicLpsOptions {
        grouping: args.groups.clone(),
        order: args.reorder.variable_order()?,
    };

    let complete = match cli.oxidd.backend() {
        BackendKind::Oxidd => {
            let storage = cli.oxidd.init_ldd_manager();
            if let Some(output) = &args.output {
                let result = explore_lps_symbolic_to_sym(
                    &storage,
                    lps,
                    rewriter,
                    &encoding,
                    &options,
                    timing,
                    args.max_iterations.on_iteration(),
                )?;
                println!(
                    "Number of states: {}",
                    ldd_len(result.lts.states(), &mut LddLenCache::new())
                );
                if let Some(deadlocks) = &result.deadlocks {
                    println!("Number of deadlocks: {}", ldd_len(deadlocks, &mut LddLenCache::new()));
                }

                let mut file = BufWriter::new(File::create(output)?);
                write_symbolic_lts(&storage, &mut file, &result.lts)?;
                result.complete
            } else {
                explore_with_backend(&storage, args, lps, rewriter, &encoding, &options, timing)?
            }
        }
        BackendKind::Sylvan => {
            if args.output.is_some() {
                return Err("Writing a symbolic LTS (--output) is only supported with --backend oxidd".into());
            }
            explore_sylvan(cli, args, lps, rewriter, &encoding, &options, timing)?
        }
    };

    args.max_iterations.warn_if_incomplete(complete);

    Ok(())
}

#[cfg(feature = "sylvan")]
fn explore_sylvan(
    cli: &Cli,
    args: &ExploreArgs,
    lps: LinearProcessSpecification,
    rewriter: DataRewriter,
    encoding: &SymbolicLpsOptions,
    options: &ReachabilityOptions,
    timing: &Timing,
) -> Result<bool, MercError> {
    let backend = cli.oxidd.init_sylvan_backend();
    let _stop = StopSylvan(backend);
    explore_with_backend(&backend, args, lps, rewriter, encoding, options, timing)
}

/// Stops Sylvan when it is dropped, also when the exploration panics and unwinds.
///
/// The Lace workers must exit before the process does: the jitty rewriter creates function-local static terms of
/// mCRL2 on them, which mCRL2 only hands over to the main thread when the worker thread exits, and their destructors
/// at process exit run on the main thread. Without the handover those destructors abort the process.
#[cfg(feature = "sylvan")]
struct StopSylvan(merc_symbolic::SylvanBackend);

#[cfg(feature = "sylvan")]
impl Drop for StopSylvan {
    fn drop(&mut self) {
        // SAFETY: The guard is created before any set and dropped after `explore_with_backend` returned or unwound,
        // which drops every set, and nothing uses Sylvan afterwards.
        unsafe { self.0.sylvan().stop() };
    }
}

#[cfg(not(feature = "sylvan"))]
fn explore_sylvan(
    _cli: &Cli,
    _args: &ExploreArgs,
    _lps: LinearProcessSpecification,
    _rewriter: DataRewriter,
    _encoding: &SymbolicLpsOptions,
    _options: &ReachabilityOptions,
    _timing: &Timing,
) -> Result<bool, MercError> {
    Err("This build does not include Sylvan, rebuild with `--features sylvan` to use --backend sylvan".into())
}

/// Explores the LPS with the given decision diagram library, prints the number of states and deadlocks, and returns
/// whether the exploration was complete.
fn explore_with_backend<B: LddBackend>(
    backend: &B,
    args: &ExploreArgs,
    lps: LinearProcessSpecification,
    rewriter: DataRewriter,
    encoding: &SymbolicLpsOptions,
    options: &ReachabilityOptions,
    timing: &Timing,
) -> Result<bool, MercError> {
    let result = explore_lps_symbolic(
        backend,
        lps,
        rewriter,
        encoding,
        options,
        timing,
        args.max_iterations.on_iteration(),
    )?;

    let mut cache = B::LenCache::default();
    println!("Number of states: {}", backend.len_cached(&result.states, &mut cache));
    if let Some(deadlocks) = &result.deadlocks {
        println!("Number of deadlocks: {}", backend.len_cached(deadlocks, &mut cache));
    }
    Ok(result.complete)
}

/// Handles the explicit exploration of an LPS.
fn handle_explore_explicit(
    args: &ExploreExplicitArgs,
    rewrite_strategy: RewriteStrategy,
    timing: &Timing,
    preprocess_lps: bool,
) -> Result<(), MercError> {
    let lps = args.input.read(timing, preprocess_lps)?;
    let rewriter = DataRewriter::new(&lps.data_specification(), rewrite_strategy)?;

    let output_format = guess_lts_output_format(args.output.as_deref(), args.out_format, LtsFormat::Aut);

    // The binary `.lts` format additionally carries a data specification, so it's handled
    // separately (see `handle_explore_explicit_lts`).
    if output_format == LtsFormat::Lts {
        return handle_explore_explicit_lts(args, lps, rewriter, timing);
    }

    let aut_format = match output_format {
        LtsFormat::Aut => AutFormat::Aut,
        LtsFormat::AutMcrl2 => AutFormat::AutMcrl2,
        LtsFormat::Bcg => {
            return Err(
                "BCG output is not supported by explore-explicit; write AUT or .lts and convert with merc-lts.".into(),
            );
        }
        LtsFormat::Lts => unreachable!("handled above"),
    };

    if args.threads > 1 {
        // Parallel exploration adds transitions concurrently, so the AUT writer
        // is wrapped in a `MutexLtsBuilder` that serialises the writes; the
        // expensive enumeration still happens outside the lock.
        if let Some(output) = &args.output {
            let mut file = BufWriter::new(File::create(output)?);
            let mut builder = MutexLtsBuilder::new(AutStream::with_format(&mut file, aut_format)?);
            explore_lps_explicit_parallel(
                &mut builder,
                lps,
                rewriter,
                args.caching,
                args.threads,
                args.control_flow,
                args.pinned,
                timing,
            )?;
        } else {
            // No output requested, discard the explored transitions.
            explore_lps_explicit_parallel(
                &mut (),
                lps,
                rewriter,
                args.caching,
                args.threads,
                args.control_flow,
                args.pinned,
                timing,
            )?;
        }
    } else if let Some(output) = &args.output {
        let mut file = BufWriter::new(File::create(output)?);
        let mut builder: AutStream<_, Mcrl2MultiActionLabel> = AutStream::with_format(&mut file, aut_format)?;
        explore_lps_explicit(
            &mut builder,
            lps,
            rewriter,
            args.caching,
            args.strategy,
            args.control_flow,
            timing,
        )?;
    } else {
        // No output requested, discard the explored transitions.
        let mut builder: () = ();
        explore_lps_explicit(
            &mut builder,
            lps,
            rewriter,
            args.caching,
            args.strategy,
            args.control_flow,
            timing,
        )?;
    }

    Ok(())
}

/// Explores `lps` explicitly and streams the result straight to disk in the binary mCRL2 `.lts`
/// format via [`LtsStream`].
fn handle_explore_explicit_lts(
    args: &ExploreExplicitArgs,
    lps: LinearProcessSpecification,
    rewriter: DataRewriter,
    timing: &Timing,
) -> Result<(), MercError> {
    let Some(output) = &args.output else {
        // No output requested: still explore (for the stats and timing), but discard the
        // transitions rather than converting and writing them for nothing.
        if args.threads > 1 {
            explore_lps_explicit_parallel(
                &mut (),
                lps,
                rewriter,
                args.caching,
                args.threads,
                args.control_flow,
                args.pinned,
                timing,
            )?;
        } else {
            explore_lps_explicit(
                &mut (),
                lps,
                rewriter,
                args.caching,
                args.strategy,
                args.control_flow,
                timing,
            )?;
        }
        return Ok(());
    };

    // The data specification never changes during exploration, so convert it once up front,
    // before `lps` is consumed by the explorer below. `LtsStream::new` writes it immediately, as
    // the format's header.
    let data_spec = convert_data_specification(&lps);
    let stream = LtsStream::new(File::create(output)?, &data_spec)?;

    if args.threads > 1 {
        let mut builder = MutexLtsBuilder::new(stream);
        explore_lps_explicit_parallel(
            &mut builder,
            lps,
            rewriter,
            args.caching,
            args.threads,
            args.control_flow,
            args.pinned,
            timing,
        )?;
    } else {
        let mut builder = stream;
        explore_lps_explicit(
            &mut builder,
            lps,
            rewriter,
            args.caching,
            args.strategy,
            args.control_flow,
            timing,
        )?;
    }

    Ok(())
}
