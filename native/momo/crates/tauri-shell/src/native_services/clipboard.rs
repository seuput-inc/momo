//! `clipboard.*` (PROTOCOL.md §8): the system clipboard as plain text.

use serde_json::json;

#[cfg(any(windows, test))]
use crate::clipboard_retry::retry_open;
use crate::host::Call;
use crate::ui;

#[cfg(windows)]
use crate::sys::clipboard as native;
#[cfg(target_os = "macos")]
use crate::sys_mac::clipboard as native;

#[cfg(windows)]
use on_worker as dispatch;
// AppKit's pasteboard stays on its UI thread.
#[cfg(target_os = "macos")]
use ui::run as dispatch;

pub fn handle(call: Call) {
    dispatch(move || handle_on_platform(call));
}

fn handle_on_platform(call: Call) {
    match call.method.as_str() {
        "clipboard.readText" => match native::read_text() {
            Ok(text) => call.ok(json!({ "text": text })),
            Err(why) => call.err("failed", why),
        },
        "clipboard.writeText" => {
            let Some(text) = call.str("text") else {
                call.err("invalid", "clipboard.writeText needs a text");
                return;
            };
            match native::write_text(&text) {
                Ok(()) => call.ok(json!({})),
                Err(why) => call.err("failed", why),
            }
        }
        "clipboard.writePassword" => {
            let Some(text) = call.params["text"].as_str().filter(|text| !text.is_empty()) else {
                call.err("invalid", "clipboard.writePassword needs non-empty text");
                return;
            };
            match write_password(text) {
                Ok(()) => call.ok(json!({})),
                Err(why) => call.err("failed", why),
            }
        }
        _ => call.unsupported(),
    }
}

/// Puts `text` in the clipboard's password slot and clears it after its timeout if it is still there (main's
/// `clipboard.writePassword`, and the core's ask of the same name, `core_shell.rs`). Both
/// entry points use a blocking worker on Windows and the UI thread on macOS.
pub(crate) fn write_password(text: &str) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    let copy = native::write_password(text)?;
    #[cfg(windows)]
    let copy = {
        // The hidden owner window's thread performs one write attempt at a time.
        // Only this worker waits, and only a failure to open may repeat the operation.
        let units = std::sync::Arc::new(crate::sys::wide(text));
        retry_open(
            || {
                let (send, receive) = std::sync::mpsc::channel();
                let units = units.clone();
                ui::run(move || {
                    let _ = send.send(native::try_write_password(&units));
                });
                receive
                    .recv()
                    .unwrap_or_else(|_| Ok(Err("the UI thread dropped the clipboard write".into())))
            },
            std::thread::sleep,
        )??
    };
    copy.schedule(|ms, copy| ui::post_delayed(ms, move || dispatch(move || native::expire(copy))));
    Ok(())
}

/// Win32 can wait for another owner to render a format. One consumer preserves
/// submission order across host, core and expiry calls, without occupying a thread
/// when idle. A panic in one blocking operation does not stop the queue.
#[cfg(any(windows, test))]
pub(crate) fn on_worker(work: impl FnOnce() + Send + 'static) {
    type Job = Box<dyn FnOnce() + Send>;
    static QUEUE: std::sync::LazyLock<tokio::sync::mpsc::UnboundedSender<Job>> =
        std::sync::LazyLock::new(|| {
            let (send, mut jobs) = tokio::sync::mpsc::unbounded_channel::<Job>();
            tauri::async_runtime::spawn(async move {
                while let Some(job) = jobs.recv().await {
                    let _ = tauri::async_runtime::spawn_blocking(job).await;
                }
            });
            send
        });
    let _ = QUEUE.send(Box::new(work));
}

#[cfg(test)]
mod tests {
    use super::retry_open;
    use std::io::Error;
    use std::time::Duration;

    #[test]
    fn windows_clipboard_waits_on_a_worker_while_the_caller_is_free() {
        use std::{sync::mpsc, thread};

        let caller = thread::current().id();
        let (started, waiting) = mpsc::channel();
        let (release, resume) = mpsc::channel();
        let (done, result) = mpsc::channel();
        super::on_worker(move || {
            let mut attempts = [Err(Error::other("busy")), Ok(())].into_iter();
            let opened = retry_open(
                || attempts.next().unwrap(),
                |_| {
                    let worker = thread::current().id();
                    started.send(worker).unwrap();
                    if worker != caller {
                        let _ = resume.recv();
                    }
                },
            );
            done.send(opened).unwrap();
        });
        assert_ne!(waiting.recv().unwrap(), caller);
        assert_eq!(result.try_recv(), Err(mpsc::TryRecvError::Empty));
        release.send(()).unwrap();
        assert_eq!(result.recv().unwrap(), Ok(()));
    }

    #[test]
    fn queued_clipboard_reads_follow_every_prior_write() {
        use std::sync::mpsc;
        let (send, receive) = mpsc::channel();
        let (resume, release) = mpsc::channel();
        let first = send.clone();
        super::on_worker(move || {
            release.recv().unwrap();
            first.send(0).unwrap();
        });
        for n in 1..=64 {
            let done = send.clone();
            super::on_worker(move || done.send(n).unwrap());
        }
        resume.send(()).unwrap();
        drop(send);
        assert_eq!(
            receive.into_iter().collect::<Vec<_>>(),
            (0..=64).collect::<Vec<_>>()
        );
    }

    #[test]
    fn contention_yields_between_attempts_and_stops_after_open_even_if_writing_failed() {
        let mut attempts = 0;
        let mut waits = Vec::new();
        let result = retry_open(
            || {
                attempts += 1;
                if attempts < 3 {
                    Err(Error::other("busy"))
                } else {
                    Ok(Err::<(), _>("write failed"))
                }
            },
            |delay| waits.push(delay),
        );
        assert_eq!(result, Ok(Err("write failed")));
        assert_eq!(attempts, 3);
        assert_eq!(waits, [Duration::from_millis(10); 2]);
    }

    #[test]
    fn continued_contention_reports_the_last_error_without_a_final_pause() {
        let mut attempts = 0;
        let mut waits = 0;
        let result = retry_open(
            || {
                attempts += 1;
                Err::<(), _>(Error::other(format!("busy {attempts}")))
            },
            |_| waits += 1,
        );
        assert_eq!(attempts, 20);
        assert_eq!(waits, 19);
        assert_eq!(
            result.unwrap_err(),
            "the clipboard is held by another program: busy 20"
        );
    }
}
