//! The parameter transformations of `merc_equations` on PBESs of the mCRL2 toolset:
//!
//! - parameter elimination removes the parameters that `pbesparelm` removes;
//! - constant elimination removes at least the parameters that `pbesconstelm` removes without
//!   `--compute-conditions`, since it also ignores the instantiations whose guard is `false`;
//!
//! and both keep the solution by `pbessolve`. Skipped when `MCRL2_PATH` is not set.

use std::fs::File;
use std::path::Path;
use std::path::PathBuf;
use std::process::Command;

use merc_equations::eliminate_constant_parameters;
use merc_equations::remove_unused_parameters;
use merc_io::temp_dir;
use merc_io::traced_command;
use merc_pbes::IndexedPbes;
use merc_pbes::Pbes;
use merc_pbes::read_pbes;
use merc_pbes::write_pbes;
use merc_sabre::InnermostRewriter;
use merc_sabre::RewriteSpecification;
use test_case::test_case;

/// The file at `path`, relative to the repository root.
fn repository(path: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..").join(path)
}

/// Runs the toolset's `tool` with `arguments`, and fails the test when it fails.
fn run(mcrl2: &Path, tool: &str, arguments: &[&Path]) {
    let status = traced_command(Command::new(mcrl2.join(tool)).args(arguments))
        .unwrap_or_else(|error| panic!("Failed to execute {tool}: {error}"));
    assert!(status.success(), "{tool} failed with status: {status}");
}

/// The solution of the PBES at `path` by `pbessolve`.
fn solve(mcrl2: &Path, path: &Path) -> String {
    let output = Command::new(mcrl2.join("pbessolve"))
        .arg(path)
        .output()
        .expect("Failed to execute pbessolve");
    assert!(output.status.success(), "pbessolve failed on {}", path.display());
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

fn read(path: &Path) -> Pbes {
    read_pbes(File::open(path).unwrap_or_else(|_| panic!("{} exists", path.display())))
        .unwrap_or_else(|error| panic!("Failed to read {}: {error}", path.display()))
}

/// The number of parameters of every equation of `pbes`, by name.
fn parameters(pbes: &Pbes) -> Vec<(String, usize)> {
    let mut parameters: Vec<(String, usize)> = pbes
        .equations
        .iter()
        .map(|equation| {
            (
                equation.variable.name().value().to_string(),
                equation.variable.parameters().iter().count(),
            )
        })
        .collect();
    parameters.sort();
    parameters
}

/// Writes `result` to `work` and checks that its solution is the one of `input`.
fn assert_same_solution(mcrl2: &Path, input: &Path, result: &Pbes, work: &Path, what: &str) {
    let path = work.join(format!("{what}.pbes"));
    write_pbes(result, File::create(&path).expect("Failed to create the output")).expect("Failed to write the PBES");
    assert_eq!(
        solve(mcrl2, input),
        solve(mcrl2, &path),
        "{what} changes the solution of {}",
        input.display()
    );
}

/// The total number of parameters of `pbes`.
fn total(pbes: &Pbes) -> usize {
    parameters(pbes).iter().map(|(_, count)| count).sum()
}

/// Compares both transformations on the PBES at `input` with the toolset. With `constants`, the
/// PBES has parameters that `pbesconstelm` removes, which is checked, so that the comparison is
/// not vacuous.
fn compare(mcrl2: &Path, input: &Path, work: &Path, constants: bool) {
    // Parameter elimination: the same parameters as pbesparelm.
    let reference_path = work.join("pbesparelm.pbes");
    run(mcrl2, "pbesparelm", &[input, &reference_path]);
    let mut system = IndexedPbes::new(read(input));
    remove_unused_parameters(&mut system);
    let result = system.into_pbes();
    assert_eq!(
        parameters(&result),
        parameters(&read(&reference_path)),
        "merc and pbesparelm keep different parameters of {}",
        input.display()
    );
    assert_same_solution(mcrl2, input, &result, work, "parameter elimination");

    // Constant elimination: at most the parameters of pbesconstelm, in every equation.
    let reference_path = work.join("pbesconstelm.pbes");
    run(mcrl2, "pbesconstelm", &[input, &reference_path]);
    let pbes = read(input);
    let data = pbes
        .complete_data_specification()
        .unwrap_or_else(|error| panic!("Failed to complete the data specification: {error}"));
    let mut rewriter = InnermostRewriter::new(&RewriteSpecification::from_data_specification(&data));
    let mut system = IndexedPbes::new(pbes);
    eliminate_constant_parameters(&mut system, &mut rewriter);
    let result = system.into_pbes();
    let reference = read(&reference_path);
    if constants {
        assert!(
            total(&reference) < total(&read(input)),
            "pbesconstelm removes no parameters of {}",
            input.display()
        );
    }
    for ((name, kept), (other, theirs)) in parameters(&result).iter().zip(&parameters(&reference)) {
        assert_eq!(name, other, "the equations differ");
        assert!(
            kept <= theirs,
            "merc keeps {kept} parameters of {name} in {}, pbesconstelm {theirs}",
            input.display()
        );
    }
    assert_same_solution(mcrl2, input, &result, work, "constant elimination");
}

/// The PBESs of `examples/pbes` that `pbessolve` solves quickly. `pbesparelm` removes parameters
/// of all but `c` (a: 4 to 1, alloc3: 16 to 8, b: 4 to 1, dining8: 2 to 1).
#[test_case("a" ; "a")]
#[test_case("alloc3" ; "alloc3")]
#[test_case("b" ; "b")]
#[test_case("c" ; "c")]
#[test_case("dining8" ; "dining8")]
#[cfg_attr(miri, ignore)] // Runs the toolset.
fn test_parameter_transformations_on_examples(name: &str) {
    let Ok(mcrl2) = std::env::var("MCRL2_PATH") else {
        println!("Skipping test: MCRL2_PATH not set");
        return;
    };
    let mcrl2 = PathBuf::from(mcrl2);
    let work = temp_dir("test_pbes_parameters").expect("Failed to create a temporary directory");
    let input = work.path().join("input.pbes");
    run(
        &mcrl2,
        "txt2pbes",
        &[&repository(&format!("examples/pbes/{name}.text.pbes")), &input],
    );
    compare(&mcrl2, &input, work.path(), false);
}

/// The PBESs of `abp` with some of its formulas. `pbesparelm` removes 3 of the 11 parameters of
/// `nodeadlock`, and none of the others, which check that nothing is removed that is used.
#[test_case("nodeadlock" ; "nodeadlock")]
#[test_case("infinitely_often_lost" ; "infinitely_often_lost")]
#[test_case("no_duplication_of_messages" ; "no_duplication_of_messages")]
#[test_case("read_then_eventually_send_if_fair" ; "read_then_eventually_send_if_fair")]
#[cfg_attr(miri, ignore)] // Runs the toolset.
fn test_parameter_transformations_on_abp(formula: &str) {
    let Ok(mcrl2) = std::env::var("MCRL2_PATH") else {
        println!("Skipping test: MCRL2_PATH not set");
        return;
    };
    let mcrl2 = PathBuf::from(mcrl2);
    let work = temp_dir("test_pbes_parameters_abp").expect("Failed to create a temporary directory");
    let lps = work.path().join("abp.lps");
    let input = work.path().join("input.pbes");
    run(
        &mcrl2,
        "mcrl22lps",
        &[&repository("examples/mCRL2/academic/abp/abp.mcrl2"), &lps],
    );
    let formula = repository(&format!("examples/mCRL2/academic/abp/{formula}.mcf"));
    let status = traced_command(
        Command::new(mcrl2.join("lps2pbes"))
            .arg("-f")
            .arg(&formula)
            .arg(&lps)
            .arg(&input),
    )
    .expect("Failed to execute lps2pbes");
    assert!(status.success(), "lps2pbes failed with status: {status}");
    compare(&mcrl2, &input, work.path(), false);
}

/// The absence of deadlock for examples whose LPS, linearised without constant elimination
/// (`mcrl22lps --no-constelm`), has constant parameters, which the PBES inherits.
#[test_case("allow/allow" ; "allow")]
#[test_case("block/block" ; "block")]
#[test_case("dining/dining3" ; "dining3")]
#[cfg_attr(miri, ignore)] // Runs the toolset.
fn test_constant_elimination_on_pbes_with_constants(example: &str) {
    let Ok(mcrl2) = std::env::var("MCRL2_PATH") else {
        println!("Skipping test: MCRL2_PATH not set");
        return;
    };
    let mcrl2 = PathBuf::from(mcrl2);
    let work = temp_dir("test_pbes_constants").expect("Failed to create a temporary directory");
    let lps = work.path().join("model.lps");
    let formula = work.path().join("nodeadlock.mcf");
    let input = work.path().join("input.pbes");
    std::fs::write(&formula, "[true*]<true>true").expect("Failed to write the formula");
    let spec = repository(&format!("examples/mCRL2/academic/{example}.mcrl2"));
    let status = traced_command(
        Command::new(mcrl2.join("mcrl22lps"))
            .arg("--no-constelm")
            .arg(&spec)
            .arg(&lps),
    )
    .expect("Failed to execute mcrl22lps");
    assert!(status.success(), "mcrl22lps failed with status: {status}");
    let status = traced_command(
        Command::new(mcrl2.join("lps2pbes"))
            .arg("-f")
            .arg(&formula)
            .arg(&lps)
            .arg(&input),
    )
    .expect("Failed to execute lps2pbes");
    assert!(status.success(), "lps2pbes failed with status: {status}");
    compare(&mcrl2, &input, work.path(), true);
}
