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
// At most 24 MiB of verified output per live adapter, with six-digit receipts.
const MAX_BYTES: usize = 768 * 1024;
const MAX_EXCERPT: usize = 8192;
const MAX_FILES: usize = 32;
const DIRECT_STDOUT: &str = "exit_code: 0\nstdout:\n";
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
                ProviderCliKind::Codex | ProviderCliKind::ClaudeCode | ProviderCliKind::Antigravity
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
            BackendId::ProviderCli(ProviderCliKind::ClaudeCode | ProviderCliKind::Antigravity),
            ApprovalMode::FullAccess
        )
    )
}

pub fn schema() -> ToolSchema {
    ToolSchema {
        name: TOOL.into(),
        description: "For Antigravity, submit only successful foreground run_command output (exit_code 0, ≥4 KiB, no secrets). Use StartLine and EndLine for large read_file calls.\nCodex JS: send large successful {command, result} here before text(). Replace only output. Keep original on error/empty. Never paste logs. Long checks use yield_time_ms=30000 on exec_command, 120000 on empty write_stdin and outer exec/wait. For running noninteractive checks, await empty write_stdin in the same JS call. Forward progress, session id and final exit code.\nOnly exact repeats shorten diffs/patch logs. Add query to file/search results or saved id for literal hits (case insensitive, ±2 lines). Reread by id with query or 1-based start_line/end_line. Bare id previews up to 8192 bytes. stats=true alone reports bytes saved and reread.".into(),
        input_schema: json!({"type":"object","properties":{
            "stats":{"type":"boolean"},"command":{"type":"string"},"result":{"type":"object","properties":{
                "exit_code":{"type":"integer"},"output":{"type":"string"}
            },"required":["exit_code","output"]},
            "id":{"type":"string"},"start_line":{"type":"integer","minimum":1},"end_line":{"type":"integer","minimum":1},
            "query":{"type":"string","minLength":1,"maxLength":256},
            "case_sensitive":{"type":"boolean","default":false},
            "context_lines":{"type":"integer","minimum":0,"maximum":20,"default":2},
            "max_bytes":{"type":"integer","minimum":32,"maximum":MAX_EXCERPT,"default":MAX_EXCERPT,"description":"Byte limit for reads and search hits."}
        },"additionalProperties":false}),
    }
}

// Separate digest domains so reading a patch cannot hide its first review.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Serialize)]
#[serde(rename_all = "camelCase")]
enum Kind {
    Check,
    Listing,
    History,
    Chain,
    Review,
    LogReview,
    Search,
    File,
    ReadChain,
    Small,
    ComplexShell,
    Other,
}

impl Kind {
    fn lookup(self) -> bool {
        matches!(self, Self::File | Self::Search | Self::ReadChain)
    }

    fn excerpts(self) -> bool {
        matches!(
            self,
            Self::Check | Self::Listing | Self::History | Self::Chain
        )
    }
}

/// Only completed output may use chains. Keep the permission parser single-command
/// and reject any separator inside a quote (plain_words sees an unclosed quote).
fn classify(command: &str) -> Kind {
    let piped = command.contains('|');
    let chained = command.contains("&&");
    let mut kind: Option<Kind> = None;
    for part in command.split("&&") {
        let mut stages = part.split('|');
        let mut source = stages.next().unwrap().trim_end_matches([' ', '\t']);
        if !piped {
            source = source
                .strip_suffix("2>&1")
                .filter(|cmd| cmd.ends_with([' ', '\t']))
                .unwrap_or(source);
        }
        let Some(args) = super::shell_commands::plain_words(source) else {
            return Kind::ComplexShell;
        };
        let words = args.iter().map(String::as_str).collect::<Vec<_>>();
        if !part.contains('|')
            && matches!(words.as_slice(), ["cd", dir] | ["cd", "--", dir] if !dir.is_empty() && *dir != "-")
        {
            continue;
        }
        if words.is_empty() || !stages.all(safe_filter) {
            return Kind::ComplexShell;
        }
        let next = command_kind(&words);
        if piped && !(next.lookup() || matches!(next, Kind::Listing | Kind::History)) {
            return Kind::ComplexShell;
        }
        // There are no reliable row boundaries between producers. Preserve the
        // full first read when any source is a file or a search.
        let listing = |k| k == Kind::Listing || (piped && matches!(k, Kind::History | Kind::Chain));
        kind = Some(match kind {
            None if next == Kind::Other && chained => return Kind::ComplexShell,
            None if piped && next.lookup() => Kind::ReadChain,
            None => next,
            Some(prev)
                if (prev.lookup() && (next.lookup() || listing(next)))
                    || (listing(prev) && next.lookup()) =>
            {
                Kind::ReadChain
            }
            Some(prev) if prev.excerpts() && next.excerpts() => Kind::Chain,
            _ => return Kind::ComplexShell,
        });
    }
    kind.unwrap_or(Kind::Other)
}

// A filter inherits the producer's classification only if it reads stdin.
// A file operand could otherwise turn a listing preview into a first file read.
fn safe_filter(stage: &str) -> bool {
    let Some(args) = super::shell_commands::plain_words(stage) else {
        return false;
    };
    let words = args.iter().map(String::as_str).collect::<Vec<_>>();
    match words.as_slice() {
        ["head" | "tail", args @ ..] => head_tail_files(args).is_empty(),
        ["sed", "-n", script] => print_range(script),
        ["nl"] | ["nl", "-ba"] | ["nl", "-b", "a"] => true,
        ["rg" | "grep", flags @ .., pattern] => {
            // Only switches that consume no arguments, then exactly one pattern.
            // In particular -E takes an encoding in rg, unlike grep.
            let allowed = if words[0] == "grep" {
                "ivnEFwc"
            } else {
                "inFwc"
            };
            !pattern.starts_with('-') && flags.iter().all(|flag| short_flags(flag, allowed))
        }
        ["cut", args @ ..] => stdin_cut(args),
        ["wc", flags @ ..] => flags.iter().all(|flag| short_flags(flag, "lwcm")),
        ["tr", ..] => true,
        ["sort", flags @ ..] => flags.iter().all(|flag| {
            matches!(*flag, "--unique" | "--reverse" | "--numeric-sort")
                || short_flags(flag, "bdfghinMrsuV")
        }),
        ["uniq", flags @ ..] => flags.iter().all(|flag| short_flags(flag, "cdiu")),
        _ => false,
    }
}

fn stdin_cut(args: &[&str]) -> bool {
    let mut args = args.iter().copied();
    let mut selection = false;
    while let Some(arg) = args.next() {
        if arg == "-s" {
            continue;
        }
        let Some((flag, suffix)) = arg.split_at_checked(2) else {
            return false;
        };
        // Both -f1 and -f 1 consume a selection. No other operands are allowed.
        let value = if suffix.is_empty() {
            args.next().unwrap_or_default()
        } else {
            suffix
        };
        match flag {
            "-d" if value.chars().count() == 1 => {}
            "-b" | "-c" | "-f"
                if value.bytes().any(|b| b.is_ascii_digit())
                    && value
                        .bytes()
                        .all(|b| b.is_ascii_digit() || matches!(b, b',' | b'-')) =>
            {
                selection = true;
            }
            _ => return false,
        }
    }
    selection
}

fn short_flags(flag: &str, allowed: &str) -> bool {
    flag.strip_prefix('-')
        .is_some_and(|s| !s.is_empty() && s.chars().all(|c| allowed.contains(c)))
}

fn print_range(script: &str) -> bool {
    static PRINT: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"^[0-9]+(,[0-9]+)?p$").unwrap());
    PRINT.is_match(script)
}

fn head_tail_files<'a>(args: &'a [&'a str]) -> &'a [&'a str] {
    match args {
        ["-n", count, rest @ ..] if count.parse::<usize>().is_ok() => rest,
        [flag, rest @ ..]
            if flag
                .strip_prefix("-n")
                .or_else(|| flag.strip_prefix('-'))
                .is_some_and(|n| n.parse::<usize>().is_ok()) =>
        {
            rest
        }
        _ => args,
    }
}

fn git_kind(mut args: &[&str]) -> Kind {
    loop {
        args = match args {
            ["-C", _, tail @ ..] | ["--no-pager" | "--no-optional-locks", tail @ ..] => tail,
            ["diff", ..] => return Kind::Review,
            ["status", options @ ..] => {
                // Verbose status embeds a staged (and possibly unstaged) diff.
                if options.iter().any(|arg| {
                    arg.starts_with("--v")
                        || (arg.starts_with('-') && !arg.starts_with("--") && arg.contains('v'))
                }) {
                    return Kind::Review;
                }
                return Kind::Listing;
            }
            ["log", options @ ..] => {
                if options.iter().any(|s| s.starts_with("-L")) {
                    return Kind::Other;
                }
                // Unknown formats and patch-producing flags stay review-only.
                let listing = options.iter().all(|s| {
                    matches!(
                        *s,
                        "--oneline"
                            | "--no-color"
                            | "--no-merges"
                            | "--first-parent"
                            | "--reverse"
                            | "--decorate"
                            | "--no-decorate"
                            | "-n"
                    ) || s.strip_prefix('-').unwrap_or(s).parse::<u32>().is_ok()
                        || s.starts_with("--max-count=")
                });
                return if listing {
                    Kind::History
                } else {
                    Kind::LogReview
                };
            }
            _ => return Kind::Other,
        };
    }
}

fn command_kind(words: &[&str]) -> Kind {
    match words {
        ["git", rest @ ..] => git_kind(rest),
        ["ls", ..] | ["pwd"] => Kind::Listing,
        ["find", args @ ..] => {
            if args.iter().any(|arg| {
                matches!(
                    *arg,
                    "-delete"
                        | "-exec"
                        | "-execdir"
                        | "-ok"
                        | "-okdir"
                        | "-fprint"
                        | "-fprint0"
                        | "-fprintf"
                        | "-fls"
                )
            }) {
                return Kind::Other;
            }
            Kind::Listing
        }
        ["diff", ..] => Kind::Review,
        ["rg", args @ ..]
            if args.iter().any(|arg| {
                *arg == "--pre"
                    || arg.starts_with("--pre=")
                    || arg.starts_with("--hostname-bin")
                    || *arg == "--search-zip"
                    || (arg.starts_with('-') && !arg.starts_with("--") && arg.contains('z'))
            }) =>
        {
            Kind::Other
        }
        ["rg" | "grep", _, ..] => Kind::Search,
        ["nl", path] if !path.starts_with('-') => Kind::File,
        ["nl", "-ba", _, ..] | ["nl", "-b", "a", _, ..] => Kind::File,
        ["sed", "-n", script, files @ ..]
            if !files.is_empty() && files.iter().all(|f| !f.starts_with('-')) =>
        {
            // Numeric print ranges only. sed can also write files or execute commands.
            if print_range(script) {
                Kind::File
            } else {
                Kind::Other
            }
        }
        ["head" | "tail", args @ ..] => {
            let files = head_tail_files(args);
            if !files.is_empty() && files.iter().all(|file| !file.starts_with('-')) {
                Kind::File
            } else {
                Kind::Other
            }
        }
        ["cat", _, ..] => Kind::File,
        [
            "cargo" | "go" | "dotnet",
            "build" | "test" | "check" | "clippy",
            ..,
        ]
        | ["cmake", "--build", ..]
        | ["pytest" | "vitest", ..]
        | ["python" | "python3", "-m", "pytest", ..]
        | ["biome", "check" | "lint", ..] => Kind::Check,
        ["bun" | "npm" | "yarn" | "pnpm" | "npx" | "bunx", args @ ..] => {
            let args = match args {
                ["run" | "run-script" | "exec", rest @ ..] => rest,
                _ => args,
            };
            match args {
                ["vitest", "run", ..] | ["biome", "check" | "lint", ..] => Kind::Check,
                [script, ..] if check_script(script) => Kind::Check,
                _ => Kind::Other,
            }
        }
        _ => Kind::Other,
    }
}

fn check_script(script: &str) -> bool {
    matches!(
        script.split(':').next(),
        Some("build" | "test" | "check" | "clippy" | "lint" | "typecheck" | "type-check")
    )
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
    live: Arc<()>,
}

/// A receipt only substitutes for the journal's full result while its file exists.
#[derive(Clone, Debug)]
pub(crate) struct Preview {
    text: String,
    expires: Instant,
    live: std::sync::Weak<()>,
}

impl PartialEq for Preview {
    fn eq(&self, other: &Self) -> bool {
        self.live.ptr_eq(&other.live) && self.text == other.text
    }
}

impl Preview {
    pub(crate) fn live(self) -> Option<String> {
        (self.expires > Instant::now() && self.live.strong_count() > 0).then_some(self.text)
    }
}

type ReviewFingerprint = (Kind, String, Instant);

#[derive(Default, Clone)]
pub struct Archive {
    files: Arc<Mutex<VecDeque<Saved>>>,
    // First reviews leave only a bounded fingerprint, never a copy of the patch.
    reviews: Arc<Mutex<VecDeque<ReviewFingerprint>>>,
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
        if args.get("query").is_none()
            && (args.get("case_sensitive").is_some() || args.get("context_lines").is_some())
        {
            return None;
        }
        if let Some(id) = args.get("id") {
            if args.get("result").is_some() || args.get("command").is_some() {
                return None;
            }
            return self.read(id.as_str()?, args).await;
        }
        let result = &args["result"];
        if result["exit_code"].as_i64()? != 0 || !result["session_id"].is_null() {
            return None;
        }
        let command = args["command"].as_str()?;
        let output = result["output"].as_str()?;
        // Send only the options to the blocking worker, not a second copy of result.output.
        let query = args.get("query").map(|_| {
            let mut options = json!({});
            for key in [
                "query",
                "case_sensitive",
                "context_lines",
                "start_line",
                "end_line",
                "max_bytes",
            ] {
                if let Some(value) = args.get(key) {
                    options[key] = value.clone();
                }
            }
            options
        });
        self.submit(command, output, false, query)
            .await
            .map(|p| p.text)
    }

    pub async fn shorten(&self, command: &str, output: &str, direct: bool) -> Option<String> {
        self.submit(command, output, direct, None)
            .await
            .map(|p| p.text)
    }

    pub(crate) async fn preview(&self, command: &str, output: &str) -> Option<Preview> {
        self.submit(command, output, true, None).await
    }

    async fn submit(
        &self,
        command: &str,
        output: &str,
        direct: bool,
        query: Option<Value>,
    ) -> Option<Preview> {
        let kind = if output.len() < MIN_BYTES {
            Kind::Small
        } else {
            match classify(command) {
                Kind::History
                    if !output
                        .strip_prefix("exit_code: 0\n")
                        .unwrap_or(output)
                        .lines()
                        .next()
                        .is_some_and(|line| {
                            commit_line(&momo_base::vt::strip_vt_control_characters(line))
                        }) =>
                {
                    Kind::LogReview
                }
                kind => kind,
            }
        };
        let replacement = if matches!(kind, Kind::Small | Kind::ComplexShell)
            || (direct && !output.starts_with(DIRECT_STDOUT) && output.starts_with("exit_code:"))
            || (kind == Kind::Other && json_body(output, direct).is_none())
            || (query.is_some() && !kind.lookup())
            || output.len() > MAX_BYTES
            || output.contains('\0')
            || output.contains("tokens truncated")
            || output.contains("truncated at ")
        {
            None
        } else {
            let archive = self.clone();
            let raw = output.to_owned();
            let piped = command.contains('|');
            tokio::task::spawn_blocking(move || {
                archive.save(
                    &raw,
                    direct,
                    kind,
                    piped,
                    query.as_ref(),
                    tempfile::tempfile,
                )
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
            row.saved_bytes += (output.len() - short.text.len()) as u64;
        }
        replacement
    }

    fn save(
        &self,
        output: &str,
        direct: bool,
        kind: Kind,
        piped: bool,
        query: Option<&Value>,
        open: impl FnOnce() -> std::io::Result<File>,
    ) -> Option<Preview> {
        let digest = crate::sha256_hex(output.as_bytes());
        let clean = momo_base::vt::strip_vt_control_characters(output);
        let patch = clean.contains("diff --git ")
            || clean.contains("@@ ")
            || (clean.contains("--- ") && clean.contains("+++ "));
        if patch && (piped || query.is_some()) {
            return None;
        }
        let review = patch || matches!(kind, Kind::Review | Kind::LogReview);
        if private(output) || (clean != output && private(&clean)) {
            return None;
        }
        // Check before looking up repeats. No link or speculative file may
        // hide a diagnostic, even when a later command produces the same text.
        let body = json_body(output, direct);
        let json = if let Some(body) = body
            && let Ok(value) = serde_json::from_str::<Value>(body)
        {
            let compact = compact_json(body, &value)?;
            if private(&compact) {
                return None;
            }
            Some(compact)
        } else {
            // Do not fall through to a log preview or repeat link for a
            // truncated document or JSON followed by another stream.
            if (direct && body.is_some())
                || kind == Kind::Other
                || clean.split(['\n', '\r']).any(|line| diagnostic(line, kind))
            {
                return None;
            }
            None
        };
        let can_excerpt = kind.excerpts() && !review && json.is_none();
        let hits = if let Some(args) = query {
            // Reserve space for the receipt even on broad searches.
            Some(search(output, args, output.len().min(MAX_EXCERPT) / 2)?)
        } else {
            None
        };
        let mut files = self.files.relock();
        files.retain(|s| s.expires > Instant::now());
        let count = output.lines().count();
        // Keep net savings in the returned record even after the adapter expires.
        // A fixed-width count includes the cost of the receipt itself.
        let receipt = |short: String, limit: usize| {
            const HEADER: usize = "[saved 000000 B] ".len();
            const { assert!(MAX_BYTES < 1_000_000) };
            let size = HEADER + short.len();
            (size < output.len() && size <= limit).then(|| {
                let saved = output.len() - size;
                format!("[saved {saved:6} B] {short}")
            })
        };
        let with_receipt = |short| receipt(short, MAX_EXCERPT);
        let instruction = |id: &str| {
            let read = if direct {
                format!("read_file path={PREFIX}{id}")
            } else {
                format!("{TOOL} id={id}")
            };
            let query = if direct { "" } else { ", query" };
            format!("[exit_code: 0, {count} lines. {read} (start_line, end_line{query})]")
        };
        if let Some(old) = files
            .iter_mut()
            .find(|s| s.kind == kind && s.digest == digest)
        {
            let mut repeat = format!("Same output as before. {}", instruction(&old.id));
            if let Some(hits) = &hits {
                repeat.push('\n');
                repeat.push_str(hits);
            } else if can_excerpt {
                repeat = excerpt(&clean, kind, repeat, true);
            }
            let short = with_receipt(repeat)?;
            old.issued = true;
            return Some(Preview {
                text: short,
                expires: old.expires,
                live: Arc::downgrade(&old.live),
            });
        }
        if review {
            let mut reviews = self.reviews.relock();
            let now = Instant::now();
            reviews.retain(|(_, _, expires)| *expires > now);
            if !reviews
                .iter()
                .any(|(k, hash, _)| *k == kind && *hash == digest)
            {
                if reviews.len() == MAX_FILES {
                    reviews.pop_front();
                }
                reviews.push_back((kind, digest, now + TTL));
                return None;
            }
        }
        let mut random = [0u8; 12];
        crate::sys::random(&mut random).ok()?;
        let id = crate::hex(&random);
        let replacement = if let Some(hits) = hits {
            Some(with_receipt(format!("{}\n{hits}", instruction(&id)))?)
        } else if review {
            Some(with_receipt(format!(
                "Same output as before. {}",
                instruction(&id)
            ))?)
        } else if let Some(json) = json {
            // Complete JSON can exceed the preview cap. Still charge the link and receipt.
            Some(receipt(format!("{}\n{json}", instruction(&id)), MAX_BYTES)?)
        } else if can_excerpt {
            Some(with_receipt(excerpt(
                &clean,
                kind,
                instruction(&id),
                false,
            ))?)
        } else {
            fold_runs(output).and_then(|body| with_receipt(format!("{}\n{body}", instruction(&id))))
        };
        // Keep expiry order. A speculative copy may only replace another
        // speculative copy. Commit the eviction after the new file verifies.
        let victim = if files.len() == MAX_FILES {
            Some(
                files
                    .iter()
                    .position(|s| !s.issued)
                    .or_else(|| replacement.is_some().then_some(0))?,
            )
        } else {
            None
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
        let live = Arc::new(());
        let preview = Arc::downgrade(&live);
        files.push_back(Saved {
            live,
            kind,
            issued: replacement.is_some(),
            id,
            digest,
            file,
            expires,
        });
        replacement.map(|text| Preview {
            text,
            expires,
            live: preview,
        })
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
            let output = if args.get("query").is_some() {
                let mut text = String::new();
                saved.file.read_to_string(&mut text).ok()?;
                search(&text, &args, MAX_EXCERPT)?
            } else {
                // A bare id/path is a preview. Keep explicit ranges lossless, even
                // for a single long line. The workspace file reader is unchanged.
                let preview = args["end_line"].as_u64().is_none();
                let limit = if preview { MAX_EXCERPT } else { MAX_BYTES };
                let result =
                    super::tools::local_executor::read_lines(&saved.file, &id, &args, limit);
                if result.is_error {
                    return None;
                }
                let mut text = result.output;
                if preview && text.len() > MAX_EXCERPT {
                    let hint = if args.get("path").is_some() {
                        "\n[truncated; use start_line/end_line]"
                    } else {
                        "\n[truncated; use query or start_line/end_line]"
                    };
                    text.truncate(text.floor_char_boundary(MAX_EXCERPT - hint.len()));
                    text.push_str(hint);
                }
                text
            };
            let mut totals = archive.totals.relock();
            let row = totals.entry(saved.kind).or_default();
            row.reads += 1;
            row.read_bytes += output.len() as u64;
            Some(output)
        })
        .await
        .ok()?
    }
}

// An archive must reproduce the original. Even a probable secret
// (e.g. a bare commit hash matching the base64 heuristic) opts out.
fn private(text: &str) -> bool {
    static PRIVATE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r#"(?i)\b(?:MOMO_SESSION_LEASE(?:\\*["'])?\s*[:=]\s*(?:\\*["'])?[0-9a-f]{64}\b|authorization(?:\\*["'])?\s*:\s*(?:\\*["'])?basic[ \t]+[a-z0-9+/])"#)
                .expect("lease or Basic header")
    });
    let lines = text
        .split(['\n', '\r'])
        .flat_map(|line| {
            // nl, grep -n and uniq -c can prefix a bare key body.
            let body = without_numbers(line);
            std::iter::once(line).chain((body != line).then_some(body))
        })
        .map(str::to_owned)
        .collect::<Vec<_>>();
    PRIVATE.is_match(text) || crate::redact::secret_lines(&lines) != lines
}

// Strip only the local executor's success header. Parse the entire remainder
// (including any stderr), and keep the full report for the digest and rereads.
fn json_body(output: &str, direct: bool) -> Option<&str> {
    let body = if direct {
        output.strip_prefix(DIRECT_STDOUT)?
    } else {
        output
    };
    body.trim_start().starts_with(['{', '[']).then_some(body)
}

// Only called on valid JSON. Outside strings, preserve every structural
// delimiter and every digit so parsing cannot hide duplicate keys or rounding.
fn json_tokens(output: &str, include_strings: bool) -> impl Iterator<Item = u8> {
    let mut quoted = false;
    let mut escaped = false;
    output.bytes().filter(move |&byte| {
        if escaped {
            escaped = false;
        } else if byte == b'\\' {
            escaped = true;
        } else if byte == b'"' {
            quoted = !quoted;
            return true;
        }
        if quoted {
            include_strings
        } else {
            !byte.is_ascii_whitespace()
        }
    })
}

// Commands require the original string spelling, including escapes.
fn compact_json(output: &str, value: &Value) -> Option<String> {
    let compact = serde_json::to_string(value).ok()?;
    if !json_tokens(output, true).eq(compact.bytes()) || unsafe_json(value) {
        return None;
    }
    Some(compact)
}

// A second representation of the same value may escape strings differently.
// Compare the text to its own serialization so object key order can differ.
pub(super) fn same_json_value(text: &str, expected: &Value) -> bool {
    fn same(left: &Value, right: &Value) -> bool {
        match (left, right) {
            (Value::Object(a), Value::Object(b)) => {
                a.len() == b.len()
                    && a.iter()
                        .all(|(key, v)| b.get(key).is_some_and(|w| same(v, w)))
            }
            (Value::Array(a), Value::Array(b)) => {
                a.len() == b.len() && a.iter().zip(b).all(|(v, w)| same(v, w))
            }
            // serde_json considers -0.0 and 0.0 equal. Preserve the sign too.
            (Value::Number(a), Value::Number(b)) => {
                a == b && a.as_f64().map(f64::to_bits) == b.as_f64().map(f64::to_bits)
            }
            _ => left == right,
        }
    }
    let Ok(parsed) = serde_json::from_str::<Value>(text) else {
        return false;
    };
    same(&parsed, expected) && json_tokens(text, false).eq(json_tokens(&parsed.to_string(), false))
}

// Inspect decoded keys and individual messages, even on a single JSON line.
// References to expected failures in descriptions aren't failure reports.
fn unsafe_json(value: &Value) -> bool {
    fn flagged(s: &str, descriptive: bool) -> bool {
        let clean = momo_base::vt::strip_vt_control_characters(s);
        private(&clean)
            || clean.split(['\n', '\r']).any(|line| {
                if descriptive && line.contains("should fail") {
                    static EXPECTED: std::sync::LazyLock<regex::Regex> =
                        std::sync::LazyLock::new(|| {
                            regex::Regex::new(r"\bshould fail\b").expect("expected failure phrase")
                        });
                    return diagnostic(&EXPECTED.replace_all(line, ""), Kind::File);
                }
                diagnostic(line, Kind::File)
            })
    }
    match value {
        Value::Object(fields) => fields.iter().any(|(key, value)| {
            flagged(key, false)
                || match (key.as_str(), value) {
                    ("name" | "description" | "title", Value::String(text)) => flagged(text, true),
                    _ => unsafe_json(value),
                }
        }),
        Value::Array(items) => items.iter().any(unsafe_json),
        Value::String(s) => flagged(s, false),
        _ => false,
    }
}

fn fold_runs(text: &str) -> Option<String> {
    let normalized = text.replace("\r\n", "\n");
    let mut lines = normalized.split_terminator(['\n', '\r']).peekable();
    let mut result = String::new();
    let mut folded = false;
    while let Some(line) = lines.next() {
        let mut count = 1;
        while lines.next_if_eq(&line).is_some() {
            count += 1;
        }
        result.push_str(line);
        if count >= 4 {
            folded = true;
            result.push_str(&format!("\n… ({count} identical lines)"));
        } else {
            for _ in 1..count {
                result.push('\n');
                result.push_str(line);
            }
        }
        if lines.peek().is_some() || normalized.ends_with(['\n', '\r']) {
            result.push('\n');
        }
    }
    folded.then_some(result)
}

fn vitest_pass(line: &str, kind: Kind) -> bool {
    if !matches!(kind, Kind::Check | Kind::Chain) || !line.starts_with("✓ ") {
        return false;
    }
    static PASS: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"^✓ .+ > .+ \d+(?:\.\d+)?(?:ms|s)$").expect("Vitest verbose success")
    });
    PASS.is_match(line)
}

// Recognize Git's unindented, lowercase commit headers and oneline subjects.
fn commit_line(line: &str) -> bool {
    let hash = line
        .strip_prefix("commit ")
        .unwrap_or(line)
        .split(' ')
        .next()
        .unwrap_or("");
    (7..=64).contains(&hash.len()) && hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn passing_test(line: &str) -> bool {
    line.strip_prefix("test ")
        .and_then(|s| s.strip_suffix(" ... ok"))
        .is_some_and(|name| !name.is_empty() && !name.contains(char::is_whitespace))
}

fn summary(line: &str) -> bool {
    line.starts_with("test result: ok.")
        || line.starts_with("Test Files ")
        || line.starts_with("Tests ")
        || line.starts_with("Checked ")
        || line.starts_with("Finished ")
        || line.starts_with("On branch ")
        || line.starts_with("## ")
        || line.starts_with("===") && line.contains(" passed")
}

// Preserve the original line for storage. Only inspect past line numbers
// and occurrence counts when checking diagnostics and secrets.
fn without_numbers(line: &str) -> &str {
    static PREFIX: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"^\s*(?:[0-9]+[:\s]+)+").expect("numeric line prefixes")
    });
    PREFIX.find(line).map_or(line, |m| &line[m.end()..])
}

// Listing tools and Git conflicts can report trouble without a word like
// "error". Keep these rows even when a chain also contains other producers.
fn listing_issue(line: &str) -> bool {
    static ISSUE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"(?ix)
                ^(?:
                    (?:find|ls|pwd|git|rg|grep|head|tail|cat|nl|sed|cut|sort|uniq|wc|tr):
                    | CONFLICT\b
                    | (?:u\s)?(?:DD|AU|UD|UA|DU|AA|UU)\s
                    | unmerged(?:\s|:|$)
                    | (?:both\s(?:modified|added|deleted)|(?:added|deleted)\sby\s(?:us|them))\b
                ) | \b(?:error|fatal|warn(?:ing)?|panic):
                | permission\sdenied | no\ssuch\sfile
                | \bunmerged\s+paths\b",
        )
        .expect("listing diagnostics and unmerged status codes")
    });
    ISSUE.is_match(without_numbers(line))
}

// Only a standalone listing identifies these as names. Recognize ls -l,
// Git's status columns and labels, and bare names or paths. Leave ambiguous
// messages (especially a diagnostic followed by a colon) to the usual check.
fn listing_path(line: &str) -> bool {
    // A blank index or worktree column is significant. "A failure occurred"
    // lacks the separator after the two columns that "A  failure.ts" has.
    static STATUS: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"^(?:[MADRCT][ MADRCT]| [MADRCT]|\?\?|!!|[12]\s[.MADRCT]{2})\s")
            .expect("Git status columns")
    });
    static PATH: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"(?x)^(
                [bcdlps-][rwxStTs-]{9}[@+.]?\s+
                | (?:modified|deleted|new\sfile|renamed|copied|typechange):\s+
                | [\w.@+-]+$
                | (?:[a-zA-Z]:)?[^:\s]*[/\\][^:]*$
            )",
        )
        .expect("listing entry")
    });
    STATUS.is_match(line) || PATH.is_match(line.trim_start())
}

fn diagnostic(raw: &str, kind: Kind) -> bool {
    // A child may write between any two bytes of a passing libtest row.
    if raw.contains("kill: ") || raw.contains("No such process") {
        return true;
    }
    // Only a standalone log identifies the producer of each line. A chain
    // can include a build diagnostic with a hash-like prefix.
    if kind == Kind::History && commit_line(raw) {
        return false;
    }
    let line = raw.trim();
    if line.contains(['×', '✖'])
        || line.contains("FAIL")
        || line.starts_with("<<<<<<< ")
        || line.starts_with(">>>>>>> ")
    {
        return true;
    }
    if passing_test(line)
        || (line.starts_with("test result: ok.")
            && line
                .split(';')
                .nth(1)
                .is_some_and(|s| s.trim() == "0 failed"))
    {
        return false;
    }
    if listing_issue(line) {
        return true;
    }
    let lower = line.to_ascii_lowercase();
    let hard_marker = [
        "stderr",
        "deprecat",
        "경고",
        "⚠",
        "fatal",
        "exception",
        "assertion",
        "traceback",
        "오류",
        "실패",
        " ━━━",
        "--> ",
        "panicked at",
    ]
    .iter()
    .any(|word| lower.contains(word));
    // Only ambiguous words in a timed success row can be part of the test name.
    if !hard_marker
        && !lower.contains("error:")
        && !line.contains("WARN")
        && !line.contains("ERROR")
        && matches!(kind, Kind::Check | Kind::Chain)
        && (vitest_pass(line, kind) || (line.starts_with("✓ ") && line.contains(" tests)")))
    {
        return false;
    }
    let marked = hard_marker
        || ["error", "warn", "fail", "panic"]
            .iter()
            .any(|word| lower.contains(word));
    marked && !(kind == Kind::Listing && listing_path(raw.trim_end()))
}

// Only the preview drops progress and blank rows. Preserve spaces in
// filenames and both git status columns, including in a mixed chain.
fn excerpt(text: &str, kind: Kind, mut header: String, repeat: bool) -> String {
    let mut rows = Vec::new();
    let mut positions = 0;
    let mut passed = 0;
    for line in text.split(['\r', '\n']) {
        let trimmed = line.trim();
        if trimmed.is_empty() || (repeat && !summary(trimmed)) {
            continue;
        }
        positions += 1;
        if passing_test(trimmed) || vitest_pass(trimmed, kind) {
            passed += 1;
            continue;
        }
        let row =
            if kind == Kind::Check || (kind == Kind::Chain && trimmed.starts_with("Checking ")) {
                line.split_ascii_whitespace().collect::<Vec<_>>().join(" ")
            } else {
                line.to_owned()
            };
        if let Some((_, last, previous)) = rows.last_mut()
            && *last + 1 == positions
            && previous == &row
        {
            *last = positions;
        } else {
            rows.push((positions, positions, row));
        }
    }
    let mut gap = false;
    if passed > 0 {
        header.push_str(&format!("\n… {passed} passing test rows"));
    }
    // Select the head and tail by original position, before collapsing runs.
    for (first, last, row) in &rows {
        if *first <= 6 || *last + 8 > positions || summary(row.trim()) {
            if gap {
                header.push_str("\n…");
            }
            gap = false;
            header.push('\n');
            header.push_str(row);
            let count = last - first + 1;
            if count >= 4 {
                header.push_str(&format!("\n… ({count} identical lines)"));
            }
        } else {
            gap = true;
        }
    }
    header
}

/// Search only the anonymous copy. Patterns are literal, even when they
/// contain regexp syntax. Numbering refers to the unmodified archive.
fn search(text: &str, args: &Value, cap: usize) -> Option<String> {
    let query = args["query"].as_str()?;
    if query.trim().is_empty() || query.contains(['\r', '\n']) || query.chars().count() > 256 {
        return None;
    }
    let number = |key: &str, default| match args.get(key) {
        None => Some(default),
        Some(value) => usize::try_from(value.as_u64()?).ok(),
    };
    let start = number("start_line", 1)?;
    let end = number("end_line", usize::MAX)?;
    let context = number("context_lines", 2)?;
    let limit = number("max_bytes", cap)?.min(cap);
    if start == 0 || end < start || context > 20 || limit < 32 {
        return None;
    }
    let sensitive = match args.get("case_sensitive") {
        None => false,
        Some(value) => value.as_bool()?,
    };
    let matcher = regex::RegexBuilder::new(&regex::escape(query))
        .case_insensitive(!sensitive)
        .build()
        .ok()?;
    let lines = text
        .lines()
        .skip(start - 1)
        .take(end - start + 1)
        .map(momo_base::vt::strip_vt_control_characters)
        .collect::<Vec<_>>();
    const CUT: &str = "\n[truncated]";
    let mut result = String::new();
    let mut next = 0;
    for (index, line) in lines.iter().enumerate() {
        let Some(hit) = matcher.find(line) else {
            continue;
        };
        let first = next.max(index.saturating_sub(context));
        let last = (index + context + 1).min(lines.len());
        // Drop leading context when it would crowd the first hit out.
        let first = if result.is_empty()
            && lines[first..index]
                .iter()
                .map(|line| line.len() + 12)
                .sum::<usize>()
                + hit.end()
                + 12
                + CUT.len()
                > limit
        {
            index
        } else {
            first
        };
        if next != 0 && first > next {
            result.push_str("…\n");
        }
        for (offset, row) in lines[first..last].iter().enumerate() {
            let n = start + first + offset;
            let initial = result.is_empty() && first == index;
            result.push_str(&format!("{n}: "));
            if initial && hit.end() + result.len() + CUT.len() > limit {
                result.push('…');
                result.push_str(&row[hit.start()..]);
            } else {
                result.push_str(row);
            }
            result.push('\n');
            if result.len() > limit {
                result.truncate(result.floor_char_boundary(limit - CUT.len()));
                result.push_str(CUT);
                return Some(result);
            }
        }
        next = last;
    }
    if result.is_empty() {
        result.push_str("[no matches]");
    }
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn verbose_vitest_names_are_not_diagnostics() {
        let raw = format!("{} Test Files  1 passed (1)\n Tests  100 passed (100)\n",
            " ✓ |unit| src/a.test.ts > reports failure or error 3ms\n ✓ src/b.spec.ts > handles warning and panic 0ms\n".repeat(50));
        for command in [
            "bunx vitest run --reporter=verbose",
            "cargo check && vitest run",
        ] {
            let archive = Archive::default();
            let short = archive.shorten(command, &raw, false).await.unwrap();
            assert!(short.contains("100 passing test rows") && short.contains("100 passed"));
            let id = archive.files.relock().front().unwrap().id.clone();
            assert_full_read(&archive, &id, &raw).await;
        }
        for issue in [
            "warning: unused",
            "WARN notice",
            "TypeError: invalid",
            "panicked at line 2",
            "stderr",
            "× broken",
            "✖",
            "FAIL",
            "⚠",
            "Error: bad input",
            "panic: broken",
        ] {
            let archive = Archive::default();
            let log = format!("{raw} ✓ src/a.test.ts > {issue} 5ms\n   continuation\n");
            assert!(archive.shorten("vitest run", &log, false).await.is_none());
            assert!(archive.files.relock().is_empty());
        }
    }

    #[tokio::test]
    async fn expected_failure_text_never_masks_json_warnings_or_keys() {
        let mut hidden = Vec::new();
        for field in [
            json!({"note":"deprecated API; requests should fail after 2027-01"}),
            json!({"message":"deprecated option should fail"}),
            json!({"deprecated flag should fail":true}),
            json!({"description":"deprecated option (should fail)"}),
            json!({"title":"warning: this should fail"}),
            json!({"name":"this should fail on deprecated API"}),
            json!({"description":"should failure be ignored?"}),
            json!({"should fail":true}),
            json!({"message":"this should fail"}),
            json!({"name":["this should fail"]}),
        ] {
            let raw = serde_json::to_string_pretty(&vec![&field; 200]).unwrap();
            assert!(raw.len() >= MIN_BYTES);
            let archive = Archive::default();
            for _ in 0..2 {
                let replacement = archive.shorten("cat response.json", &raw, false).await;
                if replacement.is_some() || !archive.files.relock().is_empty() {
                    hidden.push(field);
                    break;
                }
            }
        }
        assert!(hidden.is_empty(), "{hidden:?}");
    }

    #[tokio::test]
    async fn full_json_above_excerpt_limit_preserves_values_and_net_receipt() {
        let value = json!({"cases": vec![json!({
            "description":"invalid option (should fail)",
            "name":"blank input should fail",
            "title":"should fail when missing",
            "text":" a  b 🐈 ", "n":42
        }); 200]});
        let raw = serde_json::to_string_pretty(&value).unwrap();
        for command in [
            "cat file",
            "cat file | head",
            "gh pr list --json title",
            "curl https://example.test",
            "jq . file",
        ] {
            let archive = Archive::default();
            let short = archive.shorten(command, &raw, false).await.expect(command);
            assert!(short.starts_with(&format!("[saved {:6} B] ", raw.len() - short.len())));
            let body = short.split_once('\n').unwrap().1;
            assert!(body.len() > MAX_EXCERPT);
            assert_eq!(serde_json::from_str::<Value>(body).unwrap(), value);
            assert_eq!(body, value.to_string());
            let id = archive.files.relock().front().unwrap().id.clone();
            assert_full_read(&archive, &id, &raw).await;
            let stats: Value =
                serde_json::from_str(&archive.call(&json!({"stats":true})).await.unwrap()).unwrap();
            assert_eq!(
                stats.as_object().unwrap().values().next().unwrap()["savedBytes"],
                raw.len() - short.len()
            );
        }
        // The CLI enables serde_json's arbitrary_precision in workspace builds.
        // Only a lossless round trip may shorten this integer.
        let archive = Archive::default();
        let field = r#""id":184467440737095516161"#;
        let input = format!(r#"{{{field},"values":{raw}}}"#);
        if let Some(short) = archive.shorten("cat file", &input, false).await {
            let body = short.split_once('\n').unwrap().1;
            assert_eq!(body, format!(r#"{{{field},"values":{value}}}"#));
            let id = archive.files.relock().front().unwrap().id.clone();
            assert_full_read(&archive, &id, &input).await;
        } else {
            assert!(archive.files.relock().is_empty());
        }

        for fields in [
            r#""id":1,"id":2"#,
            r#""id":"\u0061""#,
            r#""warning":"details""#,
        ] {
            let archive = Archive::default();
            let input = format!(r#"{{{fields},"values":{raw}}}"#);
            assert!(
                archive.shorten("cat file", &input, false).await.is_none(),
                "{fields}"
            );
            assert!(archive.files.relock().is_empty(), "{fields}");
        }
        let archive = Archive::default();
        assert!(
            archive
                .shorten("cat file", &value.to_string(), false)
                .await
                .is_none()
        );
        assert!(
            archive
                .shorten("cat file", &format!("{raw}junk"), false)
                .await
                .is_none()
        );
    }

    #[tokio::test]
    async fn direct_stdout_json_keeps_the_complete_value_and_original_report() {
        let rows = vec![json!({"text":" a  b 🐈 ", "nested":[42, true, null]}); 150];
        for (command, value) in [
            ("jq . file", json!({"rows":rows})),
            ("cat file", json!(rows)),
            ("cargo test", json!(rows)),
        ] {
            let raw = format!(
                "exit_code: 0\nstdout:\n  {}\n",
                serde_json::to_string_pretty(&value).unwrap()
            );
            let archive = Archive::default();
            let short = archive.shorten(command, &raw, true).await.expect(command);
            assert!(short.len() < raw.len());
            assert!(short.starts_with(&format!("[saved {:6} B] ", raw.len() - short.len())));
            let (receipt, body) = short.split_once('\n').unwrap();
            let id = archive.files.relock().front().unwrap().id.clone();
            assert!(receipt.contains(&format!("read_file path={PREFIX}{id}")));
            assert_eq!(body, value.to_string());
            assert_full_read(&archive, &id, &raw).await;
            eprintln!(
                "direct stdout JSON ({command}): {} -> {} B",
                raw.len(),
                short.len()
            );
        }
    }

    #[tokio::test]
    async fn direct_stdout_json_requires_a_clean_successful_report_and_lossless_tokens() {
        let rows = serde_json::to_string_pretty(&vec![42; 900]).unwrap();
        let report = |body: &str| format!("exit_code: 0\nstdout:\n{body}\n");
        let mut rejected = vec![
            format!("exit_code: 1\nstdout:\n{rows}\n"),
            format!("exit_code: 0\nstderr:\n{rows}\n"),
            format!("exit_code: 0\nstdout: {rows}\n"),
            format!("{}stderr:\nnotice\n", report(&rows)),
            format!("{}[stdout truncated at 4096 bytes]\n", report(&rows)),
            report(&format!("{rows}\nextra")),
            report(&rows[..rows.len() - 1]),
        ];
        for fields in [
            r#""id":1,"id":2"#,
            r#""warning":"details""#,
            r#""nested":{"error":"details"}"#,
            r#""message":"Authorization: Basic Zm9vOmJhcg==""#,
            r#""message":"password=synthetic""#,
        ] {
            rejected.push(report(&format!(r#"{{{fields},"rows":{rows}}}"#)));
        }
        for (index, raw) in rejected.iter().enumerate() {
            assert!(raw.len() >= MIN_BYTES);
            for command in ["jq . file", "cat file", "cargo test"] {
                let archive = Archive::default();
                for _ in 0..2 {
                    assert!(
                        archive.shorten(command, raw, true).await.is_none(),
                        "{command} {index}"
                    );
                    assert!(archive.files.relock().is_empty(), "{command} {index}");
                }
            }
        }
        assert!(json_body(&format!("prefix\n{}", report(&rows)), true).is_none());
        // A provider CLI's stdout can itself contain a report-like string.
        let archive = Archive::default();
        assert!(
            archive
                .shorten("jq . file", &report(&rows), false)
                .await
                .is_none()
        );

        // Some workspace builds enable serde_json's arbitrary_precision.
        let number = "1.23456789012345678901234567890";
        let raw = report(&format!(r#"{{"id":{number},"rows":{rows}}}"#));
        if let Some(short) = archive.shorten("jq . file", &raw, true).await {
            assert!(short.contains(&format!(r#""id":{number},"#)));
            let id = archive.files.relock().front().unwrap().id.clone();
            assert_full_read(&archive, &id, &raw).await;
        } else {
            assert!(archive.files.relock().is_empty());
        }
    }

    #[tokio::test]
    async fn identical_runs_keep_counts_boundaries_and_original() {
        for command in ["cat build.log", "cargo check"] {
            let raw = format!(
                "begin\n{}middle\n{}done\n",
                "progress 🐾\r".repeat(350),
                "progress 🐾\n".repeat(4)
            );
            let archive = Archive::default();
            let short = archive.shorten(command, &raw, false).await.expect(command);
            assert!(
                short.contains("… (350 identical lines)")
                    && short.contains("… (4 identical lines)")
            );
            assert_eq!(short.matches("progress").count(), 2);
            let id = archive.files.relock().front().unwrap().id.clone();
            assert!(short.contains(&id));
            assert_full_read(&archive, &id, &raw).await;
        }
    }

    #[tokio::test]
    async fn first_patch_and_sensitive_runs_never_write_files() {
        let rows = "repeated line\n".repeat(500);
        for (command, marker) in [
            ("git diff", ""),
            ("cargo check", "@@ -2 +3 @@"),
            ("cat file", "diff --git a/x b/x"),
        ] {
            let archive = Archive::default();
            assert!(
                archive
                    .shorten(command, &format!("{marker}\n{rows}"), false)
                    .await
                    .is_none()
            );
            assert!(archive.files.relock().is_empty());
        }
        for marker in [
            "warning: review\n  continuation",
            "<<<<<<< HEAD",
            "CONFLICT (content): x",
            "UU src/x",
            "Authorization: Basic Zm9vOmJhcg==",
            "password=synthetic",
            &format!("MOMO_SESSION_LEASE={}", "ab".repeat(32)),
        ] {
            for raw in [
                format!("{marker}\n").repeat(400),
                serde_json::to_string_pretty(&vec![marker; 400]).unwrap(),
            ] {
                for command in ["curl https://example.test", "cat file", "cargo check"] {
                    let archive = Archive::default();
                    for _ in 0..2 {
                        assert!(
                            archive.shorten(command, &raw, false).await.is_none(),
                            "{command}: {marker}"
                        );
                    }
                    assert!(archive.files.relock().is_empty(), "{command}: {marker}");
                }
            }
        }
    }

    async fn assert_full_read(archive: &Archive, id: &str, raw: &str) {
        let args = json!({"id":id,"start_line":1,"end_line":raw.lines().count()});
        assert_eq!(archive.call(&args).await.as_deref(), Some(raw));
    }

    #[tokio::test]
    async fn lookup_repeats_and_explicit_queries_preserve_first_and_changed_reads() {
        let raw = format!(
            "{}needle here\n{}",
            "row 1\nrow 2\n".repeat(700),
            "end 1\nend 2\n".repeat(600)
        );
        for command in [
            "nl -ba file.rs",
            "sed -n '15,300p' src/lib.rs",
            "head -n 300 file",
            "tail -300 file",
            "cd src && pwd && nl -ba a && sed -n 1,200p b && tail -n 100 c",
            "rg -n foo src && cat file && grep bar file",
            "nl -ba a | head",
            "rg -n needle src | head -n 200 | tail -100",
            "cat file | nl -ba",
            "sed -n '1,200p' file | rg line | sed -n '2,40p'",
            "cd src && pwd && head a | grep -i needle && tail b | cut -d: -f1 | sort -u | uniq -c | wc -l",
            "git status --short | sort && grep abc file | tr a b",
        ] {
            let archive = Archive::default();
            assert!(archive.shorten(command, &raw, false).await.is_none());
            assert!(
                archive
                    .shorten(command, &format!("{raw}changed"), false)
                    .await
                    .is_none()
            );
            let repeat = archive.shorten(command, &raw, false).await.expect(command);
            assert!(repeat.contains("Same output") && repeat.len() < raw.len() / 10);
            let archive = Archive::default();
            let args = json!({"command":command,"result":{"exit_code":0,"output":raw},
                "query":"NEEDLE","context_lines":0});
            for _ in 0..2 {
                let found = archive.call(&args).await.expect(command);
                assert!(found.contains("1401: needle here") && found.len() < raw.len() / 10);
            }
            let broad = archive
                .call(
                    &json!({"command":command,"result":{"exit_code":0,"output":raw},"query":"row"}),
                )
                .await
                .unwrap();
            assert!(broad.contains("[truncated]") && broad.len() <= MAX_EXCERPT);
            let id = archive.files.relock().front().unwrap().id.clone();
            assert_full_read(&archive, &id, &raw).await;
        }
    }

    #[tokio::test]
    async fn lookup_filters_never_override_unsafe_shell_review_or_diagnostics() {
        let rows = "source line\n".repeat(500);
        for command in [
            "sed -n '1,2w output' a",
            "sed -n '1e' a",
            "sed -n '1p' -f script a",
            "rg --pre helper foo src && head x",
            "tail -f file",
            "nl -ba a | head | tee out",
            "cat a && cargo test",
            "cat a && git diff",
            "git diff",
            "git log -p",
            "diff a b",
            "rg a && rm b",
        ] {
            let archive = Archive::default();
            let args =
                json!({"command":command,"result":{"exit_code":0,"output":rows},"query":"missing"});
            assert!(archive.call(&args).await.is_none(), "{command}");
            assert!(archive.files.relock().is_empty(), "{command}");
        }
        for result in [
            json!({"exit_code":1,"output":rows}),
            json!({"exit_code":0,"session_id":7,"output":rows}),
        ] {
            let archive = Archive::default();
            assert!(
                archive
                    .call(&json!({"command":"cat file","result":result,"query":"source"}))
                    .await
                    .is_none()
            );
            assert!(archive.files.relock().is_empty());
        }
        for marker in [
            "warning: see details\n  continued",
            "test broken ... FAILED",
            "w\x1b[31marning: synthetic",
            "pass\x1b[31mword=synthetic",
            "password=synthetic",
            "diff --git a/x b/x",
            "--- a/file\n+++ b/file\n@@ -1 +1 @@",
            "kill: 29: No such process",
            "find: unknown predicate",
            "UU src/index.ts",
        ] {
            let archive = Archive::default();
            let raw = format!("{rows}{marker}\n{rows}");
            let args = json!({"command":"cat a && head b","result":{"exit_code":0,"output":raw},"query":"missing"});
            for _ in 0..2 {
                assert!(archive.call(&args).await.is_none(), "{marker}");
            }
            assert!(archive.files.relock().is_empty());
        }
    }

    #[tokio::test]
    async fn pipeline_listings_shorten_and_reopen_the_exact_result() {
        for command in [
            "find src -maxdepth 3 | sort",
            "ls -la | head -100 && pwd",
            "git status --porcelain | grep src",
            "git log --oneline -n 200 | grep fix",
        ] {
            let archive = Archive::default();
            let raw = "abcdef1 fix: path/to/component.rs\n".repeat(160);
            let first = archive.shorten(command, &raw, false).await.expect(command);
            assert!(first.len() < raw.len() / 3);
            let repeat = archive.shorten(command, &raw, false).await.expect(command);
            assert!(repeat.contains("Same output"));
            let id = archive.files.relock().front().unwrap().id.clone();
            assert_full_read(&archive, &id, &raw).await;
        }
    }

    #[test]
    fn pipeline_filters_must_read_only_stdin() {
        let accepted = [
            "ls | grep fail app.log",
            "find src | rg warn app.log",
            "find src | grep -r fail .",
            "find src | cut -d: -f1 app.log",
            "ls | wc -l app.log",
            "git log --oneline | grep -R fail",
            "ls | grep --recursive fail",
            "ls | grep -ifpatterns fail",
            "ls | grep --file=patterns",
            "ls | rg --files",
            "ls | rg -f patterns",
            "ls | rg --file=patterns warn",
            "ls | wc --files0-from=paths",
            "ls | cut -d : -f 1 app.log | wc -l",
            "pwd && ls | grep -e fail app.log",
        ]
        .into_iter()
        .filter(|command| classify(command) != Kind::ComplexShell)
        .collect::<Vec<_>>();
        assert!(accepted.is_empty(), "unexpectedly accepted {accepted:?}");
        for command in [
            "ls | grep fix",
            "ls | grep -ivnEwc 'some text'",
            "ls | grep -F fix",
            "ls | rg -inFwc fix",
            "find src | cut -d/ -f1",
            "find src | cut -d / -f 1,3-5",
            "ls | wc",
            "ls | wc -l",
            "ls | wc -wc -m",
        ] {
            assert!(classify(command) == Kind::Listing, "{command}");
        }
    }

    #[test]
    fn pipeline_rejects_the_entire_chain_on_any_unsafe_stage() {
        for command in [
            "cargo check | tail",
            "cargo check && ls | sort",
            "ls | sort && rm file",
            "git diff | head",
            "git show | tail",
            "git log -p | grep foo",
            "git log --output=out | head",
            "git status -sv | head",
            "rg --pre=helper foo | head",
            "cat a | rg --pre helper foo",
            "cat a | rg -z foo",
            "rg --hostname-bin=helper foo | head",
            "find src -exec helper + | head",
            "find src -delete | sort",
            "cat a | sort -uoout",
            "ls | sort --output=out",
            "ls | sort --compress-program=x",
            "cat a | uniq - out",
            "ls | sed -n 1wout",
            "ls | sed -n 1e",
            "ls | unknown | head",
            "ls | tee file",
            "ls | head >out",
            "ls <file | sort",
            "ls | head >>out",
            "ls 2>&1 | head",
            "ls | sort && pwd 2>&1",
            "ls | head $(pwd)",
            "ls | head `pwd`",
            "ls | sort; pwd",
            "ls || head",
            "ls | | head",
            "ls |",
            "| head",
            "ls |& head",
            "ls | head\npwd",
        ] {
            assert!(classify(command) == Kind::ComplexShell, "{command}");
        }
        assert!(!super::super::shell_commands::read_only_command(
            "ls | head"
        ));
    }

    #[tokio::test]
    async fn pipeline_protected_output_is_never_saved_or_linked() {
        let rows = "abcdef1 fix: src/example.rs\n".repeat(175);
        for marker in [
            "warning: unused\n  --> lib.rs:5\n    continued",
            "stderr | src/a.test.ts > setup\n    at setup:1",
            "src/a.ts:5 lint/something ━━━\n    continued",
            "kill: 17: No such process",
            "grep: invalid option",
            "sort: cannot read",
            "UU src/file",
            "     1\tUU src/file",
            "21:both modified: src/file",
            "    13\tAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
            "CONFLICT (content): Merge conflict in src/file",
            "password=synthetic",
            "diff --git a/x b/x",
            "@@ -2 +2 @@",
        ] {
            let raw = format!("{rows}{marker}\n{rows}");
            for command in [
                "cat a | nl -ba",
                "git status | sort",
                "git log --oneline | head",
            ] {
                let archive = Archive::default();
                for _ in 0..2 {
                    assert!(
                        archive.shorten(command, &raw, false).await.is_none(),
                        "{command}: {marker}"
                    );
                    let args = json!({"command":command,"result":{"exit_code":0,"output":raw},"query":"missing"});
                    assert!(archive.call(&args).await.is_none(), "{command}: {marker}");
                }
                assert!(archive.files.relock().is_empty());
            }
        }
        let archive = Archive::default();
        let args = json!({"command":"ls | sort","result":{"exit_code":1,"output":rows}});
        assert!(archive.call(&args).await.is_none());
        assert!(archive.files.relock().is_empty());
    }

    #[tokio::test]
    async fn unbounded_archive_reads_guide_both_clients_to_a_range() {
        let raw = format!("{}last line\n", "한글 🐈\n".repeat(4000));
        for direct in [false, true] {
            let archive = Archive::default();
            archive.shorten("cargo test", &raw, direct).await.unwrap();
            let id = archive.files.relock().front().unwrap().id.clone();
            let args = if direct {
                json!({"path":format!("{PREFIX}{id}")})
            } else {
                json!({"id":id})
            };
            let read = archive.read(&id, &args).await.unwrap();
            assert!(archive.call(&json!({"id":id,"command":"cargo test","result":{"exit_code":1,"output":"failed"}})).await.is_none());
            assert!(
                read.len() <= MAX_EXCERPT
                    && read.contains("start_line")
                    && read.contains("end_line")
            );
            assert_eq!(read.contains("query"), !direct);
            assert_eq!(
                archive
                    .read(&id, &json!({"start_line":4001,"end_line":4001}))
                    .await
                    .unwrap(),
                "last line\n"
            );
        }
    }

    #[tokio::test]
    async fn kill_diagnostics_survive_even_when_interleaved_with_passing_test_rows() {
        for issue in [
            "kill: 17: No such process",
            "test foo ... kill: 42: Operation not permitted ... ok",
            "test foo ... warning: unexpected message ... ok",
            "test fo okill: (12) - No such process\no ... ok",
        ] {
            let archive = Archive::default();
            let rows = "test module::test ... ok\n".repeat(150);
            let raw = format!("{rows}{issue}\n{rows}");
            for _ in 0..2 {
                assert!(
                    archive.shorten("cargo test", &raw, false).await.is_none(),
                    "{issue}"
                );
            }
            assert!(archive.files.relock().is_empty());
        }
    }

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
        assert_full_read(&archive, &id, &raw).await;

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
            let raw = format!("log {i}\n{}", "some output\nother output\n".repeat(250));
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
                    let output =
                        format!("file {i} {j}\n{}", "source line\nnext line\n".repeat(200));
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
    async fn build_logs_utf8_repeat_and_private_reread() {
        let archive = Archive::default();
        for (command, row, middle) in [
            ("cargo test", "test little_check ... ok", "halfway progress"),
            (
                "cd native/momo && bun run build 2>&1",
                "compiling component",
                "중간에만 있는 내용 🐾",
            ),
            (
                "cargo clippy",
                "checking component",
                "Checking another crate",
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
            assert!(!short.contains(middle));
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
            assert_full_read(&archive, &id, &raw).await;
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
            assert_full_read(&archive, &id, &raw).await;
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
        let raw = "source line\nnext line\n".repeat(250);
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
        let raw = "가🐾 private content\nother content\n".repeat(150);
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
            "cd src && cargo test && git log",
        ] {
            let archive = Archive::default();
            for _ in 0..2 {
                assert!(archive.shorten(command, &raw, false).await.is_none());
            }
            assert!(archive.files.relock().is_empty());
        }
        let archive = Archive::default();
        for command in [
            "rg needle src && cat file",
            "bunx vitest run; git diff",
            "cat a | grep b",
            "cat $(pwd)",
            "rg needle src\ncat file",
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
            assert!(
                Archive::default()
                    .shorten(&command, &raw, false)
                    .await
                    .is_none()
            );
        }
    }

    #[tokio::test]
    async fn keeps_symbol_only_warning_in_the_middle() {
        let raw = format!(
            "{}⚠  unused import\n{}",
            "checking\n".repeat(400),
            "done\n".repeat(300)
        );
        assert!(
            Archive::default()
                .shorten("cargo clippy", &raw, false)
                .await
                .is_none()
        );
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
        assert!(archive.shorten("cargo build", &raw, false).await.is_none());
        assert!(archive.shorten("git diff", &raw, false).await.is_none());
        let many = "checking component\nwarning: see details\n".repeat(500);
        assert!(
            archive
                .shorten("cargo clippy", &many, false)
                .await
                .is_none()
        );
        assert!(archive.shorten("git log", &many, false).await.is_none());
        assert!(archive.shorten("git log", &many, false).await.is_none());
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
            (
                "sed -n '3,35w other' sample",
                json!({"output":raw,"exit_code":0}),
            ),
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
            .save(&raw, false, Kind::Check, false, None, || {
                Err(std::io::ErrorKind::PermissionDenied.into())
            })
            .map(|p| p.text)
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
            .save(
                &"line\n".repeat(900),
                false,
                Kind::Check,
                false,
                None,
                || Ok(file),
            )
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

    #[tokio::test]
    async fn chain_of_checks_and_listings_compacts_progress_without_changing_the_archive() {
        let raw = format!(
            "head\n{}tail\n",
            "\x1b[32m Checking   crate\x1b[0m\r\n\n".repeat(300)
        );
        for command in [
            "cd 'a b' && git status --short && cargo check 2>&1 && cargo clippy",
            "git -C repo status -sb",
            "ls -la && find src -type f",
            "biome check src && pytest -q && vitest run",
            "bun run test:unit && npm run lint:ci && pnpm check:types && yarn build",
        ] {
            let archive = Archive::default();
            let short = archive.shorten(command, &raw, false).await.expect(command);
            assert!(short.contains("head") && short.contains("tail"));
            assert_eq!(short.matches("Checking").count(), 1);
            if command.contains("cargo") {
                assert!(short.contains("Checking crate"));
            }
            assert!(!short.contains(['\x1b', '\r']) && !short.contains("\n\n"));
            assert!(short.starts_with(&format!("[saved {:6} B] ", raw.len() - short.len())));
            let id = archive.files.relock().front().unwrap().id.clone();
            assert_full_read(&archive, &id, &raw).await;
        }
    }

    #[tokio::test]
    async fn query_reads_literal_matches_once_with_context_and_counts_only_returned_bytes() {
        let archive = Archive::default();
        let raw = format!(
            "{}before\n고양이.[A]\n고양이.[a]\nafter\n{}",
            "first\n".repeat(500),
            "end\n".repeat(500)
        );
        let short = archive.shorten("cargo test", &raw, false).await.unwrap();
        let id = archive.files.relock().front().unwrap().id.clone();
        let result = archive
            .call(&json!({"id":id,"query":"고양이.[a]","context_lines":1}))
            .await
            .unwrap();
        assert_eq!(
            result.len(),
            "501: before\n502: 고양이.[A]\n503: 고양이.[a]\n504: after\n".len()
        );
        assert_eq!(
            result,
            "501: before\n502: 고양이.[A]\n503: 고양이.[a]\n504: after\n"
        );
        let stats: Value =
            serde_json::from_str(&archive.call(&json!({"stats":true})).await.unwrap()).unwrap();
        assert_eq!(stats["check"]["reads"], 1);
        assert_eq!(stats["check"]["readBytes"], result.len());
        assert_eq!(stats["check"]["savedBytes"], raw.len() - short.len());
    }

    #[tokio::test]
    async fn only_whitelisted_producers_may_share_an_excerpt() {
        let archive = Archive::default();
        let raw = "checking component\n".repeat(300);
        for command in [
            "cd repo && git status && git diff",
            "git diff && cargo test",
            "git status -vv && cargo check",
            "git status && git log -p",
            "git status && git log -L 2,10:lib.rs",
            "cd 'a && b' && cargo check",
            "cargo check &&",
            "&& ls",
            "ls && && pytest",
            "cargo check || cargo test",
            "git status; cargo test",
            "ls | cat",
            "cd $repo && ls",
            "ls && echo hi",
            "ls && find src -delete",
            "find . -execdir helper +",
            "git status && npm run deploy",
            "ls > file",
            "cargo check\ncargo test",
            "ls && git status 2>&1 > file",
            "pytest $(pwd)",
        ] {
            for _ in 0..2 {
                assert!(
                    archive.shorten(command, &raw, false).await.is_none(),
                    "{command}"
                );
            }
        }
        assert!(archive.files.relock().is_empty());
        assert!(super::super::shell_commands::plain_words("ls && ls").is_none());
        assert!(!super::super::shell_commands::read_only_command("ls && ls"));
    }

    #[tokio::test]
    async fn regression_hex_like_diagnostics_survive_in_chains_and_history() {
        let archive = Archive::default();
        let rows = "a1b2c3d build: check sources\n".repeat(160);
        for command in ["git status && cargo check", "git log --oneline"] {
            for diagnostic in [
                "dead code warning: unused function",
                "Added warning: deprecated option",
                "1234 error: invalid input",
                "2026 warning: changed default",
                "ABCDEF0 warning: uppercase prefix",
                "    deadbee warning: indented message",
            ] {
                let raw = format!("{rows}{diagnostic}\n  more detail\n{rows}");
                for _ in 0..2 {
                    assert!(
                        archive.shorten(command, &raw, false).await.is_none(),
                        "{command}: {diagnostic}"
                    );
                }
            }
        }
        let raw = format!("{rows}deadbee fix: preserve warning text\n{rows}");
        assert!(
            archive
                .shorten("git log --oneline && cargo test", &raw, false)
                .await
                .is_none()
        );
        assert!(archive.files.relock().is_empty());
        assert!(
            archive
                .shorten("git log --oneline", &raw, false)
                .await
                .is_some()
        );
    }

    #[tokio::test]
    async fn listing_paths_with_diagnostic_words_shorten_and_reread_verbatim() {
        for (command, paths) in [
            (
                "find src -maxdepth 3",
                "src/renderer/components/common/PanelErrorBoundary.tsx\nsrc/shared/preload-failure.ts\nsrc/lib/toastError\n",
            ),
            (
                "ls",
                "error.ts\nwarning.ts\npanic-handler\nerrors\nwarning\n",
            ),
            (
                "ls -la",
                "drwxr-xr-x  2 user staff 64 Dec 20 12:00 errors\n",
            ),
            ("pwd", "/project/failing-tests\nC:\\project\\error logs\n"),
            (
                "git status --short",
                " M src/error.ts\n?? error-log.txt\nM  src/old warning.ts\n",
            ),
            (
                "git status --porcelain",
                " M src/error.ts\nA  src/error.ts\n?? error.log\n!! warn.log\n",
            ),
            (
                "git status --porcelain=v2",
                "1 .M N... 100644 100644 100644 abc def src/error.ts\n",
            ),
            ("git status", "\tmodified:   src/warning.ts\n"),
        ] {
            let archive = Archive::default();
            let raw = paths.repeat(MIN_BYTES / paths.len() + 1);
            let args = json!({"command":command,"result":{"exit_code":0,"output":raw}});
            let short = archive.call(&args).await.expect(command);
            assert!(
                short.len() < raw.len() && short.contains(paths.trim_end()),
                "{command}"
            );
            let id = archive.files.relock().front().unwrap().id.clone();
            assert_full_read(&archive, &id, &raw).await;
        }
    }

    #[tokio::test]
    async fn listing_diagnostics_and_conflicts_keep_the_full_output_on_repeats() {
        let archive = Archive::default();
        let paths = "src/renderer/components/common/file.ts\n".repeat(60);
        for (command, issue) in [
            ("find src", "find: src/private: Permission denied"),
            ("find src", "find: unknown predicate"),
            ("ls", "ls: missing: No such file or directory"),
            ("ls", "ls: cannot access 'src'"),
            ("pwd", "pwd: cannot determine current directory"),
            ("ls", "Permission denied"),
            ("find src", "No such file or directory"),
            ("git status", "git: unable to read index"),
            ("git status", "fatal: not a git repository"),
            ("git status", "error: unable to read tree"),
            ("git status --short", "A failure occurred"),
            ("git status --porcelain", "A fatal error occurred"),
            ("ls", "! error occurred"),
            ("find src", "? warning"),
            ("ls", "⚠ unusual permissions"),
            ("find src", "src/x.ts:7: error: bad input"),
            (
                "git status",
                "\x1b[33mwarning:\x1b[0m unable to access file",
            ),
            ("git status", "Unmerged paths:"),
            ("git status", "\tboth modified:   src/index.ts"),
            ("git status --short", "UU src/index.ts"),
            (
                "git status --porcelain=v2",
                "u AA N... 100644 100644 100644",
            ),
            ("ls", "password=synthetic"),
            ("ls && cargo test", "src/error.ts"),
            ("git status && cargo build", "warning: unused import"),
            ("find src && cargo check", "find: unknown predicate"),
        ] {
            let raw = format!("{paths}{issue}\n{paths}");
            for _ in 0..2 {
                assert!(
                    archive.shorten(command, &raw, false).await.is_none(),
                    "{issue}"
                );
            }
        }
        assert!(archive.files.relock().is_empty());
    }

    #[tokio::test]
    async fn regression_status_verbose_abbreviations_keep_the_first_output() {
        let raw = "modified: path/to/file\n".repeat(200);
        for flag in ["--v", "--ve", "--ver", "--verb", "--verbose", "-vv"] {
            let command = format!("git status {flag}");
            assert!(matches!(classify(&command), Kind::Review), "{command}");
            let archive = Archive::default();
            assert!(archive.shorten(&command, &raw, false).await.is_none());
            assert!(
                archive
                    .shorten(&command, &raw, false)
                    .await
                    .unwrap()
                    .contains("Same output")
            );
        }
    }

    #[tokio::test]
    async fn regression_status_with_implicit_patch_keeps_first_and_changed_output() {
        for command in ["git status", "cd repo && git status && cargo check"] {
            for marker in ["diff --git ", "\x1b[1mdiff --gi\x1b[0mt "] {
                let archive = Archive::default();
                let raw = format!(
                    "On branch dev\n{}{marker}a/x b/x\n-old\n+new\n{}",
                    "modified: path/to/file\n".repeat(200),
                    "+more\n".repeat(200)
                );
                assert!(
                    archive.shorten(command, &raw, false).await.is_none(),
                    "{command}"
                );
                let changed = raw.replace("+new", "+changed");
                assert!(archive.shorten(command, &changed, false).await.is_none());
                let repeat = archive.shorten(command, &raw, false).await.unwrap();
                assert!(repeat.contains("Same output"));
                let id = archive.files.relock().front().unwrap().id.clone();
                assert_full_read(&archive, &id, &raw).await;
            }
        }
    }

    #[tokio::test]
    async fn listings_and_chains_never_hide_the_first_patch_or_change_status_columns() {
        let archive = Archive::default();
        let raw = format!(
            " M two  spaces.rs\n{}?? new file\n",
            "A  another.rs\n".repeat(400)
        );
        let short = archive
            .shorten("git status --short", &raw, false)
            .await
            .unwrap();
        assert!(short.contains("\n M two  spaces.rs\n") && short.contains("?? new file"));
        let history = "a1b2c3d fix: preserve messages\n".repeat(200);
        for command in [
            "git log --oneline -200",
            "cd repo && git status && git log --oneline",
        ] {
            assert!(archive.shorten(command, &history, false).await.is_some());
        }
        for command in ["git log -p", "git diff"] {
            assert!(archive.shorten(command, &history, false).await.is_none());
            assert!(
                archive
                    .shorten(command, &history, false)
                    .await
                    .unwrap()
                    .contains("Same output")
            );
        }
        let log = "commit 1234abcd\nAuthor: Example\n\n    build components\n\n".repeat(160);
        let preview = archive.shorten("git log", &log, false).await.unwrap();
        assert!(preview.contains("commit 1234abcd") && preview.len() < log.len() / 5);
    }

    #[tokio::test]
    async fn ansi_and_repeated_rows_cannot_hide_warnings_secrets_or_failures() {
        let archive = Archive::default();
        let progress = "    Checking   crate\r".repeat(300);
        let command = "git status && cargo check && bunx vitest run";
        for marker in [
            "wa\x1b[33mrning:\x1b[0m remove this\n  --> src/lib.rs:32\n   |     ^",
            "\x1b[33m⚠\x1b[0m unused variable",
            "src/a.ts:5:6 lint/x ━━━\n   5 │ msg\n   │ ^^^",
            "stde\x1b[0mrr | file.ts > test\nreason\n    at file.ts:50:3",
            "pass\x1b[31mword=synthetic",
            "Authorization: Ba\x1b[0msic Zm9vOmJhcg==",
            "\x1b[32m0123456789abcdef0123456789abcdef01234567\x1b[0m",
            "\x1b]8;;password=synthetic\x07link\x1b]8;;\x07",
        ] {
            let raw = format!("{progress}{marker}\n{progress}");
            for _ in 0..2 {
                assert!(
                    archive.shorten(command, &raw, false).await.is_none(),
                    "{marker}"
                );
            }
        }
        for code in [-1, 1, 128] {
            assert!(
                archive
                    .call(&json!({"command":command,"result":{"exit_code":code,"output":progress}}))
                    .await
                    .is_none()
            );
        }
        assert!(archive.files.relock().is_empty());
    }

    #[tokio::test]
    async fn search_options_bounds_and_receipts_also_apply_to_repeated_links() {
        let properties = &schema().input_schema["properties"];
        for key in ["query", "case_sensitive", "context_lines", "max_bytes"] {
            assert!(!properties[key].is_null());
        }
        let archive = Archive::default();
        let raw = format!(
            "zero\r\nA\x1b[32m.b\x1b[0m\r\nsecond\r\nthird\r\nAxb\r\na.b\r\n{}",
            "한글 🐈\n한글 🐾\n".repeat(2500)
        );
        assert!(archive.shorten("rg needle", &raw, false).await.is_none());
        let repeat = archive.shorten("rg needle", &raw, false).await.unwrap();
        assert!(repeat.contains("query"));
        let id = archive.files.relock().front().unwrap().id.clone();
        let mut bytes = 0;
        for (args, expected) in [
            (
                json!({"id":id,"query":"a.b","context_lines":0}),
                "2: A.b\n…\n6: a.b\n",
            ),
            (
                json!({"id":id,"query":"a.b","case_sensitive":true,"context_lines":0}),
                "6: a.b\n",
            ),
            (
                json!({"id":id,"query":"a.b","start_line":2,"end_line":3}),
                "2: A.b\n3: second\n",
            ),
            (json!({"id":id,"query":"a.*b"}), "[no matches]"),
            (
                json!({"id":id,"start_line":1,"end_line":2}),
                "zero\r\nA\x1b[32m.b\x1b[0m\r\n",
            ),
        ] {
            let response = archive.call(&args).await.unwrap();
            assert_eq!(response, expected);
            bytes += response.len();
        }
        for limit in [32, 109, MAX_EXCERPT, MAX_BYTES] {
            let response = archive
                .call(&json!({"id":id,"query":"🐈","max_bytes":limit}))
                .await
                .unwrap();
            assert!(response.len() <= limit.min(MAX_EXCERPT));
            assert!(response.ends_with("[truncated]"));
            bytes += response.len();
        }
        for args in [
            json!({"id":id,"query":""}),
            json!({"id":id,"query":" "}),
            json!({"id":id,"query":"a\nb"}),
            json!({"id":id,"query":"x".repeat(257)}),
            json!({"id":id,"query":"a","case_sensitive":"false"}),
            json!({"id":id,"query":"a","start_line":4,"end_line":3}),
            json!({"id":id,"query":"a","context_lines":21}),
            json!({"id":id,"query":"a","max_bytes":0}),
            json!({"id":id,"context_lines":1}),
        ] {
            assert!(archive.call(&args).await.is_none(), "{args}");
        }
        let stats: Value =
            serde_json::from_str(&archive.call(&json!({"stats":true})).await.unwrap()).unwrap();
        assert_eq!(stats["search"]["reads"], 9);
        assert_eq!(stats["search"]["readBytes"], bytes);
        assert_eq!(stats["search"]["savedBytes"], raw.len() - repeat.len());
    }

    #[test]
    fn search_preserves_the_first_hit_on_very_long_utf8_rows() {
        let long = "🐈".repeat(12_000);
        let raw = format!("{long}\n{long}needle{long}\n");
        let found = search(&raw, &json!({"query":"needle","max_bytes":64}), MAX_EXCERPT).unwrap();
        assert!(found.starts_with("2: …needle") && found.len() <= 64);
        assert!(found.ends_with("[truncated]"));
    }
    #[tokio::test]
    async fn dcp_keeps_more_than_sixteen_large_results_recoverable() {
        let archive = Archive::default();
        let raw = "line\n".repeat(110000);
        assert!(archive.shorten("cargo test", &raw, false).await.is_some());
        let first = archive.files.relock()[0].id.clone();
        for id in 0..20 {
            let output = format!("run {id}\n{}", "line\n".repeat(950));
            assert!(
                archive
                    .shorten("cargo test", &output, false)
                    .await
                    .is_some()
            );
        }
        assert_eq!(
            archive
                .read(&first, &json!({"start_line":1,"end_line":1}))
                .await
                .unwrap()
                .trim(),
            "line"
        );
    }
}
