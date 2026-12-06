use std::env;
use std::error::Error;

use duct::Expression;
pub(crate) use duct::cmd;

fn add_target_flag(arguments: &mut Vec<String>) {
    // Derive the architecture from the host so the sanitizer build targets the
    // machine it runs on (e.g. aarch64 on Apple Silicon, not hardcoded x86_64).
    let arch = if cfg!(target_arch = "aarch64") {
        "aarch64"
    } else {
        "x86_64"
    };

    #[cfg(target_os = "linux")]
    {
        arguments.push("--target".to_string());
        arguments.push(format!("{arch}-unknown-linux-gnu"));
    }

    #[cfg(target_os = "macos")]
    {
        arguments.push("--target".to_string());
        arguments.push(format!("{arch}-apple-darwin"));
    }

    // On other hosts no explicit target is added; silence the unused warning.
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    let _ = (arch, &arguments);
}

/// Compiles the C and C++ code, such as mCRL2 and Sylvan, with clang unless `CC` and `CXX` are set.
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

///
/// Run the tests with the address sanitizer enabled to detect memory issues in unsafe code.
///
/// This only works under Linux and MacOS currently and requires the nightly toolchain.
///
pub(crate) fn address_sanitizer(mut arguments: Vec<String>) -> Result<(), Box<dyn Error>> {
    arguments.push("-Zbuild-std".to_string());

    add_target_flag(&mut arguments);

    with_clang(cmd("cargo", arguments))
        .env("RUSTFLAGS", "-Zsanitizer=address,leak")
        .env("RUSTDOCFLAGS", "-Zsanitizer=address,leak")
        .env("CFLAGS", "-fsanitize=address,leak")
        .env("CXXFLAGS", "-fsanitize=address,leak")
        .run()?;
    println!("ok.");

    Ok(())
}

///
/// Run the tests with the thread sanitizer enabled to detect data race conditions.
///
/// This only works under Linux and MacOS currently and requires the nightly toolchain.
///
pub(crate) fn thread_sanitizer(mut arguments: Vec<String>) -> Result<(), Box<dyn Error>> {
    arguments.push("-Zbuild-std".to_string());

    add_target_flag(&mut arguments);

    with_clang(cmd("cargo", arguments))
        .env("RUSTFLAGS", "-Zsanitizer=thread")
        .env("RUSTDOCFLAGS", "-Zsanitizer=thread")
        .env("CFLAGS", "-fsanitize=thread")
        .env("CXXFLAGS", "-fsanitize=thread")
        .run()?;
    println!("ok.");

    Ok(())
}

/// Runs the given cargo command with UndefinedBehaviorSanitizer enabled for the C and C++ code, such as mCRL2 and
/// Sylvan, and aborts on the first report.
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
