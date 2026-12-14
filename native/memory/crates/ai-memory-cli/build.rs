//! Momo: the macOS release `ai-memory` executable exports `_main` alone.
//!
//! ld64 puts every global symbol of an executable into its export trie (thousands here: the C of the bundled SQLite,
//! libgit2 and the rest), and stripping keeps the trie's bytes. Nothing looks a symbol of this executable up by name:
//! dyld starts it through `LC_MAIN`. Only the `ai-memory` binary of a release build for a macOS target gets the
//! option, never the library, a test build or another target (MSVC's `link.exe` would only warn on a `-Wl,` option).

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let macos = std::env::var("CARGO_CFG_TARGET_OS").is_ok_and(|os| os == "macos");
    let release = std::env::var("PROFILE").is_ok_and(|profile| profile == "release");
    if macos && release {
        println!("cargo:rustc-link-arg-bin=ai-memory=-Wl,-exported_symbol,_main");
    }
}
