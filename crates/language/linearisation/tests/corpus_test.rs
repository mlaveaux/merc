//! The corpus: every `.mcrl2` file under `examples/mCRL2` goes through the parser, the type
//! checker, the lowering and the linearisation without panicking, and its outcome is compared with
//! the snapshot `tests/snapshot/corpus.txt`. In a debug build this also checks the pre- and
//! postconditions that the phases assert, on real specifications.
//!
//! The files in [SLOW] are left out: they take more than two seconds in a release build, most of
//! them because their parallel compositions need the alphabet reduction of the plan (E).

mod common;

use std::fmt::Write as _;
use std::path::Path;
use std::path::PathBuf;

use merc_linearisation::LineariseOptions;
use merc_utilities::check_snapshot;

use common::Outcome;
use common::linearise_text;

/// Bump this whenever the format of the snapshot changes.
const SNAPSHOT_VERSION: u32 = 6;

/// The files, relative to `examples/mCRL2`, that are too slow to linearise in this test.
const SLOW: &[&str] = &[
    "academic/bke/bke.mcrl2",
    "academic/bounded_ricart-agrawala/RA_fixed+broadcast/RA_fixed+broadcast_spec.mcrl2",
    "academic/bounded_ricart-agrawala/RA_fixed+reduced/RA_fixed+reduced_spec.mcrl2",
    "academic/bounded_ricart-agrawala/RA_fixed/RA_fixed_spec.mcrl2",
    "academic/bounded_ricart-agrawala/RA_original/RA_original_spec.mcrl2",
    "academic/commprot/commprot.mcrl2",
    "academic/dining/dining3_schedule.mcrl2",
    "academic/dining/dining3_schedule_seq.mcrl2",
    "academic/dining/dining8.mcrl2",
    "academic/dining/dining_10.mcrl2",
    "academic/leader/dolev_klawe_rodeh.mcrl2",
    "academic/leader/leader.mcrl2",
    "academic/minepump_product_line/family_based_experiments/formula1/mp_fts_prop1.mcrl2",
    "academic/minepump_product_line/family_based_experiments/formula10/mp_fts_prop10.mcrl2",
    "academic/minepump_product_line/family_based_experiments/formula11/mp_fts_prop11.mcrl2",
    "academic/minepump_product_line/family_based_experiments/formula12/mp_fts_prop12.mcrl2",
    "academic/minepump_product_line/family_based_experiments/formula2/mp_fts_prop2.mcrl2",
    "academic/minepump_product_line/family_based_experiments/formula3/mp_fts_prop3.mcrl2",
    "academic/minepump_product_line/family_based_experiments/formula4/mp_fts_prop4.mcrl2",
    "academic/minepump_product_line/family_based_experiments/formula5/mp_fts_prop5.mcrl2",
    "academic/minepump_product_line/family_based_experiments/formula6/mp_fts_prop6.mcrl2",
    "academic/minepump_product_line/family_based_experiments/formula7/mp_fts_prop7.mcrl2",
    "academic/minepump_product_line/family_based_experiments/formula8/mp_fts_prop8.mcrl2",
    "academic/minepump_product_line/family_based_experiments/formula9/mp_fts_prop9.mcrl2",
    "academic/minepump_product_line/minepump_fts.mcrl2",
    "academic/minepump_product_line/product_based_experiments/formula1/minepump.mcrl2",
    "academic/minepump_product_line/product_based_experiments/formula10/minepump.mcrl2",
    "academic/minepump_product_line/product_based_experiments/formula11/minepump.mcrl2",
    "academic/minepump_product_line/product_based_experiments/formula12/minepump.mcrl2",
    "academic/minepump_product_line/product_based_experiments/formula2/minepump.mcrl2",
    "academic/minepump_product_line/product_based_experiments/formula3/minepump.mcrl2",
    "academic/minepump_product_line/product_based_experiments/formula4/minepump.mcrl2",
    "academic/minepump_product_line/product_based_experiments/formula5/minepump.mcrl2",
    "academic/minepump_product_line/product_based_experiments/formula6/minepump.mcrl2",
    "academic/minepump_product_line/product_based_experiments/formula7/minepump.mcrl2",
    "academic/minepump_product_line/product_based_experiments/formula8/minepump.mcrl2",
    "academic/minepump_product_line/product_based_experiments/formula9/minepump.mcrl2",
    "academic/mutex_models/Petersons-3/Petersons-3_spec.mcrl2",
    "academic/non-atomic_registers/Aravind_BLRU/Aravind_BLRU_spec.mcrl2",
    "academic/non-atomic_registers/Attiya-Welch/Attiya-Welch_spec.mcrl2",
    "academic/non-atomic_registers/Attiya-Welch_alternate/Attiya-Welch_alternate_spec.mcrl2",
    "academic/non-atomic_registers/Dekker/Dekker_spec.mcrl2",
    "academic/non-atomic_registers/Dijkstra/Dijkstra_spec.mcrl2",
    "academic/non-atomic_registers/Knuth/Knuth_spec.mcrl2",
    "academic/non-atomic_registers/Lamport_3bit/Lamport_3bit_spec.mcrl2",
    "academic/non-atomic_registers/Lamport_3bit_incorrect_z/Lamport_3bit_incorrect_z_spec.mcrl2",
    "academic/non-atomic_registers/Peterson/Peterson_spec.mcrl2",
    "academic/non-atomic_registers/Szymanski_3bit_linear_wait/Szymanski_3bit_linear_wait_spec.mcrl2",
    "academic/non-atomic_registers/Szymanski_3bitlw_sem/Szymanski_3bitlw_sem_spec.mcrl2",
    "academic/non-atomic_registers/Szymanski_flag/Szymanski_flag_spec.mcrl2",
    "academic/non-atomic_registers/Szymanski_flag_with_bits/Szymanski_flag_with_bits_spec.mcrl2",
    "academic/non-atomic_registers/Szymanski_fwb_pe/Szymanski_fwb_pe_spec.mcrl2",
    "academic/swp/swp_with_tanenbaums_bug.mcrl2",
    "industrial/DIRAC/SMS.mcrl2",
    "industrial/ERTMS/version1A/section_I/IU/ertms-hl3.mcrl2",
    "industrial/ERTMS/version1A/section_I/SU/ertms-hl3.mcrl2",
    "industrial/ERTMS/version1A/section_II/IU/ertms-hl3.announce.mcrl2",
    "industrial/ERTMS/version1A/section_II/IU/ertms-hl3.mcrl2",
    "industrial/ERTMS/version1A/section_II/SU/ertms-hl3.announce.mcrl2",
    "industrial/ERTMS/version1A/section_II/SU/ertms-hl3.mcrl2",
    "industrial/MLV/MLV.mcrl2",
    "industrial/alma/alma.mcrl2",
    "industrial/brp/brp.mcrl2",
    "industrial/flexray/3_Ideal_trace.expanded.mcrl2",
    "industrial/flexray/3_Mute_follower.expanded.mcrl2",
    "industrial/flexray/3_Mute_leader.expanded.mcrl2",
    "industrial/flexray/3_Regular.expanded.mcrl2",
    "industrial/flexray/Big_Deaf_follower.expanded.mcrl2",
    "industrial/ieee-11073/11073.mcrl2",
    "industrial/lift/lift3-final.mcrl2",
    "industrial/lift/lift3-init.mcrl2",
    "project/wafer_stepper/wafer_stepper.mcrl2",
    "software_models/Lamport_queue/Lamport_queue_spec.mcrl2",
];

/// Every `.mcrl2` file under `dir`, in sorted order.
fn files(dir: &Path, result: &mut Vec<PathBuf>) {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)
        .expect("Failed to read a directory of the corpus")
        .map(|entry| entry.expect("Failed to read a directory entry").path())
        .collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            files(&path, result);
        } else if path.extension().is_some_and(|extension| extension == "mcrl2") {
            result.push(path);
        }
    }
}

/// A one-line summary of `outcome`.
fn summary(outcome: &Outcome) -> String {
    match outcome {
        Outcome::Linearised(lps) => format!(
            "linearised: {} parameters, {} action summands",
            lps.process_parameters.len(),
            lps.action_summands.len()
        ),
        Outcome::NotLinearised(_, error) => format!("not linearised: {error}"),
        Outcome::TypeError(error) => format!("type error: {}", error.lines().next().unwrap_or_default()),
        Outcome::ParseError(error) => format!("parse error: {}", error.lines().next().unwrap_or_default()),
    }
}

#[test]
#[cfg_attr(miri, ignore)] // pest calls into psm, which miri does not support.
fn test_corpus() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../examples/mCRL2");
    let mut paths = Vec::new();
    files(&root, &mut paths);

    let mut snapshot = String::new();
    let mut panics = Vec::new();
    for path in paths {
        let name = path
            .strip_prefix(&root)
            .expect("a file of the corpus")
            .to_string_lossy()
            .replace('\\', "/");
        if SLOW.contains(&name.as_str()) {
            continue;
        }
        let text = std::fs::read_to_string(&path).expect("Failed to read a file of the corpus");
        let outcome = std::panic::catch_unwind(|| summary(&linearise_text(&text, &LineariseOptions::default())));
        let summary = outcome.unwrap_or_else(|_| {
            panics.push(name.clone());
            "panicked".to_string()
        });
        writeln!(snapshot, "{name}: {summary}").expect("writing to a string");
    }

    assert!(panics.is_empty(), "the linearisation panics on {panics:?}");
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/snapshot/corpus.txt");
    check_snapshot(&snapshot, &path, SNAPSHOT_VERSION).expect("Could not read or write the snapshot");
}
