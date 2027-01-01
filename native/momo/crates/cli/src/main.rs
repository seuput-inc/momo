//! `momo`: drives a running Momo from a terminal, a script or another agent CLI, the way Momo's own agents
//! use the `momo_*` host tools.

mod args;
// Claude's local PreToolUse callback shares the native tool loop's exact target checks.
// Keeping this small CLI independent of the agent runtime also keeps provider SDKs out of it.
#[path = "../../agent/src/agent/bot_guard.rs"]
mod bot_guard;
mod conn;
mod discovery;
#[cfg(test)]
mod e2e_tests;
mod endpoint;
mod input;
mod json;
mod number;
mod protocol;
mod run;
#[path = "../../agent/src/agent/shell_commands.rs"]
mod shell_commands;
#[cfg(test)]
mod skill_files;
mod skills;
mod sys;
mod worktrees;

use std::collections::HashMap;
use std::io::{self, Write};

fn main() {
    let mut argv: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    // `momo -- sessions` ran `sessions` while Bun ran the CLI (it took the `--` for itself).
    if argv.first().is_some_and(|arg| arg == "--") {
        argv.remove(0);
    }
    if argv.as_slice() == ["bot-write-hook"] {
        let request = serde_json::from_reader::<_, serde_json::Value>(io::stdin().lock());
        let allowed = std::env::var_os("MOMO_BOT_WRITE_ROOT")
            .zip(request.ok())
            .is_some_and(|(root, req)| {
                let Some(tool) = req["tool_name"].as_str() else {
                    return false;
                };
                let root = std::path::Path::new(&root);
                let mut input = req["tool_input"].clone();
                for key in ["file_path", "notebook_path"] {
                    if let Some(relative) = input[key]
                        .as_str()
                        .filter(|s| std::path::Path::new(s).is_relative())
                    {
                        let Some(cwd) = req["cwd"].as_str() else {
                            return false;
                        };
                        if relative.starts_with('~') {
                            return false;
                        }
                        input[key] = serde_json::json!(std::path::Path::new(cwd).join(relative));
                    }
                }
                let Some(cwd) = req["cwd"].as_str() else {
                    return false;
                };
                !bot_guard::refuses(root, std::path::Path::new(cwd), tool, &input)
            });
        if !allowed {
            eprintln!("{}", bot_guard::policy().refusal);
            std::process::exit(2);
        }
        return;
    }
    if let Some(code) = momo_checks::cli::dispatch(&argv) {
        std::process::exit(code);
    }
    if argv.first().is_some_and(|arg| arg == "package-layout") {
        let [_, root] = argv.as_slice() else {
            eprintln!("usage: momo package-layout <app-folder>");
            std::process::exit(2);
        };
        let layout = momo_package_probe::layout::Layout::resolve(std::path::Path::new(root));
        let report = serde_json::json!({
            "resources": layout.resources,
            "executable": layout.executable,
        });
        if writeln!(io::stdout().lock(), "{report}").is_err() {
            std::process::exit(1);
        }
        return;
    }
    let env: HashMap<String, String> = std::env::vars_os()
        .map(|(k, v)| {
            (
                if cfg!(windows) {
                    k.to_string_lossy().to_ascii_uppercase()
                } else {
                    k.to_string_lossy().into_owned()
                },
                v.to_string_lossy().into_owned(),
            )
        })
        .collect();
    let platform = if cfg!(windows) {
        "win32"
    } else if cfg!(target_os = "macos") {
        "darwin"
    } else {
        "linux"
    };
    let cwd = std::env::current_dir()
        .map(|dir| dir.display().to_string())
        .unwrap_or_default();
    let (mut stdout, mut stderr, mut stdin) = (io::stdout().lock(), io::stderr(), io::stdin());
    let home = sys::home(&env);
    let code = run::run(
        &argv,
        &mut run::Io {
            stdout: &mut stdout,
            stderr: &mut stderr,
            stdin: &mut stdin,
            env,
            platform,
            home,
            cwd,
            uid: sys::uid(),
            exit_on_interrupt: true,
            app_probe_deadline: run::APP_PROBE_DEADLINE,
        },
    );
    let _ = stdout.flush();
    std::process::exit(code);
}
