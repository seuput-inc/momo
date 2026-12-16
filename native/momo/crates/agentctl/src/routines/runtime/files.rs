use std::collections::{HashMap, hash_map::Entry};
use std::fmt::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::task::JoinHandle;
use tokio::time::Instant;

use super::{
    Timing,
    watch::{self, Inbox},
};
use crate::routines::{files, text::clip};
use crate::schedules::triggers::Context;
use crate::server::{Fault, Scope};

const PATHS_MAX: usize = 1_000;
const SHOWN_MAX: usize = 10;

type Scan = JoinHandle<(Result<files::Scan, Fault>, Option<Value>)>;

struct Burst {
    names: HashMap<String, ()>,
    listed: usize,
    shown: String,
    first: Option<Instant>,
    due: Option<Instant>,
}

impl Burst {
    fn new() -> Self {
        Self {
            names: HashMap::new(),
            listed: 0,
            shown: String::new(),
            first: None,
            due: None,
        }
    }
    fn note(&mut self, name: String, now: Instant, config: Timing) {
        if self.names.len() >= PATHS_MAX {
            return;
        }
        let first = *self.first.get_or_insert(now);
        if let Entry::Vacant(entry) = self.names.entry(name) {
            if !entry.key().is_empty() {
                if self.listed < SHOWN_MAX {
                    if self.listed != 0 {
                        self.shown.push_str(", ");
                    }
                    self.shown.push_str(&clip(entry.key(), 200));
                }
                self.listed += 1;
            }
            entry.insert(());
        }
        self.due = Some(
            (now + Duration::from_millis(config.file_debounce_ms))
                .min(first + Duration::from_millis(config.file_max_wait_ms)),
        );
    }
    fn take(&mut self, path: &str) -> Option<String> {
        self.due = None;
        self.first = None;
        if self.names.is_empty() {
            return None;
        }
        self.names.clear();
        let listed = std::mem::take(&mut self.listed);
        if listed == 0 {
            return Some(format!("Something under {path} changed"));
        }
        let mut line = std::mem::take(&mut self.shown);
        line.push_str(" changed");
        if listed > SHOWN_MAX {
            let _ = write!(line, ", and {} more", listed - SHOWN_MAX);
        }
        Some(line)
    }
}

/// One take from the watch's inbox: each name joins the burst unless the trigger is quiet, and the path is to be listed
/// again once the changes settle (the answer). Names the inbox dropped at its cap count as "anything changed": the burst
/// says something changed, and that one listing reads the whole path again.
fn absorb(
    burst: &mut Burst,
    names: Vec<String>,
    overflowed: bool,
    quiet: bool,
    now: Instant,
    config: Timing,
) -> Option<Instant> {
    if names.is_empty() && !overflowed {
        return None;
    }
    if !quiet {
        if overflowed {
            burst.note(String::new(), now, config);
        }
        for name in names {
            burst.note(name, now, config);
        }
    }
    Some(now + Duration::from_millis(config.file_debounce_ms))
}

pub(super) async fn run(
    path: String,
    mark: Option<Value>,
    sink: Context,
    scope: &Scope,
    config: Timing,
) {
    let inbox = Arc::new(Inbox::default());
    let mut watcher = None;
    let mut retry = Some(Instant::now());
    let mut list_due = Some(Instant::now());
    let mut listing: Option<Scan> = None;
    let mut again = false;
    let mut before = mark;
    let mut burst = Burst::new();
    let watch_key = format!("files {path}: watch");
    let list_key = format!("files {path}: list");
    loop {
        if scope.cancelled() || !sink.current() {
            break;
        }
        let now = Instant::now();
        if retry.is_some_and(|at| at <= now) {
            retry = None;
            if let Some(old) = watcher.take() {
                drop(old);
            }
            match watch::start(PathBuf::from(&path), inbox.clone(), scope.clone()).await {
                Ok(attached) => {
                    sink.failure(&watch_key, None);
                    watcher = Some(attached);
                }
                Err(error) => {
                    sink.failure(&watch_key, Some(&error.message));
                    retry = Some(Instant::now() + Duration::from_millis(config.file_retry_ms));
                }
            }
        }
        if list_due.is_some_and(|at| at <= Instant::now()) {
            list_due = None;
            if listing.is_some() {
                again = true;
            } else {
                let path = path.clone();
                let mut mark = before.take();
                listing = Some(tokio::task::spawn_blocking(move || {
                    let skipped = files::skipped_folders(Path::new(&path));
                    (files::scan(&path, &skipped, &mut mark), mark)
                }));
            }
        }
        if burst.due.is_some_and(|at| at <= Instant::now())
            && let Some(line) = burst.take(&path)
        {
            sink.file_changed(&line);
        }
        let deadline = retry.into_iter().chain(list_due).chain(burst.due).min();
        tokio::select! {
            biased;
            _ = scope.on_cancel() => break,
            result = scan_result(&mut listing) => {
                listing.take();
                if scope.cancelled() || !sink.current() { break; }
                let (result, mark) = result;
                match result {
                    Ok(scan) => {
                        sink.failure(&list_key, None);
                        sink.publish(json!({"listing":scan.listing}), &[]);
                        if let Some(changed) = scan.changed && !sink.quiet() {
                            for name in changed { burst.note(name, Instant::now(), config); }
                        }
                    }
                    Err(error) => { before = mark; sink.failure(&list_key, Some(&error.message)); }
                }
                if again { again = false; list_due = Some(Instant::now()); }
            }
            pending = inbox.take() => {
                let quiet = sink.quiet();
                if let Some(due) = absorb(&mut burst, pending.names, pending.overflowed, quiet, Instant::now(), config) {
                    list_due = Some(due);
                }
                if let Some(error) = pending.lost {
                    if let Some(old) = watcher.take() { drop(old); }
                    sink.failure(&watch_key, Some(&error));
                    retry = Some(Instant::now() + Duration::from_millis(config.file_retry_ms));
                }
            },
            _ = until(deadline) => {}
        }
    }
    if let Some(watcher) = watcher {
        drop(watcher);
    }
    if let Some(listing) = listing {
        let _ = listing.await;
    }
}

async fn until(deadline: Option<Instant>) {
    if let Some(deadline) = deadline {
        tokio::time::sleep_until(deadline).await;
    } else {
        std::future::pending::<()>().await;
    }
}

async fn scan_result(task: &mut Option<Scan>) -> (Result<files::Scan, Fault>, Option<Value>) {
    match task {
        Some(task) => task
            .await
            .unwrap_or_else(|error| (Err(Fault::new("scan_failed", error.to_string())), None)),
        None => std::future::pending().await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test(start_paused = true)]
    async fn a_burst_keeps_order_deduplicates_and_bounds_a_steady_stream() {
        let config = Timing::default();
        let start = Instant::now();
        let mut burst = Burst::new();
        burst.note("a.txt".into(), start, config);
        burst.note("a.txt".into(), start, config);
        for seconds in 1..10 {
            burst.note(
                format!("b{seconds}.txt"),
                start + std::time::Duration::from_secs(seconds),
                config,
            );
        }
        assert_eq!(
            burst.due,
            Some(start + Duration::from_millis(config.file_max_wait_ms))
        );
        assert_eq!(
            burst.take("/work").unwrap(),
            "a.txt, b1.txt, b2.txt, b3.txt, b4.txt, b5.txt, b6.txt, b7.txt, b8.txt, b9.txt changed"
        );
        assert!(burst.take("/work").is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn an_overflowed_inbox_is_recovered_by_one_listing_of_the_whole_path() {
        let config = Timing::default();
        let project = tempfile::tempdir().unwrap();
        let path = project.path().to_string_lossy().into_owned();
        let skipped = files::skipped_folders(project.path());
        // A checkout rewrites more source files than the inbox holds while `cargo build` fills `target/`.
        let sources: Vec<String> = (0..watch::INBOX_MAX + 500)
            .map(|n| format!("src/file-{n:04}.rs"))
            .collect();
        for name in &sources {
            let file = project.path().join(name);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, "x").unwrap();
        }
        let build = project.path().join("target/debug/deps");
        std::fs::create_dir_all(&build).unwrap();
        for n in 0..3_000 {
            std::fs::write(build.join(format!("libmomo-{n}.rlib")), "x").unwrap();
        }
        let inbox = Inbox::default();
        inbox.push(sources.iter().cloned());
        let pending = inbox.take().await;
        assert!(pending.overflowed);
        assert_eq!(pending.names.len(), watch::INBOX_MAX);

        let now = Instant::now();
        let mut burst = Burst::new();
        let due = absorb(&mut burst, pending.names, true, false, now, config);
        assert_eq!(
            due,
            Some(now + Duration::from_millis(config.file_debounce_ms))
        );
        let line = burst.take(&path).unwrap();
        assert!(line.starts_with("src/file-0000.rs, "), "{line}");
        // The one listing at `due` holds every source file, the ones the inbox dropped too, and nothing of `target/`.
        let scan = files::scan(&path, &skipped, &mut None).unwrap();
        let listing = scan.listing.unwrap();
        assert!(listing.complete);
        let listed: Vec<&String> = listing.entries.keys().collect();
        assert_eq!(listed, sources.iter().collect::<Vec<_>>());

        // A quiet trigger fires nothing, and still lists the path again; nothing taken asks for nothing.
        let mut quiet = Burst::new();
        assert!(absorb(&mut quiet, vec!["src/a.rs".into()], true, true, now, config).is_some());
        assert!(quiet.take(&path).is_none());
        assert_eq!(
            absorb(&mut quiet, Vec::new(), false, false, now, config),
            None
        );
    }
}
