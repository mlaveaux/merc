//! Authors: Maurice Laveaux and Sjef van Loo

use std::io::BufWriter;
use std::io::Read;
use std::io::Write;

use itertools::Itertools;
use log::info;
use regex::Regex;
use streaming_iterator::StreamingIterator;

use merc_io::LineIterator;
use merc_io::TimeProgress;
use merc_symbolic::BddBackend;
use merc_symbolic::FormatConfigSet;
use merc_utilities::MercError;

use crate::Features;
use crate::IOError;
use crate::PG;
use crate::Player;
use crate::Priority;
use crate::VariabilityParityGame;
use crate::VariabilityParityGameBuilder;
use crate::VertexIndex;

/// Reads a variability parity game in an extended PGSolver `.vpg` format from the given reader.
/// Note that the reader is buffered internally using a `BufReader`.
///
/// # Details
///
/// The format starts with the header lines, followed by one line per vertex:
///
/// ```text
/// features <name>,<name>,...;
/// confs <configuration_set>;
/// parity <num_of_vertices>;
/// <index> <priority> <owner> <edge>,<edge>,...;
/// ```
///
/// Each edge is either `<to>|<configuration_set>`, or `<to>` when it is enabled for all configurations. An edge
/// `<to>|` with an empty set is never enabled. The
/// [crate documentation](crate) describes the configuration sets and gives an example.
///
/// The features are added as boolean variables to `backend` after the variables it already has. The `features`
/// header is optional: without it the length of the first entry of the `confs` header determines the number of
/// features, which are then named `f0`, `f1`, and so on. The initial vertex is vertex 0. The game is not
/// necessarily total, see [`crate::make_vpg_total`].
pub fn read_vpg<B: BddBackend, R: Read>(backend: &B, reader: R) -> Result<VariabilityParityGame<B>, MercError> {
    info!("Reading variability parity game in .vpg format...");

    let mut lines = LineIterator::new(reader);
    lines.advance();
    let mut header = lines
        .get()
        .ok_or(IOError::InvalidHeader(
            "The first line should be the features or confs header",
        ))?
        .clone();

    // Read the optional features <names> line
    let names = parse_features_header(&header)?;
    if names.is_some() {
        header = lines
            .next()
            .ok_or(IOError::InvalidHeader(
                "The features header should be followed by the confs header",
            ))?
            .clone();
    }

    // Read the confs <configurations> line
    let confs_regex = Regex::new(r#"confs\s+([-+01]*)\s*;"#).expect("Regex compilation should not fail");
    let (_, [configurations_txt]) = confs_regex
        .captures(&header)
        .ok_or(IOError::InvalidHeader("header does not match confs <configurations>;"))?
        .extract();

    // Without the features header, the first entry determines the number of features.
    let names = names.unwrap_or_else(|| {
        Features::default_names(configurations_txt.split('+').next().map_or(0, |entry| entry.len()))
    });
    let features = Features::add_to(backend, names)?;
    let functions = features
        .variables()
        .iter()
        .map(|&var| backend.var(var))
        .collect::<Result<Vec<_>, _>>()?;
    let configurations = parse_configuration_set(backend, &functions, configurations_txt)?;

    // Read the parity header
    let header_regex = Regex::new(r#"parity\s+([0-9]+)\s*;"#).expect("Regex compilation should not fail");
    let header = lines.next().ok_or(IOError::InvalidHeader(
        "The confs header should be followed by the parity header",
    ))?;

    let (_, [num_of_vertices_txt]) = header_regex
        .captures(header)
        .ok_or(IOError::InvalidHeader(
            "header does not match parity <num_of_vertices>;",
        ))?
        .extract();

    let num_of_vertices: usize = num_of_vertices_txt.parse()?;

    // Collect the data in a builder and remove duplicate edges at the end.
    let mut builder = VariabilityParityGameBuilder::with_capacity(VertexIndex::new(0), num_of_vertices);
    if num_of_vertices > 0 {
        builder.add_vertex(VertexIndex::new(num_of_vertices - 1), Player::Even, Priority::new(0));
    }

    // Print progress messages
    let progress = TimeProgress::new(
        |(amount, total): (usize, usize)| info!("Read {} vertices ({}%)...", amount, amount * 100 / total),
        1,
    );
    let mut vertex_count = 0;
    while let Some(line) = lines.next() {
        // Parse the line: <index> <priority> <owner> <outgoing_vertex>, <outgoing_vertex>, ...;
        let mut parts = line.split_whitespace();

        let index: usize = parts
            .next()
            .ok_or(IOError::InvalidLine("Expected at least <index> ...;"))?
            .parse()?;
        let vertex_priority: usize = parts
            .next()
            .ok_or(IOError::InvalidLine("Expected at least <index> <priority> ...;"))?
            .parse()?;
        let vertex_owner = Player::try_from_index(
            parts
                .next()
                .ok_or(IOError::InvalidLine(
                    "Expected at least <index> <priority> <owner> ...;",
                ))?
                .parse()?,
        )
        .ok_or(IOError::InvalidLine("owner must be 0 (even) or 1 (odd)"))?;

        let vertex = VertexIndex::new(index);
        builder.add_vertex(vertex, vertex_owner, Priority::new(vertex_priority));

        for successors in parts {
            // Parse successors (remaining parts, removing trailing semicolon)
            for successor in successors
                .trim_end_matches(';')
                .split(',')
                .filter(|s| !s.trim().is_empty())
            {
                // Each successor is `<to>` or `<to>|<configuration_set>`.
                let (index_part, configuration_part) = match successor.trim().split_once('|') {
                    Some((index, configuration)) => (index, Some(configuration)),
                    None => (successor.trim(), None),
                };
                let successor = VertexIndex::new(index_part.trim().parse()?);

                let edge_configuration = match configuration_part {
                    Some(configuration) => parse_configuration_set(backend, &functions, configuration.trim())?,
                    // No configuration specified, use true (all configurations)
                    None => backend.t(),
                };

                builder.add_edge(vertex, edge_configuration, successor);
            }
        }

        progress.print((vertex_count + 1, num_of_vertices));
        vertex_count += 1;
    }

    Ok(builder.finish(backend, configurations, features, true))
}

/// Parses the header `features <name>,<name>,...;`. Returns `None` if the line is another header.
fn parse_features_header(line: &str) -> Result<Option<Vec<String>>, IOError> {
    let Some(names) = line
        .trim()
        .strip_prefix("features")
        .filter(|names| names.starts_with(char::is_whitespace))
    else {
        return Ok(None);
    };

    let names: Vec<String> = names
        .strip_suffix(';')
        .ok_or(IOError::InvalidHeader("header does not match features <names>;"))?
        .split(',')
        .map(|name| name.trim().to_string())
        .collect();
    if !names.iter().all(|name| is_valid_feature_name(name)) {
        return Err(IOError::InvalidHeader("invalid feature name in the features header"));
    }

    Ok(Some(names))
}

/// Returns true iff the name can be read back from the features header.
fn is_valid_feature_name(name: &str) -> bool {
    !name.is_empty() && name.trim() == name && !name.contains([',', ';', '\n', '\r'])
}

/// Parses a configuration set from a string representation into a BDD function.
///
/// # Details
///
/// A configuration set is represented as a string `<entry>+<entry>+...`, which denotes the union of its
/// entries. Each entry is a sequence consisting of '-', '0', and '1', representing don't care, false, and true
/// respectively, so `-1--` represents a boolean function over 4 variables.
///
/// The variables must be defined beforehand: the first character corresponds to `variables[0]`, the second to
/// `variables[1]`, and so on. Returns an error if the length of an entry differs from that
/// of `variables`.
///
/// The empty string is the empty union, i.e., false. Without variables it is the entry of length zero, i.e., true.
pub fn parse_configuration_set<B: BddBackend>(
    backend: &B,
    variables: &[B::Bdd],
    config: &str,
) -> Result<B::Bdd, MercError> {
    backend.with_bdd_ops(|ops| -> Result<B::Bdd, MercError> {
        let mut result = ops.f();

        if config.is_empty() && !variables.is_empty() {
            return Ok(result);
        }

        for part in config.split('+') {
            if part.chars().count() != variables.len() {
                return Err(MercError::from(IOError::InvalidLine(
                    "every configuration entry should have one character per feature",
                )));
            }

            let mut conjunction = ops.t();
            for (c, var) in part.chars().zip(variables) {
                match c {
                    '1' => conjunction = ops.and(&conjunction, var)?,
                    '0' => conjunction = ops.diff(&conjunction, var)?,
                    '-' => {} // don't care
                    _ => {
                        return Err(MercError::from(IOError::InvalidHeader(
                            "Invalid character in configuration",
                        )));
                    }
                }
            }

            result = ops.or(&result, &conjunction)?;
        }

        Ok(result)
    })
}

/// Writes the given variability parity game to the given writer in the `.vpg` format of [`read_vpg`].
/// Returns an error if a feature name is empty or contains a `,` or `;`, since it cannot be read back.
/// Note that the writer is buffered internally using a `BufWriter`.
pub fn write_vpg<B: BddBackend, W: Write>(writer: &mut W, game: &VariabilityParityGame<B>) -> Result<(), MercError> {
    info!("Writing variability parity game to .vpg format...");
    let mut writer = BufWriter::new(writer);

    let names = game.features().names();
    if let Some(name) = names.iter().find(|name| !is_valid_feature_name(name)) {
        return Err(format!("The feature name \"{name}\" cannot be written to the .vpg format").into());
    }
    if !names.is_empty() {
        writeln!(writer, "features {};", names.iter().format(","))?;
    }

    writeln!(
        writer,
        "confs {};",
        FormatConfigSet::new(game.backend(), game.configuration(), game.variables())
    )?;
    writeln!(writer, "parity {};", game.num_of_vertices())?;

    let progress = TimeProgress::new(
        |(index, total): (usize, usize)| info!("Wrote {} vertices ({}%)...", index, index * 100 / total),
        1,
    );
    for v in game.iter_vertices() {
        let prio = game.priority(v);
        let owner = game.owner(v).to_index();

        write!(writer, "{} {} {} ", v.value(), prio.value(), owner)?;
        write!(
            writer,
            "{}",
            game.outgoing_edges(v).format_with(",", |edge, fmt| {
                fmt(&format_args!(
                    "{}|{}",
                    edge.to(),
                    FormatConfigSet::new(game.backend(), edge.label(), game.variables())
                ))
            })
        )?;

        writeln!(writer, ";")?;
        progress.print((v.value() + 1, game.num_of_vertices()));
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use merc_symbolic::BddBackend;

    use merc_utilities::random_test;

    use super::PG;
    use super::read_vpg;
    use super::write_vpg;
    use crate::random_variability_parity_game;
    use merc_symbolic::bdd_backend_tests;

    bdd_backend_tests!(
        test_read_vpg => check_read_vpg,
        test_random_io_vpg => check_random_io_vpg,
        test_vpg_features_header => check_vpg_features_header,
        test_vpg_invalid_input => check_vpg_invalid_input,
    );

    /// The names and number of features are kept, also without valid configurations.
    fn check_vpg_features_header<B: BddBackend>(new_bdd_backend: fn() -> B) {
        let backend = &new_bdd_backend();
        let text = "features Dollar,Euro;\nconfs ;\nparity 2;\n0 0 0 0|,1|1-;\n1 1 1 1|--;\n";

        let game = read_vpg(backend, text.as_bytes()).unwrap();
        assert_eq!(game.features().names(), ["Dollar", "Euro"]);
        assert!(backend.is_false(game.configuration()));

        let mut buffer = Vec::new();
        write_vpg(&mut buffer, &game).unwrap();
        assert_eq!(String::from_utf8(buffer).unwrap(), text);

        // Without the header the first entry determines the number of features.
        let game = read_vpg(backend, b"confs 1-+01;\nparity 1;\n0 0 0 0;\n" as &[u8]).unwrap();
        assert_eq!(game.features().names(), ["f0", "f1"]);
    }

    fn check_vpg_invalid_input<B: BddBackend>(new_bdd_backend: fn() -> B) {
        let backend = &new_bdd_backend();
        for text in [
            "features p,q;\nconfs 1;\nparity 1;\n0 0 0 0;\n",
            "features p,q;\nconfs 1-+111;\nparity 1;\n0 0 0 0;\n",
            "features p,q;\nconfs --;\nparity 1;\n0 0 0 0|1;\n",
            "features p,,q;\nconfs ---;\nparity 1;\n0 0 0 0;\n",
            "features p,q\nconfs --;\nparity 1;\n0 0 0 0;\n",
            "features p,q;\nparity 1;\n0 0 0 0;\n",
        ] {
            assert!(read_vpg(backend, text.as_bytes()).is_err(), "accepted {text}");
        }
    }

    /// Reading a written game yields the same game, also for edges that are never enabled.
    fn check_random_io_vpg<B: BddBackend>(new_bdd_backend: fn() -> B) {
        random_test(100, |rng| {
            let backend = &new_bdd_backend();
            let game = random_variability_parity_game(backend, rng, false, 10, 5, 3, 3).unwrap();

            let mut buffer = Vec::new();
            write_vpg(&mut buffer, &game).unwrap();
            let read_game = read_vpg(backend, buffer.as_slice()).unwrap();

            // The variables of the game that was read are fresh, so rename them to compare the sets.
            let variables: Vec<_> = game.variables().iter().map(|var| backend.var(*var).unwrap()).collect();
            let rename = |set: &B::Bdd| backend.substitute(set, read_game.variables(), &variables).unwrap();

            assert_eq!(read_game.features().names(), game.features().names());
            assert!(rename(read_game.configuration()) == *game.configuration());
            assert_eq!(read_game.num_of_vertices(), game.num_of_vertices());
            for vertex in game.iter_vertices() {
                assert_eq!(read_game.owner(vertex), game.owner(vertex));
                assert_eq!(read_game.priority(vertex), game.priority(vertex));

                let edges: Vec<_> = game
                    .outgoing_edges(vertex)
                    .map(|e| (e.to(), e.label().clone()))
                    .collect();
                let read_edges: Vec<_> = read_game
                    .outgoing_edges(vertex)
                    .map(|e| (e.to(), rename(e.label())))
                    .collect();
                assert_eq!(read_edges.len(), edges.len());
                assert!(edges.iter().all(|edge| read_edges.contains(edge)));
            }
        });
    }

    fn check_read_vpg<B: BddBackend>(new_bdd_backend: fn() -> B) {
        let parity_game = read_vpg(
            &new_bdd_backend(),
            include_bytes!("../../../../../examples/vpg/example.vpg") as &[u8],
        )
        .unwrap();

        assert_eq!(parity_game.num_of_vertices(), 3002);
        assert_eq!(parity_game.num_of_edges(), 4408);
    }
}
