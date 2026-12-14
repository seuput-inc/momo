//! The link arguments of a release executable, shared by the build scripts of `momo-core` (`build.rs`) and the `momo`
//! CLI (`crates/cli/build.rs`).
//!
//! `scripts/build-native.ts` sets `MOMO_BIN_LINK_ARGS` for its release build (`releaseLinkEnv` in
//! `scripts/mac-strip.ts`, macOS only). They go to the package's own binaries alone (`rustc-link-arg-bins`): never to
//! its library, a proc macro or a build script, and never to a test build, which does not set the variable. A target
//! other than macOS gets none of them even when the variable is set, so `-Wl,…` never reaches MSVC's `link.exe`.

pub fn forward() {
    println!("cargo:rerun-if-env-changed=MOMO_BIN_LINK_ARGS");
    if std::env::var("CARGO_CFG_TARGET_OS").is_ok_and(|os| os == "macos") {
        for arg in std::env::var("MOMO_BIN_LINK_ARGS")
            .unwrap_or_default()
            .split_whitespace()
        {
            println!("cargo:rustc-link-arg-bins={arg}");
        }
    }
}
