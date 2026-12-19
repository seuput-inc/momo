//! Large successful command results. Each live adapter owns its own set of open,
//! unnamed files. No file path, session selector or command execution crosses this API.
use crate::agent::{ApprovalMode, BackendId, ProviderCliKind, SessionSpec, ToolSchema};
use crate::relock::Relock;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, VecDeque},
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
const MAX_EXCERPT: usize = 8192;
const MAX_FILES: usize = 16;
const TTL: Duration = Duration::from_secs(3600);

pub fn enabled(spec: &SessionSpec) -> bool {
    supported(spec)
        && spec
            .backend
            .is_some_and(|backend| permits(backend, spec.approval_mode))
}

pub fn supported(spec: &SessionSpec) -> bool {
    !spec.bot_coordinator
        && super::lease::mcp_cli(spec).is_some()
        && matches!(
            spec.backend,
            Some(BackendId::ProviderCli(
                ProviderCliKind::Codex | ProviderCliKind::ClaudeCode
            ))
        )
}

pub fn permits(backend: BackendId, mode: ApprovalMode) -> bool {
    matches!(
        (backend, mode),
        (
            BackendId::ProviderCli(ProviderCliKind::Codex),
            ApprovalMode::FullAccess | ApprovalMode::AutoApprove
        ) | (
            BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
            ApprovalMode::FullAccess
        )
    )
}

pub fn schema() -> ToolSchema {
    ToolSchema {
        name: TOOL.into(),
        description: "Read stored command output or shorten a successful Codex code-mode result.\nPass command and the completed exec_command result directly in JS. Tests, builds and lint checks retain errors and warnings. For large rg, grep, cat, git diff, git log and diff results, keep the first in full and link only exact repeats. Send stats=true alone for counts and UTF-8 bytes saved on submitted successes, including small (<4096 bytes) and complex shell bypasses. Rereads count separately. Print result with output replaced by returned text. Keep original on error or empty text. Never paste output into a prompt. To read, send id and optional 1-based start_line and end_line.".into(),
        input_schema: json!({"type":"object","properties":{
            "stats":{"type":"boolean"},"command":{"type":"string"},"result":{"type":"object","properties":{
                "exit_code":{"type":"integer"},"output":{"type":"string"}
            },"required":["exit_code","output"]},
            "id":{"type":"string"},"start_line":{"type":"integer","minimum":1},"end_line":{"type":"integer","minimum":1}
        },"additionalProperties":false}),
    }
}

// Separate digest domains so reading a patch cannot hide its first review.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Serialize)]
#[serde(rename_all = "camelCase")]
enum Kind {
    Check,
    Review,
    Search,
    File,
    Small,
    ComplexShell,
    Other,
}

fn classify(command: &str) -> Kind {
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
        return Kind::ComplexShell;
    };
    let mut words = words.iter().map(String::as_str);
    match (words.next(), words.next()) {
        (Some("git"), sub) => {
            let sub = if sub == Some("-C") { words.nth(1) } else { sub };
            match sub {
                Some("diff") => Kind::Review,
                Some("log") if !words.any(|w| w.starts_with("-L")) => Kind::Review,
                _ => Kind::Other,
            }
        }
        (
            Some("cargo" | "go" | "bun" | "npm" | "yarn" | "pnpm" | "dotnet"),
            Some("build" | "test" | "check" | "clippy"),
        ) => Kind::Check,
        (Some("bun" | "npm" | "yarn" | "pnpm"), Some("run"))
            if matches!(
                words.next(),
                Some("build" | "test" | "check" | "check:types" | "lint")
            ) =>
        {
            Kind::Check
        }
        (Some("diff"), _) => Kind::Review,
        (Some("rg" | "grep"), Some(_)) => Kind::Search,
        (Some("cat"), Some(_)) => Kind::File,
        (Some("bunx" | "npx"), Some("vitest")) if words.next() == Some("run") => Kind::Check,
        (Some("bunx" | "npx"), Some("biome")) if matches!(words.next(), Some("check" | "lint")) => {
            Kind::Check
        }
        (Some("pytest" | "vitest"), _) | (Some("cmake"), Some("--build")) => Kind::Check,
        _ => Kind::Other,
    }
}

#[derive(Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct Totals {
    calls: u64,
    input_bytes: u64,
    shortened: u64,
    saved_bytes: u64,
    reads: u64,
    read_bytes: u64,
}

struct Saved {
    kind: Kind,
    issued: bool,
    id: String,
    digest: String,
    file: File,
    expires: Instant,
}

#[derive(Default, Clone)]
pub struct Archive {
    files: Arc<Mutex<VecDeque<Saved>>>,
    // No command, output, digest, archive id or per-call rows. The fixed keys
    // live only as long as this adapter, independent of file eviction.
    totals: Arc<Mutex<BTreeMap<Kind, Totals>>>,
}

impl Archive {
    pub async fn call(&self, args: &Value) -> Option<String> {
        if args["stats"] == true {
            return (args.as_object()?.len() == 1)
                .then(|| json!(&*self.totals.relock()).to_string());
        }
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
        let kind = if output.len() < MIN_BYTES {
            Kind::Small
        } else {
            classify(command)
        };
        let replacement = if matches!(kind, Kind::Small | Kind::ComplexShell | Kind::Other)
            || output.len() > MAX_BYTES
            || output.contains('\0')
            || output.contains("tokens truncated")
            || output.contains("truncated at ")
        {
            None
        } else {
            let archive = self.clone();
            let raw = output.to_owned();
            tokio::task::spawn_blocking(move || {
                archive.save(&raw, direct, kind, tempfile::tempfile)
            })
            .await
            .ok()
            .flatten()
        };
        let mut totals = self.totals.relock();
        let row = totals.entry(kind).or_default();
        row.calls += 1;
        row.input_bytes += output.len() as u64;
        if let Some(short) = &replacement {
            row.shortened += 1;
            row.saved_bytes += (output.len() - short.len()) as u64;
        }
        replacement
    }

    fn save(
        &self,
        output: &str,
        direct: bool,
        kind: Kind,
        open: impl FnOnce() -> std::io::Result<File>,
    ) -> Option<String> {
        let digest = crate::sha256_hex(output.as_bytes());
        let mut files = self.files.relock();
        files.retain(|s| s.expires > Instant::now());
        let count = output.lines().count();
        // Keep net savings in the returned record even after the adapter expires.
        // A fixed-width count includes the cost of the receipt itself.
        let with_receipt = |short: String| {
            const HEADER: usize = "[saved 000000 B] ".len();
            const { assert!(MAX_BYTES < 1_000_000) };
            let size = HEADER + short.len();
            (size < output.len() && size <= MAX_EXCERPT).then(|| {
                let saved = output.len() - size;
                format!("[saved {saved:6} B] {short}")
            })
        };
        let instruction = |id: &str| {
            let read = if direct {
                format!("read_file path={PREFIX}{id}")
            } else {
                format!("{TOOL} id={id}")
            };
            format!("[exit_code: 0, {count} lines. {read} (start_line, end_line)]")
        };
        if let Some(old) = files
            .iter_mut()
            .find(|s| s.kind == kind && s.digest == digest)
        {
            let mut repeat = format!("Same output as before. {}", instruction(&old.id));
            if kind != Kind::Review {
                for line in output.lines().filter(|line| diagnostic(line)) {
                    repeat.push('\n');
                    repeat.push_str(line);
                }
            }
            let short = with_receipt(repeat)?;
            old.issued = true;
            return Some(short);
        }
        // Keep expiry order. A speculative copy may only replace another
        // speculative copy. Commit the eviction after the new file verifies.
        let victim = if files.len() == MAX_FILES {
            Some(
                files
                    .iter()
                    .position(|s| !s.issued)
                    .or_else(|| (kind == Kind::Check).then_some(0))?,
            )
        } else {
            None
        };
        let mut random = [0u8; 12];
        crate::sys::random(&mut random).ok()?;
        let id = crate::hex(&random);
        // An archive must reproduce the original. Even a probable secret
        // (e.g. a bare commit hash matching the base64 heuristic) opts out.
        static PRIVATE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
            regex::Regex::new(r#"(?i)\b(?:MOMO_SESSION_LEASE(?:\\*["'])?\s*[:=]\s*(?:\\*["'])?[0-9a-f]{64}\b|authorization(?:\\*["'])?\s*:\s*(?:\\*["'])?basic[ \t]+[a-z0-9+/])"#)
                .expect("lease or Basic header")
        });
        if PRIVATE.is_match(output) {
            return None;
        }
        let lines = output.split('\n').map(str::to_owned).collect::<Vec<_>>();
        if crate::redact::secret_lines(&lines) != lines {
            return None;
        }
        // None tells all three callers to keep the original. Still save it
        // for exact repeats, even when the diff would exceed the excerpt cap.
        let replacement = match kind {
            Kind::Review | Kind::Search | Kind::File => None,
            Kind::Small | Kind::ComplexShell | Kind::Other => return None,
            Kind::Check => {
                if ambiguous_diagnostic(&lines[..count]) {
                    return None;
                }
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
                Some(with_receipt(excerpt)?)
            }
        };
        let mut file = open().ok()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(std::fs::Permissions::from_mode(0o600))
                .ok()?;
        }
        file.write_all(output.as_bytes()).ok()?;
        file.flush().ok()?;
        file.rewind().ok()?;
        // Only publish an id after the complete copy is readable.
        let mut check = String::new();
        file.read_to_string(&mut check).ok()?;
        if check != output {
            return None;
        }
        let expires = Instant::now() + TTL;
        if files.is_empty() {
            let weak = Arc::downgrade(&self.files);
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
        if let Some(index) = victim {
            files.remove(index);
        }
        files.push_back(Saved {
            kind,
            issued: replacement.is_some(),
            id,
            digest,
            file,
            expires,
        });
        replacement
    }

    pub async fn read(&self, id: &str, args: &Value) -> Option<String> {
        let args = args.clone();
        let archive = self.clone();
        let id = id.to_owned();
        tokio::task::spawn_blocking(move || {
            let mut files = archive.files.relock();
            let saved = files
                .iter_mut()
                .find(|s| s.id == id && s.expires > Instant::now())?;
            saved.file.rewind().ok()?;
            let result =
                super::tools::local_executor::read_lines(&saved.file, &id, &args, MAX_BYTES);
            if result.is_error {
                return None;
            }
            let mut totals = archive.totals.relock();
            let row = totals.entry(saved.kind).or_default();
            row.reads += 1;
            row.read_bytes += result.output.len() as u64;
            Some(result.output)
        })
        .await
        .ok()?
    }
}

// A location or explanation can be several paragraphs away from its
// warning. Only treat a diagnostic run as self-contained when immediately
// surrounded by repeated progress lines. Otherwise keep the whole log,
// including on repeats (no archive entry). Keep successful summaries in
// the excerpt without treating Cargo's "0 failed" as a diagnostic block.
fn ambiguous_diagnostic(lines: &[String]) -> bool {
    let boundary = |near: Option<&String>, far: Option<&String>| {
        near.is_none_or(|line| diagnostic(line) || (!line.trim().is_empty() && far == Some(line)))
    };
    lines.iter().enumerate().any(|(i, line)| {
        let line = line.trim();
        let cargo_ok = line.starts_with("test result: ok.")
            && line
                .split(';')
                .nth(1)
                .is_some_and(|field| field.trim() == "0 failed");
        !line.starts_with("✓ ") && !cargo_ok && diagnostic(line) && {
            let mut before = lines[..i].iter().rev();
            !boundary(before.next(), before.next()) || !boundary(lines.get(i + 1), lines.get(i + 2))
        }
    })
}

fn diagnostic(line: &str) -> bool {
    // Passing test names can contain diagnostic keywords. Keeping every
    // such row would fill the excerpt even when the run was clean.
    let line = line.trim();
    if line.starts_with("test ") && line.ends_with(" ... ok") {
        return false;
    }
    let lower = line.to_ascii_lowercase();
    [
        "error",
        "warn",
        "stderr",
        "deprecat",
        "경고",
        "⚠",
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
    async fn cargo_success_with_diagnostic_test_names_shortens_first_and_repeat() {
        let archive = Archive::default();
        let summary = "test result: ok. 240 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 1.03s";
        let mut raw = String::from("     Running unittests src/lib.rs\n\nrunning 240 tests\n");
        for i in 0..240 {
            let name = [
                "handles_failure",
                "reports_error",
                "shows_warning",
                "ordinary",
            ][i % 4];
            raw.push_str(&format!("test agent::tests::{name}_{i} ... ok\n"));
        }
        raw.push_str(&format!("\n{summary}\n\n"));
        let args =
            json!({"command":"cargo test -p momo-agent","result":{"exit_code":0,"output":raw}});
        let first = archive.call(&args).await.expect("successful Cargo excerpt");
        let again = archive.call(&args).await.expect("repeat link");
        assert!(first.contains(summary) && again.contains(summary));
        assert!(
            again.contains("Same output") && again.len() < first.len() && first.len() < raw.len()
        );
        let id = archive.files.relock().front().unwrap().id.clone();
        assert_eq!(archive.call(&json!({"id":id})).await.unwrap(), raw);

        for issue in [
            "test broken ... FAILED",
            "warning: unused variable\n  --> src/lib.rs:7:3",
            "test result: FAILED. 230 passed; 10 failed;\nsee failures above",
        ] {
            let log = raw.replace("test agent::tests::ordinary_103 ... ok", issue);
            let result = archive.shorten("cargo test", &log, false).await;
            assert!(result.as_deref().unwrap_or(&log).contains(issue));
        }
    }

    #[tokio::test]
    async fn regression_multiline_diagnostics_survive_first_and_repeat() {
        let archive = Archive::default();
        let mut missing = Vec::new();
        for (command, block) in [
            (
                "bunx biome check src",
                "src/index.ts:37:5 lint/correctness/noUnusedImports ━━━\n\n  ⚠ This import is unused.\n\n    37 │ import { foo } from './foo';\n       │          ^^^\n\n  Remove this import.",
            ),
            (
                "npx vitest run",
                "stderr | src/use.test.ts > loads\nDeprecated option oldName\nUse newName instead.\n    at setup:17",
            ),
            (
                "cargo build",
                "warning: unused variable\n  --> src/lib.rs:5:7\n   |\n 5 | let x = 1;\n   |     ^",
            ),
        ] {
            let raw = format!(
                "{}{block}\n{}",
                "checking\n".repeat(500),
                "done\n".repeat(400)
            );
            let args = json!({"command":command,"result":{"exit_code":0,"output":raw}});
            for attempt in 1..=2 {
                if !archive
                    .call(&args)
                    .await
                    .as_deref()
                    .unwrap_or(&raw)
                    .contains(block)
                {
                    missing.push((command, attempt));
                }
            }
        }
        assert!(missing.is_empty(), "{missing:?}");
        let stats: Value =
            serde_json::from_str(&archive.call(&json!({"stats":true})).await.unwrap()).unwrap();
        assert_eq!(stats["check"]["calls"], 6);
        assert_eq!(stats["check"]["shortened"], 0);
        assert_eq!(stats["check"]["savedBytes"], 0);
    }

    #[tokio::test]
    async fn regression_unissued_reads_cannot_evict_issued_links() {
        let archive = Archive::default();
        let mut links = Vec::new();
        for i in 0..MAX_FILES {
            let command = if i == 1 {
                "rg needle src"
            } else {
                "cargo test"
            };
            let raw = format!("log {i}\n{}", "some output\n".repeat(500));
            let args = json!({"command":command,"result":{"exit_code":0,"output":raw}});
            if i == 1 {
                assert!(archive.call(&args).await.is_none());
            }
            let short = archive.call(&args).await.unwrap();
            let id = short
                .split_once("id=")
                .unwrap()
                .1
                .split_whitespace()
                .next()
                .unwrap();
            links.push((id.to_owned(), raw));
            if i <= 1 || i == MAX_FILES - 1 {
                for j in 0..MAX_FILES {
                    let command = if i == 0 {
                        "cat file"
                    } else {
                        ["cat file", "rg term src", "grep word file"][j % 3]
                    };
                    let output = format!("file {i} {j}\n{}", "source line\n".repeat(400));
                    assert!(
                        archive
                            .call(
                                &json!({"command":command,"result":{"exit_code":0,"output":output}})
                            )
                            .await
                            .is_none()
                    );
                }
                assert_eq!(archive.files.relock().len(), MAX_FILES);
                for (id, raw) in &links {
                    let read = archive.call(&json!({"id":id})).await;
                    assert!(
                        read.as_ref() == Some(raw),
                        "lost issued link at capacity with {} links",
                        links.len()
                    );
                }
            }
        }
    }

    #[tokio::test]
    async fn logs_build_diagnostics_utf8_repeat_and_private_reread() {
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
                "cargo clippy",
                "checking component",
                "WARNING: unused variable",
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
            assert!(short.contains(middle));
            let id = archive.files.relock().back().unwrap().id.clone();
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
    async fn review_commands_keep_the_first_result_and_link_only_identical_repeats() {
        let row = "+한국어와 🐈 multiline diff\n".repeat(400);
        let raw = format!("head\n{row}-removed\n{row}tail\n");
        for command in ["git diff", "git -C repo diff -- src", "git log", "diff a b"] {
            let archive = Archive::default();
            let args = json!({"command":command,"result":{"output":raw,"exit_code":0}});
            assert!(archive.call(&args).await.is_none());
            let changed = raw.replace("-removed", "-altered");
            assert!(archive.shorten(command, &changed, false).await.is_none());
            let repeated = archive.call(&args).await.unwrap();
            let id = archive.files.relock().front().unwrap().id.clone();
            assert!(repeated.contains("Same output") && repeated.contains(&id));
            assert_eq!(archive.call(&json!({"id":id})).await.unwrap(), raw);
            eprintln!(
                "{command}: {} -> {} -> {} bytes",
                raw.len(),
                raw.len(),
                repeated.len()
            );
        }
    }

    #[tokio::test]
    async fn search_and_file_repeats_never_hide_the_first_review_or_changed_text() {
        let archive = Archive::default();
        let raw = "source line\n".repeat(500);
        for command in ["rg -n foo src", "cat src/file.rs", "git diff"] {
            assert!(archive.shorten(command, &raw, false).await.is_none());
            let changed = format!("{raw}changed\n");
            assert!(archive.shorten(command, &changed, false).await.is_none());
            let repeat = archive.shorten(command, &raw, false).await.unwrap();
            let id = repeat
                .split_once("id=")
                .unwrap()
                .1
                .split_whitespace()
                .next()
                .unwrap();
            assert_eq!(archive.read(id, &Value::Null).await.unwrap(), raw);
        }
    }

    #[tokio::test]
    async fn stats_count_submitted_successes_and_charge_rereads_separately() {
        let archive = Archive::default();
        let raw = "가🐾 private content\n".repeat(300);
        let args =
            json!({"command":"grep needle private-path","result":{"exit_code":0,"output":raw}});
        let stats = json!({"stats":true});
        assert!(archive.call(&args).await.is_none());
        let repeat = archive.clone().call(&args).await.unwrap();
        let id = archive.files.relock().front().unwrap().id.clone();
        let read = archive.call(&json!({"id":id,"end_line":1})).await.unwrap();
        let mut failed = args.clone();
        failed["result"]["exit_code"] = json!(1);
        assert!(archive.call(&failed).await.is_none());
        assert!(archive.shorten("cat foo", "small", false).await.is_none());
        assert!(archive.call(&json!({"stats":true,"id":id})).await.is_none());
        assert!(repeat.starts_with(&format!("[saved {:6} B] ", raw.len() - repeat.len())));
        let mixed = "한".repeat(1500);
        assert!(
            archive
                .shorten("cargo test && cat file", &mixed, false)
                .await
                .is_none()
        );
        let snapshot = archive.call(&stats).await.unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&snapshot).unwrap(),
            json!({"search":{
                "calls":2,"inputBytes":raw.len()*2,"shortened":1,"savedBytes":raw.len()-repeat.len(),
                "reads":1,"readBytes":read.len()
            },"small":{"calls":1,"inputBytes":5,"shortened":0,"savedBytes":0,"reads":0,"readBytes":0},
            "complexShell":{"calls":1,"inputBytes":4500,"shortened":0,"savedBytes":0,"reads":0,"readBytes":0}})
        );
        assert_eq!(archive.call(&stats).await.unwrap(), snapshot);
        assert_eq!(Archive::default().call(&stats).await.unwrap(), "{}");
    }

    #[tokio::test]
    async fn wrapped_checks_keep_warnings_even_on_repeats_and_mixed_commands_bypass() {
        let raw = format!(
            "{}warning: inspect\n{}",
            "testing\n".repeat(500),
            "pass\n".repeat(400)
        );
        for command in [
            "bunx vitest run src",
            "npx biome lint src",
            "bunx biome check src",
        ] {
            let archive = Archive::default();
            for _ in 0..2 {
                let short = archive.shorten(command, &raw, false).await.unwrap();
                assert!(short.contains("warning: inspect") && short.len() < raw.len());
                assert!(short.starts_with(&format!("[saved {:6} B] ", raw.len() - short.len())));
            }
        }
        let archive = Archive::default();
        for command in [
            "rg needle src && cat file",
            "bunx vitest run; git diff",
            "cat a | grep b",
            "cat $(pwd)",
            "rg needle src\ncat file",
            "cd src && cargo test && git log",
            "bunx biome format src",
        ] {
            assert!(archive.shorten(command, &raw, false).await.is_none());
        }
        assert!(archive.files.relock().is_empty());
    }

    #[tokio::test]
    async fn secret_outputs_are_neither_excerpted_nor_saved() {
        let archive = Archive::default();
        let filler = "compiling synthetic fixture\n".repeat(180);
        let log = |message: &str| serde_json::json!({"message": message}).to_string();
        let lease = log(&serde_json::json!({"MOMO_SESSION_LEASE": "ab".repeat(32)}).to_string());
        let basic = log(&serde_json::json!({"Authorization": "Basic Zm9vOmJhcg=="}).to_string());
        for secret in [
            log(&lease),
            lease,
            log(&basic),
            basic,
            format!("MOMO_SESSION_LEASE={}", "ab".repeat(32)),
            "Authorization: Basic Zm9vOmJhcg==".to_owned(),
            "proxy-authorization: basic dGVzdDp0ZXN0".to_owned(),
            "password=synthetic".to_owned(),
            "-----BEGIN PRIVATE KEY-----\nfixture\n-----END PRIVATE KEY-----".to_owned(),
        ] {
            for raw in [
                format!("{secret}\n{filler}"),
                format!("{filler}{secret}\n{filler}"),
            ] {
                assert!(archive.shorten("cargo build", &raw, false).await.is_none());
                assert!(archive.shorten("git log", &raw, false).await.is_none());
                assert!(archive.shorten("cat file", &raw, false).await.is_none());
                assert!(archive.files.relock().is_empty());
            }
        }
        let hashes = format!("{}\n", "abcd".repeat(10)).repeat(120);
        for _ in 0..2 {
            assert!(archive.shorten("git log", &hashes, false).await.is_none());
        }
        assert!(archive.files.relock().is_empty());
    }

    #[tokio::test]
    async fn package_manager_lint_commands_keep_diagnostics() {
        let raw = format!(
            "{}warning: synthetic\n{}",
            "checking\n".repeat(400),
            "done\n".repeat(300)
        );
        for manager in ["bun", "npm", "yarn", "pnpm"] {
            let command = format!("{manager} run lint");
            let short = Archive::default()
                .shorten(&command, &raw, false)
                .await
                .expect("lint excerpt");
            assert!(short.contains("warning: synthetic") && short.len() < raw.len());
        }
    }

    #[tokio::test]
    async fn keeps_symbol_only_warning_in_the_middle() {
        let raw = format!(
            "{}⚠  unused import\n{}",
            "checking\n".repeat(400),
            "done\n".repeat(300)
        );
        let short = Archive::default()
            .shorten("cargo clippy", &raw, false)
            .await
            .unwrap();
        assert!(short.contains("⚠  unused import"));
    }

    #[tokio::test]
    async fn warnings_survive_in_place_or_keep_the_entire_output() {
        let archive = Archive::default();
        let warnings = "warning: rust\n[WARN] details\n경고: 확인";
        let raw = format!(
            "{}{warnings}\n{}",
            "compile\n".repeat(500),
            "done\n".repeat(500)
        );
        let short = archive.shorten("cargo build", &raw, false).await.unwrap();
        assert!(short.contains(warnings));
        assert!(archive.shorten("git diff", &raw, false).await.is_none());
        let many = "checking component\nwarning: see details\n".repeat(500);
        assert!(
            archive
                .shorten("cargo clippy", &many, false)
                .await
                .is_none()
        );
        assert!(archive.shorten("git log", &many, false).await.is_none());
        assert!(
            archive
                .shorten("git log", &many, false)
                .await
                .unwrap()
                .contains("Same output")
        );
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
                "cargo build",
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
        assert!(archive.files.relock().is_empty());
        let fallback = archive
            .save(&raw, false, Kind::Check, || {
                Err(std::io::ErrorKind::PermissionDenied.into())
            })
            .unwrap_or_else(|| raw.clone());
        assert_eq!(fallback, raw);
        assert!(archive.files.relock().is_empty());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn archive_restricts_an_open_file_even_if_it_started_world_readable() {
        use std::os::unix::fs::PermissionsExt;

        let file = tempfile::tempfile().unwrap();
        file.set_permissions(std::fs::Permissions::from_mode(0o644))
            .unwrap();
        let archive = Archive::default();
        archive
            .save(&"line\n".repeat(900), false, Kind::Check, || Ok(file))
            .unwrap();
        let files = archive.files.relock();
        let metadata = files.back().unwrap().file.metadata().unwrap();
        assert_eq!(metadata.permissions().mode() & 0o777, 0o600);
    }

    #[tokio::test(start_paused = true)]
    async fn private_files_expire_and_are_count_bounded() {
        let archive = Archive::default();
        let mut keys = Vec::new();
        for i in 0..=MAX_FILES {
            let raw = format!("synthetic log {i}\n{}", "line\n".repeat(900));
            let short = archive.shorten("cargo test", &raw, false).await.unwrap();
            let id = archive.files.relock().back().unwrap().id.clone();
            assert!(short.contains(&id));
            assert_eq!(archive.read(&id, &Value::Null).await.unwrap(), raw);
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                let meta = archive
                    .files
                    .relock()
                    .back()
                    .unwrap()
                    .file
                    .metadata()
                    .unwrap();
                assert_eq!(meta.nlink(), 0);
                assert_eq!(meta.mode() & 0o077, 0);
            }
            keys.push(id);
        }
        assert_eq!(archive.files.relock().len(), MAX_FILES);
        assert!(archive.read(&keys[0], &Value::Null).await.is_none());
        tokio::time::advance(TTL + Duration::from_secs(1)).await;
        tokio::task::yield_now().await;
        assert!(archive.read(&keys[MAX_FILES], &Value::Null).await.is_none());
        assert!(archive.files.relock().is_empty());
    }
}
