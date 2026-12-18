//! The `momo-core` binary: serves the core's methods over stdio until its stdin closes, then exits 0. Only frames go
//! to stdout; diagnostics go to stderr as plain lines, a panic or a slow hub job as one structured line each
//! (`momo_base::stderr_event`), which the shell logs (`tauri-shell/src/core_stderr.rs`). The processes it starts end
//! with it: on Windows through the job object it joins first; on POSIX its owner kills its process group once it is
//! gone. Its stdio is its owner's (`owner.rs`) when `MOMO_STDIO_OWNER` is set; main then speaks over its own
//! connection (`clients.rs`). Run by ssh as its askpass helper instead (`ssh/askpass.rs`), it asks the core that
//! started that ssh and prints the answer. Run with `--supervise` (`supervise.rs`), it holds one command for main and
//! ends its tree when main's pipe closes; with `--own`, it is the owner of the cores its parent asks for over its
//! stdio (`owner.rs`, where no shell is).

use std::process::ExitCode;

fn main() -> ExitCode {
    // On Windows a remote sign-in's CLI uses this executable as its inert BROWSER (`accounts::store::cli_login_launch`).
    #[cfg(windows)]
    if momo_core::accounts::store::is_inert_browser_call(
        std::env::var_os(momo_core::accounts::store::INERT_BROWSER_ENV).as_deref(),
        &std::env::args_os().skip(1).collect::<Vec<_>>(),
    ) {
        return ExitCode::SUCCESS;
    }
    // Main starts this binary beside every supervised command; it joins no job of its own, because a command's
    // descendant may be meant to outlive it.
    if std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == "--supervise")
    {
        // A Windows installer (including winget) needs the supervisor's output, but no stray
        // pipe from the spawning app or test runner. Discard those before starting its tree.
        #[cfg(windows)]
        if let Err(error) = momo_core::close_inherited_handles() {
            eprintln!("momo-core --supervise: inherited handles stay open: {error}");
        }
        std::process::exit(momo_core::supervise::run());
    }
    // The owner joins no job: the cores it starts must not die with it, but end with their stdin's end.
    if std::env::args_os().nth(1).is_some_and(|arg| arg == "--own") {
        // Another child's pipe or file main's thread was spawning when its worker spawned this one, which would keep
        // that child's output open for as long as main runs; then this one's own stdio, which no core needs. Only the
        // control of `tests/own_stdio.rs` (`keep-inherited`) keeps them.
        #[cfg(windows)]
        if std::env::args_os()
            .nth(2)
            .is_none_or(|arg| arg != "keep-inherited")
        {
            if let Err(error) = momo_core::close_inherited_handles() {
                eprintln!("momo-core --own: inherited handles stay open: {error}");
            }
            momo_core::stdio_not_inherited();
        }
        std::process::exit(momo_core::owner::serve_stdio());
    }
    // An ssh the core started runs this binary as its `SSH_ASKPASS` helper.
    if let Some(code) = momo_core::ssh::askpass_helper() {
        return ExitCode::from(code);
    }
    #[cfg(windows)]
    momo_core::ensure_console();
    #[cfg(windows)]
    if let Err(error) = momo_core::end_children_with_this_process() {
        eprintln!("momo-core: no job object, so a git it starts may outlive it: {error}");
    }
    let mut args = std::env::args_os().skip(1);
    let mcp_hub = args.next().is_some_and(|arg| arg == "--mcp-hub");
    if mcp_hub && args.next().is_some() {
        eprintln!("--mcp-hub takes no arguments");
        return ExitCode::FAILURE;
    }
    // A panic on any of the core's threads is one structured stderr line (thread, location, message, backtrace) that
    // its owner logs as `core.panic` (`stderr_event.rs`). The MCP hub's stderr is omp's, which reads plain text.
    if !mcp_hub {
        momo_base::stderr_event::install_panic_hook();
    }
    let mut builder = if mcp_hub {
        tokio::runtime::Builder::new_current_thread()
    } else {
        tokio::runtime::Builder::new_multi_thread()
    };
    let runtime = match builder.enable_all().build() {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("momo-core: cannot start its runtime: {error}");
            return ExitCode::FAILURE;
        }
    };
    if mcp_hub {
        return match runtime.block_on(momo_core::mcp_hub::run()) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("mcp-hub: {error}");
                if error.kind() == std::io::ErrorKind::InvalidInput {
                    ExitCode::from(2)
                } else {
                    ExitCode::FAILURE
                }
            }
        };
    }
    // The owner's stdio carries none of main's work: the process-wide sinks report on main's own connection, and the
    // pages' pushes go to the owner.
    let stdio = if std::env::var_os("MOMO_STDIO_OWNER").is_some() {
        momo_core::server::Peer::Owner
    } else {
        momo_core::server::Peer::Main
    };
    // The accounts profile main names (`MOMO_USER_DATA`) is known before the first request: a tab main opens in a core
    // that just replaced an ended one starts only for a registered account, and the shell's `ipc.start` (which names
    // the same folder) may come after that tab's start.
    if let Some(dir) = std::env::var_os("MOMO_USER_DATA").filter(|dir| !dir.is_empty()) {
        let dir = std::path::Path::new(&dir);
        momo_core::agent::ipc::configure_profile_dir(dir);
        momo_core::accounts::configure_profile_dir(dir);
        momo_core::agent::cli_manager::configure_profile_dir(dir);
    }
    let served = runtime.block_on(async {
        // Main's synchronous calls (the pool, turn resume) come over their own connection.
        momo_core::hub::listen_from_env();
        // More clients of the methods stdio serves, when the core's owner names where (`clients.rs`).
        momo_core::clients::listen_from_env();
        let served = momo_core::serve_as(
            tokio::io::stdin(),
            tokio::io::stdout(),
            momo_core::registry(),
            stdio,
        )
        .await;
        momo_core::clients::wind_down().await;
        momo_core::agent::backends::detect::terminate_all_cli_process_groups();
        // A device screen's helpers (adb, scrcpy's server) and their forwards end before the core does.
        momo_core::emulator::stop_all_streams().await;
        served
    });
    // Session labels, preferences and device counts changed before stdin closed reach disk before the process ends
    // (main kills it after 5 s).
    momo_core::sessions::kinds::flush();
    if let Err(error) = momo_core::usage::book::flush() {
        eprintln!("momo-core: usage save failed: {}", error.message);
    }
    momo_core::prefs::flush(std::time::Duration::from_secs(4));
    momo_core::remote::store::flush();
    match served {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("momo-core: {error}");
            ExitCode::FAILURE
        }
    }
}
