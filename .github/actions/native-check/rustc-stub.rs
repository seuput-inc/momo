// Cargo needs a native RUSTC_WRAPPER on Windows. Keep one implementation for every
// crate split, without cmd.exe's argument limit or Git Bash path conversion.
// The full workspace build preserves feature unification (including test-support,
// serde_json/arbitrary_precision, libc/extra_traits and zeroize/derive).
use std::env;
use std::ffi::OsString;
use std::path::Path;
use std::process::Command;

fn substitute(args: &mut [OsString]) {
    let list = if args.iter().any(|arg| arg == "--test") {
        "NATIVE_UNIT_STUB_TESTS"
    } else if args.iter().enumerate().any(|(i, arg)| {
        matches!(arg.to_str(), Some("--crate-type=lib" | "--crate-type=rlib"))
            || (arg == "--crate-type"
                && matches!(
                    args.get(i + 1).and_then(|v| v.to_str()),
                    Some("lib" | "rlib")
                ))
    }) {
        "NATIVE_UNIT_STUB_LIBS"
    } else {
        return;
    };
    let Some(source) = args.iter_mut().find(|arg| {
        !arg.as_encoded_bytes().starts_with(b"-")
            && Path::new(arg).extension().is_some_and(|e| e == "rs")
    }) else {
        return;
    };
    // Cargo may pass a workspace-relative source. Canonicalize both sides so drive
    // prefixes, separators and paths through symlinks have the same spelling.
    let Ok(path) = Path::new(source).canonicalize() else {
        return;
    };
    if env::split_paths(&env::var_os(list).unwrap_or_default())
        .any(|candidate| candidate.canonicalize().is_ok_and(|p| p == path))
    {
        *source = env::var_os("NATIVE_UNIT_STUB_SOURCE")
            .filter(|s| !s.is_empty())
            .expect("NATIVE_UNIT_STUB_SOURCE is not set");
    }
}

// The 7 GiB Mac runner reported 6.36M page compressions in 52381772968
// against 2.75M in 52174193361. Avoid tracking incremental queries for
// the largest test executables while retaining them for their libraries.
fn configure_test_codegen(args: &mut Vec<OsString>) {
    if env::var_os("NATIVE_MAC_TEST_BUILD").as_deref() != Some("1".as_ref())
        || !args.iter().any(|arg| arg == "--test")
        || !args.windows(2).any(|pair| {
            pair[0] == "--crate-name"
                && matches!(pair[1].to_str(), Some("momo_agentctl" | "momo_core"))
        })
    {
        return;
    }
    if let Some(i) = args
        .windows(2)
        .position(|pair| pair[0] == "-C" && pair[1].as_encoded_bytes().starts_with(b"incremental="))
    {
        args.drain(i..i + 2);
    }
}

fn main() {
    let mut args = env::args_os().skip(1);
    let mut rustc = Command::new(args.next().expect("missing rustc"));
    let mut args: Vec<_> = args.collect();
    substitute(&mut args);
    configure_test_codegen(&mut args);
    rustc.args(args);
    #[cfg(unix)]
    {
        // Pass Cargo's jobserver descriptors and rustc's exit status through exec.
        use std::os::unix::process::CommandExt;
        panic!("could not exec rustc: {}", rustc.exec());
    }
    #[cfg(windows)]
    std::process::exit(
        rustc
            .status()
            .expect("could not run rustc")
            .code()
            .unwrap_or(1),
    );
}
