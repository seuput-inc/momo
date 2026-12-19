//! Large successful command results. Each live adapter owns its own set of open,
//! unnamed files. No file path, session selector or command execution crosses this API.
use crate::agent::{ApprovalMode, BackendId, ProviderCliKind, SessionSpec, ToolSchema};
use crate::relock::Relock;
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    fs::File,
    io::{Read, Seek, Write},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::time::Instant;

pub const TOOL: &str = "momo_output";
pub const PREFIX: &str = "momo-output://";
const MIN_BYTES: usize = 4096;
const MAX_BYTES: usize = 512 * 1024;
const MAX_FILES: usize = 16;
const TTL: Duration = Duration::from_secs(3600);

pub fn enabled(spec: &SessionSpec) -> bool {
    !spec.bot_coordinator
        && matches!(
            (spec.backend, spec.approval_mode),
            (
                Some(BackendId::ProviderCli(ProviderCliKind::Codex)),
                ApprovalMode::FullAccess | ApprovalMode::AutoApprove
            ) | (
                Some(BackendId::ProviderCli(ProviderCliKind::ClaudeCode)),
                ApprovalMode::FullAccess
            )
        )
        && super::lease::mcp_cli(spec).is_some()
}

pub fn schema() -> ToolSchema {
    ToolSchema {
        name: TOOL.into(),
        description: "Read stored command output or shorten a successful Codex code-mode result.\nFor test/build/diff/log only, pass command and the completed exec_command result directly in JS. Print result with output replaced by returned text. Keep original on error or empty text. Never paste output into a prompt. To read, send id and optional 1-based start_line and end_line.".into(),
        input_schema: json!({"type":"object","properties":{
            "command":{"type":"string"},"result":{"type":"object","properties":{
                "exit_code":{"type":"integer"},"output":{"type":"string"}
            },"required":["exit_code","output"]},
            "id":{"type":"string"},"start_line":{"type":"integer","minimum":1},"end_line":{"type":"integer","minimum":1}
        },"additionalProperties":false}),
    }
}

fn eligible(command: &str, text: &str) -> bool {
    if !(MIN_BYTES..=MAX_BYTES).contains(&text.len())
        || text.contains('\0')
        || text.contains("tokens truncated")
        || text.contains("truncated at ")
    {
        return false;
    }
    // Recognize the usual worktree/build invocations without interpreting
    // pipelines, substitutions or arbitrary sequences as a single command.
    use super::shell_commands::plain_words;
    let command = command.trim_end();
    let command = command.strip_suffix("2>&1").unwrap_or(command);
    let command = match command.split_once("&&") {
        Some((cd, rest)) if plain_words(cd).is_some_and(|w| w.len() == 2 && w[0] == "cd") => rest,
        _ => command,
    };
    let Some(words) = plain_words(command) else {
        return false;
    };
    let mut words = words.iter().map(String::as_str);
    match (words.next(), words.next()) {
        (Some("git"), sub) => {
            let sub = if sub == Some("-C") { words.nth(1) } else { sub };
            sub == Some("diff") || (sub == Some("log") && !words.any(|w| w.starts_with("-L")))
        }
        (
            Some("cargo" | "go" | "bun" | "npm" | "yarn" | "pnpm" | "dotnet"),
            Some("build" | "test" | "check" | "clippy"),
        ) => true,
        (Some("bun" | "npm" | "yarn" | "pnpm"), Some("run")) => matches!(
            words.next(),
            Some("build" | "test" | "check" | "check:types")
        ),
        (Some("pytest" | "vitest" | "diff"), _) | (Some("cmake"), Some("--build")) => true,
        _ => false,
    }
}

struct Saved {
    id: String,
    digest: String,
    file: File,
    expires: Instant,
}

#[derive(Default, Clone)]
pub struct Archive(Arc<Mutex<VecDeque<Saved>>>);

impl Archive {
    pub async fn call(&self, args: &Value) -> Option<String> {
        if let Some(id) = args.get("id") {
            return self.read(id.as_str()?, args).await;
        }
        let result = &args["result"];
        if result["exit_code"].as_i64()? != 0 || !result["session_id"].is_null() {
            return None;
        }
        self.shorten(args["command"].as_str()?, result["output"].as_str()?, false)
            .await
    }

    pub async fn shorten(&self, command: &str, output: &str, direct: bool) -> Option<String> {
        if !eligible(command, output) {
            return None;
        }
        let archive = self.clone();
        let output = output.to_owned();
        tokio::task::spawn_blocking(move || archive.save(&output, direct, tempfile::tempfile))
            .await
            .ok()?
    }

    fn save(
        &self,
        output: &str,
        direct: bool,
        open: impl FnOnce() -> std::io::Result<File>,
    ) -> Option<String> {
        let digest = crate::sha256_hex(output.as_bytes());
        let mut files = self.0.relock();
        files.retain(|s| s.expires > Instant::now());
        let count = output.lines().count();
        let instruction = |id: &str| {
            let read = if direct {
                format!("read_file path={PREFIX}{id}")
            } else {
                format!("{TOOL} id={id}")
            };
            format!("[exit_code: 0, {count} lines. {read} (start_line, end_line)]")
        };
        if let Some(old) = files.iter().find(|s| s.digest == digest) {
            return Some(format!("Same output as before. {}", instruction(&old.id)));
        }
        let mut random = [0u8; 12];
        crate::sys::random(&mut random).ok()?;
        let id = crate::hex(&random);
        let lines =
            crate::redact::secret_lines(&output.split('\n').map(str::to_owned).collect::<Vec<_>>());
        let mut excerpt = instruction(&id);
        let mut gap = false;
        for (index, line) in lines.iter().take(count).enumerate() {
            if index < 6 || index + 8 >= count || diagnostic(line) {
                if gap {
                    excerpt.push_str("\n…");
                }
                gap = false;
                excerpt.push('\n');
                excerpt.push_str(line);
            } else {
                gap = true;
            }
        }
        if excerpt.len() >= output.len() || excerpt.len() > 8192 {
            return None;
        }
        let body = lines.join("\n");
        if body.len() > MAX_BYTES {
            return None;
        }
        let mut file = open().ok()?;
        file.write_all(body.as_bytes()).ok()?;
        file.flush().ok()?;
        file.rewind().ok()?;
        // Only publish an id after the complete, masked copy is readable.
        let mut check = String::new();
        file.read_to_string(&mut check).ok()?;
        if check != body {
            return None;
        }
        let expires = Instant::now() + TTL;
        if files.is_empty() {
            let weak = Arc::downgrade(&self.0);
            tokio::spawn(async move {
                let mut next = expires;
                loop {
                    tokio::time::sleep_until(next).await;
                    let Some(archive) = weak.upgrade() else { break };
                    let mut files = archive.relock();
                    files.retain(|s| s.expires > Instant::now());
                    let Some(oldest) = files.front() else { break };
                    next = oldest.expires;
                }
            });
        }
        if files.len() == MAX_FILES {
            files.pop_front();
        }
        files.push_back(Saved {
            id,
            digest,
            file,
            expires,
        });
        Some(excerpt)
    }

    pub async fn read(&self, id: &str, args: &Value) -> Option<String> {
        let args = args.clone();
        let archive = self.clone();
        let id = id.to_owned();
        tokio::task::spawn_blocking(move || {
            let mut files = archive.0.relock();
            let saved = files
                .iter_mut()
                .find(|s| s.id == id && s.expires > Instant::now())?;
            saved.file.rewind().ok()?;
            let result =
                super::tools::local_executor::read_lines(&saved.file, &id, &args, MAX_BYTES);
            (!result.is_error).then_some(result.output)
        })
        .await
        .ok()?
    }
}

fn diagnostic(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    [
        "error",
        "fail",
        "panic",
        "fatal",
        "exception",
        "assertion",
        "traceback",
        "오류",
        "실패",
    ]
    .iter()
    .any(|word| lower.contains(word))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn logs_build_diagnostics_diff_utf8_repeat_and_private_reread() {
        let archive = Archive::default();
        for (command, row, middle) in [
            (
                "cargo test",
                "test little_check ... ok",
                "test halfway FAILED",
            ),
            (
                "cd native/momo && bun run build 2>&1",
                "compiling component",
                "error[E001]: 중간에만 있는 오류 🐾",
            ),
            (
                "git -C repo diff -- src",
                "+한국어와 🐈 multiline diff",
                "-removed",
            ),
        ] {
            let raw = format!(
                "head\n{}{}\n{}tail\n",
                format!("{row}\n").repeat(400),
                middle,
                format!("{row}\n").repeat(400)
            );
            let args = json!({"command":command,"result":{"output":raw,"exit_code":0}});
            let short = archive.call(&args).await.unwrap();
            assert!(short.contains("803 lines"));
            assert!(short.contains("head") && short.contains("tail"));
            if diagnostic(middle) {
                assert!(short.contains(middle));
            }
            let id = archive.0.relock().back().unwrap().id.clone();
            assert!(short.contains(&id));
            let again = archive.call(&args).await.unwrap();
            assert!(again.contains("Same output") && again.contains(&id));
            eprintln!(
                "{command}: {} -> {} -> {} bytes",
                raw.len(),
                short.len(),
                again.len()
            );
            assert!(again.len() < short.len() && short.len() < raw.len() / 10);
            assert_eq!(archive.call(&json!({"id":id})).await.unwrap(), raw);
            let range = json!({"id":id, "start_line":402, "end_line":402});
            assert_eq!(archive.call(&range).await.unwrap(), format!("{middle}\n"));
            assert!(Archive::default().call(&range).await.is_none());
        }
    }

    #[tokio::test]
    async fn failures_small_results_ranges_and_partial_output_are_never_replaced() {
        let raw = format!(
            "{}a diagnostic without any keyword\n{}",
            "line\n".repeat(500),
            "end\n".repeat(500)
        );
        let archive = Archive::default();
        for (command, result) in [
            ("cargo build", json!({"output":raw,"exit_code":17})),
            (
                "cargo build",
                json!({"output":raw,"session_id":72,"exit_code":0}),
            ),
            ("cargo build", json!({"output":"small","exit_code":0})),
            ("cargo build", json!({"output":raw})),
            (
                "cargo build",
                json!({"output":format!("{raw}... tokens truncated ..."),"exit_code":0}),
            ),
            ("sed -n '3,35p' sample", json!({"output":raw,"exit_code":0})),
            (
                "git diff | head -n 200",
                json!({"output":raw,"exit_code":0}),
            ),
            (
                "cargo test && cat file",
                json!({"output":raw,"exit_code":0}),
            ),
            (
                "git diff",
                json!({"output":"error: broken\n".repeat(1000),"exit_code":0}),
            ),
        ] {
            assert!(
                archive
                    .call(&json!({"command":command,"result":result}))
                    .await
                    .is_none()
            );
        }
        assert!(archive.0.relock().is_empty());
        let fallback = archive
            .save(&raw, false, || {
                Err(std::io::ErrorKind::PermissionDenied.into())
            })
            .unwrap_or_else(|| raw.clone());
        assert_eq!(fallback, raw);
        assert!(archive.0.relock().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn redacted_files_expire_and_are_count_bounded() {
        let archive = Archive::default();
        let mut keys = Vec::new();
        for i in 0..=MAX_FILES {
            let raw = format!(
                "password=fake-secret-{}\n-----BEGIN PRIVATE KEY-----\nexample body\n-----END PRIVATE KEY-----\n{}",
                i,
                "line\n".repeat(900)
            );
            let short = archive.shorten("git log", &raw, false).await.unwrap();
            assert!(!short.contains("fake-secret") && !short.contains("example body"));
            let id = archive.0.relock().back().unwrap().id.clone();
            let stored = archive.read(&id, &Value::Null).await.unwrap();
            assert!(!stored.contains("fake-secret") && !stored.contains("example body"));
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                let meta = archive.0.relock().back().unwrap().file.metadata().unwrap();
                assert_eq!(meta.nlink(), 0);
                assert_eq!(meta.mode() & 0o077, 0);
            }
            keys.push(id);
        }
        assert_eq!(archive.0.relock().len(), MAX_FILES);
        assert!(archive.read(&keys[0], &Value::Null).await.is_none());
        tokio::time::advance(TTL + Duration::from_secs(1)).await;
        tokio::task::yield_now().await;
        assert!(archive.read(&keys[MAX_FILES], &Value::Null).await.is_none());
        assert!(archive.0.relock().is_empty());
    }
}
