//! Helpers for the build scripts of the merc tools.
//!
//! Every tool lists `merc_tools` as a build-dependency and calls [`embed_icon`] (or
//! [`embed_icon_from`]) from its `build.rs`. This must happen in the build script of the binary
//! package itself, because the Windows resources are linked through `cargo:rustc-link-arg`, which
//! only applies to the targets of the package whose build script emits it.

use std::env;
use std::path::Path;

/// When set, failing to embed the Windows resources is an error instead of a warning.
const REQUIRE_RESOURCES_VAR: &str = "MERC_REQUIRE_RESOURCES";
/// When set, the Windows resources are not embedded at all.
const SKIP_RESOURCES_VAR: &str = "MERC_SKIP_RESOURCES";

/// The multi-size merc icon, shared by all command line tools.
pub const MERC_ICON: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/data/merc.ico");

/// The multi-size icon of `merc-ltsgraph`.
pub const LTSGRAPH_ICON: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/data/merc_ltsgraph.ico");

/// Embeds the merc icon and version information into the executable when targeting Windows.
pub fn embed_icon() {
    embed_icon_from(MERC_ICON);
}

/// Embeds the given `.ico` file and version information into the executable when targeting
/// Windows. Does nothing for other targets.
pub fn embed_icon_from(icon: &str) {
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    println!("cargo:rerun-if-env-changed={REQUIRE_RESOURCES_VAR}");
    println!("cargo:rerun-if-env-changed={SKIP_RESOURCES_VAR}");
    if env::var_os(SKIP_RESOURCES_VAR).is_some() {
        return;
    }

    assert!(Path::new(icon).exists(), "The icon {icon} must exist");
    if let Err(err) = compile_windows_resources(icon) {
        if env::var_os(REQUIRE_RESOURCES_VAR).is_some() {
            panic!("Failed to embed the Windows resources: {err}");
        }
        println!("cargo:warning=No icon embedded in the executable: {err}");
    }
}

#[cfg(windows)]
fn compile_windows_resources(icon: &str) -> Result<(), String> {
    use winresource::VersionInfo;

    println!("cargo:rerun-if-changed={icon}");

    // All tools share the version of `merc_tools`, as shown by `--version`, instead of the version
    // of their own package. FileDescription and OriginalFilename default to the binary package.
    const VERSION: &str = env!("CARGO_PKG_VERSION");
    let numeric_version = |part: &str| part.parse::<u64>().unwrap_or(0);
    let version = (numeric_version(env!("CARGO_PKG_VERSION_MAJOR")) << 48)
        | (numeric_version(env!("CARGO_PKG_VERSION_MINOR")) << 32)
        | (numeric_version(env!("CARGO_PKG_VERSION_PATCH")) << 16);

    let mut resource = winresource::WindowsResource::new();
    resource
        .set_icon(icon)
        .set("CompanyName", "MERCorg")
        .set("ProductName", "merc")
        .set("FileVersion", VERSION)
        .set("ProductVersion", VERSION)
        .set_version_info(VersionInfo::FILEVERSION, version)
        .set_version_info(VersionInfo::PRODUCTVERSION, version)
        .set(
            "LegalCopyright",
            "Distributed under the Boost Software License, Version 1.0",
        );
    resource.compile().map_err(|err| err.to_string())
}

#[cfg(not(windows))]
fn compile_windows_resources(_icon: &str) -> Result<(), String> {
    Err("cross-compiling Windows resources from a non-Windows host is not supported".to_string())
}
