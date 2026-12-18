//! The files the app could not save because the disk or its quota is full, apart from the writers that try them again
//! (`saves.rs` for the stores, `deferred.rs` for main's deferred writes) and from the notice the person sees (the
//! shell's, `tauri-shell/src/ipc_router.rs`, and the paired page's toast).
//!
//! A writer `hold`s a file the moment its write finds no space and releases it when that write lands, fails otherwise
//! or is called off. The same file may be held by more than one writer at once (a deferred save replaced by a newer one
//! that also finds the disk full), so it stays listed until the last lets go. Main hears `diskFull.state {files}`, the
//! base names in the order they failed, once per change and after a short quiet time, so a writer replaced by a newer
//! one reads as no change at all; when it attaches it hears the current list at once.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use serde_json::json;

use crate::relock::Relock;
use crate::server::Events;

/// The event main hears the list on. Every main connection hears it right after `ready` (`attach`), so a test that
/// reads main's frames skips it with `is_state`.
pub const STATE: &str = "diskFull.state";

/// Whether `frame` is the list of `STATE`, which every main connection hears whether or not a file waits.
pub fn is_state(frame: &serde_json::Value) -> bool {
    frame["event"] == STATE
}

/// How long a change waits for the next one before it is told.
const QUIET: Duration = Duration::from_millis(100);

#[derive(Default)]
struct State {
    /// Each waiting file with how many writers hold it, in the order they first failed.
    held: Vec<(PathBuf, usize)>,
    /// The list main last heard.
    told: Vec<String>,
    scheduled: bool,
    events: Option<Events>,
    paired: Option<Events>,
}

impl State {
    fn names(&self) -> Vec<String> {
        self.held
            .iter()
            .map(|(file, _)| {
                file.file_name()
                    .map_or_else(|| file.to_string_lossy(), |name| name.to_string_lossy())
                    .into_owned()
            })
            .collect()
    }

    fn send(&self, files: &[String]) {
        for events in self.events.iter().chain(&self.paired) {
            events.send(STATE, &json!({ "files": files }));
        }
    }
}

pub struct Watch {
    state: Mutex<State>,
    /// `None` tells every change at once (tests).
    quiet: Option<Duration>,
    #[cfg(test)]
    schedule: Option<fn(&'static Watch, Duration)>,
}

impl Watch {
    const fn new(quiet: Option<Duration>) -> Watch {
        Watch {
            state: Mutex::new(State {
                held: Vec::new(),
                told: Vec::new(),
                scheduled: false,
                events: None,
                paired: None,
            }),
            quiet,
            #[cfg(test)]
            schedule: None,
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.relock()
    }

    /// `file` waits for space until the returned hold is dropped.
    pub fn hold(&'static self, file: &Path) -> Hold {
        let mut state = self.lock();
        match state.held.iter_mut().find(|(held, _)| held == file) {
            Some((_, count)) => *count += 1,
            None => state.held.push((file.to_path_buf(), 1)),
        }
        self.changed(state);
        Hold {
            watch: self,
            file: file.to_path_buf(),
        }
    }

    fn release(&'static self, file: &Path) {
        let mut state = self.lock();
        let Some(at) = state.held.iter().position(|(held, _)| held == file) else {
            return;
        };
        state.held[at].1 -= 1;
        if state.held[at].1 == 0 {
            state.held.remove(at);
        }
        self.changed(state);
    }

    fn changed(&'static self, mut state: MutexGuard<'_, State>) {
        let Some(quiet) = self.quiet else {
            drop(state);
            self.flush();
            return;
        };
        if std::mem::replace(&mut state.scheduled, true) {
            return;
        }
        drop(state);
        #[cfg(test)]
        if let Some(schedule) = self.schedule {
            return schedule(self, quiet);
        }
        std::thread::spawn(move || {
            std::thread::sleep(quiet);
            self.flush();
        });
    }

    /// Tells main the list if it is not what main last heard.
    fn flush(&self) {
        let mut state = self.lock();
        state.scheduled = false;
        let names = state.names();
        if names == state.told {
            return;
        }
        state.send(&names);
        state.told = names;
    }

    /// Main is listening: it hears the list as it is now, so a failure from before is not lost.
    fn attach(&self, events: Events) {
        let mut state = self.lock();
        state.events = Some(events);
        let names = state.names();
        state.send(&names);
        state.told = names;
    }

    /// The native desktop's event pump has a separate lifetime from the shell.
    /// Resync only the new listener, without consuming an imminent shell change.
    pub fn paired(&self, events: Option<Events>) {
        let mut state = self.lock();
        if let Some(events) = &events {
            events.send(STATE, &json!({"files":state.names()}));
        }
        state.paired = events;
    }

    #[cfg(test)]
    pub fn names(&self) -> Vec<String> {
        self.lock().names()
    }

    #[cfg(test)]
    pub fn holders(&self, file: &Path) -> usize {
        let state = self.lock();
        state
            .held
            .iter()
            .find(|(held, _)| held == file)
            .map_or(0, |(_, count)| *count)
    }
}

/// A writer's claim that its file waits for space; dropping it lets the file go.
pub struct Hold {
    watch: &'static Watch,
    file: PathBuf,
}

impl Drop for Hold {
    fn drop(&mut self) {
        self.watch.release(&self.file);
    }
}

/// The one watch of the core: every writer that keeps content for a full disk holds its file here.
pub static WATCH: Watch = Watch::new(Some(QUIET));

/// A watch of its own that tells every change at once, for a test that reads `names`.
#[cfg(test)]
pub fn test_watch() -> &'static Watch {
    Box::leak(Box::new(Watch::new(None)))
}

/// Where `diskFull.state` goes: the connection main speaks on.
pub fn attach(events: Events) {
    WATCH.attach(events);
}

#[cfg(test)]
mod tests {
    use serde_json::Value;
    use tokio::sync::mpsc::UnboundedReceiver;

    use super::*;
    use crate::wire::Frame;

    fn heard(frames: &mut UnboundedReceiver<Frame>) -> Vec<Vec<String>> {
        let mut out = Vec::new();
        while let Ok(frame) = frames.try_recv() {
            let value: Value = serde_json::from_slice(frame.parts().0).unwrap();
            assert_eq!(value["event"], "diskFull.state");
            out.push(serde_json::from_value(value["data"]["files"].clone()).unwrap());
        }
        out
    }

    fn leak(quiet: Option<Duration>) -> &'static Watch {
        Box::leak(Box::new(Watch::new(quiet)))
    }

    #[test]
    fn files_are_told_by_name_in_the_order_they_failed_until_the_last_writer_lets_go() {
        let watch = leak(None);
        let (events, _keep, mut frames) = Events::capture();
        watch.attach(events);
        assert_eq!(heard(&mut frames), vec![Vec::<String>::new()]);

        let prefs = watch.hold(Path::new("/data/prefs.json"));
        let journal = watch.hold(Path::new("/data/agentctl/journal.json"));
        let replaced = watch.hold(Path::new("/data/prefs.json"));
        assert_eq!(watch.names(), ["prefs.json", "journal.json"]);
        drop(prefs);
        drop(journal);
        assert_eq!(watch.names(), ["prefs.json"]);
        drop(replaced);
        assert_eq!(
            heard(&mut frames),
            vec![
                vec!["prefs.json".to_owned()],
                vec!["prefs.json".to_owned(), "journal.json".to_owned()],
                vec!["prefs.json".to_owned()],
                vec![],
            ]
        );
    }

    #[test]
    fn a_paired_listener_attaches_and_leaves_without_displacing_the_shell() {
        let watch = leak(None);
        let (events, _shell, mut shell) = Events::capture();
        watch.attach(events);
        let held = watch.hold(Path::new("/data/schedules.json"));
        let (events, _web, mut web) = Events::capture();
        watch.paired(Some(events));
        drop(held);
        watch.paired(None);
        let _next = watch.hold(Path::new("/data/file"));
        let empty = Vec::<String>::new();
        let waiting = vec!["schedules.json".to_owned()];
        assert_eq!(heard(&mut web), vec![waiting.clone(), empty.clone()]);
        assert_eq!(
            heard(&mut shell),
            vec![empty.clone(), waiting, empty, vec!["file".to_owned()]]
        );
    }

    #[test]
    fn a_failure_from_before_main_listened_is_told_when_it_attaches() {
        let watch = leak(None);
        let _held = watch.hold(Path::new("/data/schedules.json"));
        let (events, _keep, mut frames) = Events::capture();
        watch.attach(events);
        assert_eq!(heard(&mut frames), vec![vec!["schedules.json".to_owned()]]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_writer_replaced_within_the_quiet_time_reads_as_no_change() {
        // Arm the timer at the change, not when a busy runner dispatches a new thread.
        let watch = Box::leak(Box::new(Watch {
            schedule: Some(|watch, quiet| {
                let deadline = tokio::time::sleep(quiet);
                tokio::spawn(async move {
                    deadline.await;
                    watch.flush();
                });
            }),
            ..Watch::new(Some(QUIET))
        }));
        async fn advance(millis: u64) {
            tokio::time::advance(Duration::from_millis(millis)).await;
            tokio::task::yield_now().await;
        }
        let (events, _keep, mut frames) = Events::capture();
        watch.attach(events);
        heard(&mut frames);

        let old = watch.hold(Path::new("/data/state.json"));
        advance(99).await;
        assert!(heard(&mut frames).is_empty());
        advance(1).await;
        assert_eq!(heard(&mut frames), vec![vec!["state.json".to_owned()]]);
        drop(old);
        advance(99).await;
        assert!(heard(&mut frames).is_empty());
        let newer = watch.hold(Path::new("/data/state.json"));
        advance(1).await;
        assert!(!watch.lock().scheduled);
        assert!(heard(&mut frames).is_empty());
        drop(newer);
        advance(99).await;
        assert!(heard(&mut frames).is_empty());
        advance(1).await;
        assert_eq!(heard(&mut frames), vec![Vec::<String>::new()]);
    }
}
