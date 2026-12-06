use std::env;
use std::error::Error;
use std::path::Path;

use duct::Expression;
pub(crate) use duct::cmd;

/// Adds an explicit `--target <host triple>` so that `-Zbuild-std` has a concrete target.
///
/// The triple is derived from the host architecture and OS rather than hardcoded, so the
/// sanitizers also work on aarch64 hosts (e.g. Apple Silicon).
fn add_target_flag(arguments: &mut Vec<String>) {
    let arch = if cfg!(target_arch = "aarch64") {
        "aarch64"
    } else {
        "x86_64"
    };

    let triple = if cfg!(target_os = "linux") {
        Some(format!("{arch}-unknown-linux-gnu"))
    } else if cfg!(target_os = "macos") {
        Some(format!("{arch}-apple-darwin"))
    } else {
        None
    };

    if let Some(triple) = triple {
        arguments.push("--target".to_string());
        arguments.push(triple);
    }
}

/// Compiles the C and C++ dependencies, such as Sylvan and mCRL2, with clang unless `CC` and `CXX` are set.
///
/// The sanitizer runtime is the one of rustc, which is LLVM's, so the instrumentation of the C and C++ code must
/// match it. Lace, the scheduler of Sylvan, also only marks its intentionally racy functions for ThreadSanitizer when
/// it is compiled with clang.
fn with_clang(expression: Expression) -> Expression {
    let mut expression = expression;
    if env::var_os("CC").is_none() {
        expression = expression.env("CC", "clang");
    }
    if env::var_os("CXX").is_none() {
        expression = expression.env("CXX", "clang++");
    }
    expression
}

/// Runs the given cargo command under AddressSanitizer and LeakSanitizer to detect memory
/// issues in unsafe code.
///
/// Requires the nightly toolchain and only works on Linux and macOS.
pub(crate) fn address_sanitizer(mut arguments: Vec<String>) -> Result<(), Box<dyn Error>> {
    arguments.push("-Zbuild-std".to_string());

    add_target_flag(&mut arguments);

    let leak_sanitizer_suppress = Path::new(env!("CARGO_MANIFEST_DIR")).join("data/leak_sanitizer.suppress");

    with_clang(cmd("cargo", arguments))
        .env(
            "LSAN_OPTIONS",
            format!("suppressions={}", leak_sanitizer_suppress.to_string_lossy()),
        )
        .env("RUSTFLAGS", "-Zsanitizer=address,leak")
        .env("RUSTDOCFLAGS", "-Zsanitizer=address,leak")
        .env("CFLAGS", "-fsanitize=address,leak")
        .env("CXXFLAGS", "-fsanitize=address,leak")
        .run()?;
    println!("ok.");

    Ok(())
}

/// Runs the given cargo command under ThreadSanitizer to detect data race conditions.
///
/// Requires the nightly toolchain and only works on Linux and macOS.
pub(crate) fn thread_sanitizer(mut arguments: Vec<String>) -> Result<(), Box<dyn Error>> {
    arguments.push("-Zbuild-std".to_string());

    add_target_flag(&mut arguments);

    let thread_sanitizer_suppress = Path::new(env!("CARGO_MANIFEST_DIR")).join("data/thread_sanitizer.suppress");

    with_clang(cmd("cargo", arguments))
        .env(
            "TSAN_OPTIONS",
            format!("suppressions={}", thread_sanitizer_suppress.to_string_lossy()),
        )
        .env("RUSTFLAGS", "-Zsanitizer=thread")
        .env("RUSTDOCFLAGS", "-Zsanitizer=thread")
        .env("CFLAGS", "-fsanitize=thread")
        .env("CXXFLAGS", "-fsanitize=thread")
        .run()?;
    println!("ok.");

    Ok(())
}

/// Runs the given cargo command with UndefinedBehaviorSanitizer enabled for the C and C++ code, such as Sylvan and
/// mCRL2, and aborts on the first report.
///
/// rustc has no UndefinedBehaviorSanitizer: the Rust code is checked by the debug assertions of the standard
/// library on unsafe preconditions, which are enabled in the test profile, and by miri. Links with clang, which adds
/// the runtime. Requires clang and only works on Linux and macOS, but not the nightly toolchain.
pub(crate) fn undefined_sanitizer(mut arguments: Vec<String>) -> Result<(), Box<dyn Error>> {
    // An explicit target keeps the sanitizer flags away from the build scripts and procedural macros, which are
    // built for the host, and separates the instrumented build from the normal one.
    add_target_flag(&mut arguments);

    let flags = "-fsanitize=undefined -fno-sanitize-recover=undefined -fno-omit-frame-pointer";
    // The dynamic type check (`vptr`) needs the C++ part of the runtime, which needs the C++ standard library, and the
    // C-only crates such as Sylvan do not link that.
    let cxx_flags = format!("{flags} -fno-sanitize=vptr");
    let link_flags = "-Clinker=clang -Clink-arg=-fsanitize=undefined";

    with_clang(cmd("cargo", arguments))
        .env("UBSAN_OPTIONS", "print_stacktrace=1:halt_on_error=1")
        .env("RUSTFLAGS", link_flags)
        .env("RUSTDOCFLAGS", link_flags)
        .env("CFLAGS", flags)
        .env("CXXFLAGS", cxx_flags)
        .run()?;
    println!("ok.");

    Ok(())
}
