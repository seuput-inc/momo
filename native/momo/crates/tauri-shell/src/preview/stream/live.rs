//! The stream's page: one offscreen Preview page of the shell's service, by its contents id. Each call finds the
//! page again, so a page that ended is a no-op (its stream ends with it, `Streams::end`).

use std::sync::Arc;

use serde_json::{Value, json};

use super::super::{Entry, electron_input, input_scale, runtime, schedule_frame_ack, wc_event};
use super::{BoxFuture, Encoded, PageSurface};

pub(in crate::preview) struct Live {
    wc: u64,
}

impl Live {
    pub(in crate::preview) fn new(wc: u64) -> Self {
        Self { wc }
    }

    fn entry(&self) -> Option<Arc<Entry>> {
        runtime().preview.pages.entry(self.wc).ok()
    }
}

fn log(event: &str, wc: u64, error: impl std::fmt::Display) {
    crate::log::log(event, json!({"wcId": wc, "error": error.to_string()}));
}

impl PageSurface for Live {
    fn set_frame_rate(&self, fps: u32) {
        if let Some(entry) = self.entry() {
            entry.document.lock().expect("Preview document").fps = fps;
        }
    }

    fn set_painting(&self, on: bool) {
        let (Some(entry), wc) = (self.entry(), self.wc) else {
            return;
        };
        tokio::spawn(async move {
            if let Err(error) = super::super::set_painting(&entry, on).await {
                log("preview.stream.painting", wc, error.message);
            }
        });
    }

    fn invalidate(&self) {
        let (Some(entry), wc) = (self.entry(), self.wc) else {
            return;
        };
        tokio::spawn(async move {
            let result = async {
                let identity = runtime().preview.pages.current(wc)?;
                super::super::set_painting(&entry, true).await?;
                super::super::repaint(&entry, wc, identity).await
            }
            .await;
            if let Err(error) = result {
                log("preview.stream.invalidate", wc, error.message);
            }
        });
    }

    fn encode(&self, quality: u8, cap: u32) -> BoxFuture<Option<Encoded>> {
        let entry = self.entry();
        Box::pin(async move {
            let entry = entry?;
            let frame = entry
                .document
                .lock()
                .expect("Preview document")
                .frame_pixels
                .clone()?;
            let (width, _) = frame.size();
            let mut params = json!({"format": "jpeg", "quality": quality});
            if cap > 0 && f64::from(width) > f64::from(cap) * 1.02 {
                params["width"] = json!(cap);
            }
            let held = frame.clone();
            let (bytes, width, height) = tokio::task::spawn_blocking(move || held.encode(&params))
                .await
                .ok()?
                .ok()?;
            // The paint is out: Chromium may send the next one (as `wc.frame` releases it after its answer).
            let ack = {
                let _submitting = entry.submitting.lock().expect("native frame submission");
                let mut document = entry.document.lock().expect("Preview document");
                if document
                    .frame_pixels
                    .as_ref()
                    .is_some_and(|pixels| pixels.same(&frame))
                {
                    document.pending_ack.take()
                } else {
                    None
                }
            };
            if let Some(ack) = ack {
                schedule_frame_ack(&entry, ack);
            }
            use base64::Engine;
            Some(Encoded {
                jpeg: base64::engine::general_purpose::STANDARD.encode(bytes.as_slice()),
                width,
                height,
            })
        })
    }

    fn event(&self, event: Value) {
        let (Some(entry), wc) = (self.entry(), self.wc) else {
            return;
        };
        let zoom = runtime()
            .registry
            .lock()
            .expect("registry")
            .page(wc)
            .map_or(1.0, |page| page.zoom);
        let native_scale = entry
            .document
            .lock()
            .expect("Preview document")
            .viewport
            .device_scale_factor;
        let commands = match electron_input::commands(&event, zoom, native_scale) {
            Ok(commands) => commands,
            Err(error) => return log("preview.stream.input", wc, error.message),
        };
        let mut replies = Vec::new();
        let mut release = None;
        for (method, mut command) in commands {
            release = match (method, command["type"].as_str()) {
                ("Input.dispatchMouseEvent", Some("mouseReleased")) => Some("mouseUp"),
                ("Input.dispatchKeyEvent", Some("keyUp")) => Some("keyUp"),
                _ => None,
            };
            if let Err(error) =
                input_scale::scale_input(method, &mut command, entry.page.emulation_scale())
            {
                return log("preview.stream.input", wc, error.message);
            }
            // Submitted now, in order; Chromium may hold the replies until a dialog the input opened is answered.
            match entry.page.submit_command(method, command) {
                Ok(reply) => replies.push(reply),
                Err(error) => return log("preview.stream.input", wc, error),
            }
        }
        // A released button or key is real input reaching the page: main's tab table keeps when (the C143 gesture).
        tokio::spawn(async move {
            for reply in replies {
                if let Err(error) = reply.receive().await {
                    return log("preview.stream.input", wc, error);
                }
            }
            if let Some(kind) = release
                && runtime().preview.pages.current(wc).is_ok()
            {
                wc_event(wc, "input-event", json!([{"type": kind}]));
            }
        });
    }

    fn text(&self, text: String) -> BoxFuture<()> {
        let (entry, wc) = (self.entry(), self.wc);
        Box::pin(async move {
            if let Some(entry) = entry
                && let Err(error) = entry
                    .page
                    .command("Input.insertText", json!({"text": text}))
                    .await
            {
                log("preview.stream.text", wc, error);
            }
        })
    }

    fn round_trip(&self) -> BoxFuture<()> {
        let entry = self.entry();
        Box::pin(async move {
            if let Some(entry) = entry {
                let _ = entry
                    .page
                    .command("Runtime.evaluate", json!({"expression": "0"}))
                    .await;
            }
        })
    }

    fn pinch(&self, scale: f64) {
        if self.entry().is_some() {
            wc_event(self.wc, "preview-stream-pinch", json!([scale]));
        }
    }
}
