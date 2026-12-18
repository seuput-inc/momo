use super::{Entry, Pages, ViewLayout, native, runtime, surface};
use crate::registry::{Kind, PageState};
use crate::wire::WireError;
use serde_json::{Value, json};
use shell_preview::Viewport;
use std::sync::Arc;

/// The log timestamps come from the shell clock. Only fixed operation names
/// cross this boundary, never command arguments, results or page data.
pub(super) struct SurfaceChange {
    wc: u64,
    lock: tokio::sync::Mutex<()>,
}

pub(super) struct ChangeGuard<'a> {
    _lock: tokio::sync::MutexGuard<'a, ()>,
    wc: u64,
    operation: &'a str,
}

impl Drop for ChangeGuard<'_> {
    fn drop(&mut self) {
        if cfg!(feature = "test-automation") {
            crate::log::log(
                "preview.surface.release",
                json!({"wcId":self.wc,"op":self.operation}),
            );
        }
    }
}

impl SurfaceChange {
    pub(super) fn new(wc: u64) -> Self {
        Self {
            wc,
            lock: tokio::sync::Mutex::new(()),
        }
    }

    pub(super) async fn lock<'a>(&'a self, operation: &'a str) -> ChangeGuard<'a> {
        let operation = match operation {
            "attach" | "detach" | "setBounds" | "setVisible" | "synchronize" | "close" => operation,
            _ => "unknown",
        };
        let lock = self.lock.lock().await;
        if cfg!(feature = "test-automation") {
            crate::log::log(
                "preview.surface.acquire",
                json!({"wcId":self.wc,"op":operation}),
            );
        }
        ChangeGuard {
            _lock: lock,
            wc: self.wc,
            operation,
        }
    }

    pub(super) async fn call<T, E>(
        &self,
        operation: &'static str,
        request: impl Future<Output = Result<T, E>>,
    ) -> Result<T, E> {
        if cfg!(feature = "test-automation") {
            crate::log::log(
                "preview.surface.call",
                json!({"wcId":self.wc,"op":operation}),
            );
        }
        let result = request.await;
        if cfg!(feature = "test-automation") {
            crate::log::log(
                "preview.surface.reply",
                json!({"wcId":self.wc,"op":operation,"ok":result.is_ok()}),
            );
        }
        result
    }
}

type ViewState = (native::SurfaceKey, Option<u64>, f64);

fn current(wc: u64) -> Result<ViewState, WireError> {
    let registry = runtime().registry.lock().expect("registry");
    let page = registry
        .page(wc)
        .filter(|page| page.state == PageState::Live)
        .ok_or_else(|| WireError::new("gone", "Preview view ended"))?;
    let Kind::PreviewView { view, parent } = page.kind else {
        return Err(WireError::new("invalid", "page is not a Preview view"));
    };
    Ok((
        native::SurfaceKey {
            view,
            wc,
            generation: page.identity.generation,
        },
        parent,
        page.zoom,
    ))
}

// Layout belongs to the view across navigations. Retry only before applying
// it, while we still own surface_change and no later layout can overtake it.
async fn synchronized_view<F: Future<Output = bool>>(
    view: Option<u64>,
    current: impl Fn() -> Result<ViewState, WireError>,
    synchronize: impl Fn() -> F,
) -> Result<ViewState, WireError> {
    let mut state = current()?;
    loop {
        let key = state.0;
        if view != Some(key.view) {
            return Err(WireError::new("gone", "Preview view identity changed"));
        }
        let settled = synchronize().await;
        state = current()?;
        if settled && state.0 == key {
            return Ok(state);
        }
    }
}

fn check(key: native::SurfaceKey) -> Result<(), WireError> {
    if current(key.wc)?.0 == key {
        Ok(())
    } else {
        Err(WireError::new("gone", "Preview document changed"))
    }
}

fn parse_bounds(value: &Value) -> Result<native::Rect, WireError> {
    let number = |name: &str| {
        value[name]
            .as_f64()
            .filter(|n| n.is_finite())
            .ok_or_else(|| WireError::new("invalid", format!("invalid Preview bounds {name}")))
    };
    let width = number("width")?;
    let height = number("height")?;
    if width < 0.0 || height < 0.0 {
        return Err(WireError::new("invalid", "Preview bounds are out of range"));
    }
    let rect = native::Rect {
        x: number("x")?.round(),
        y: number("y")?.round(),
        width: width.round(),
        height: height.round(),
    };
    if [rect.x, rect.y, rect.width, rect.height]
        .iter()
        .any(|n| *n < i32::MIN as f64 || *n > i32::MAX as f64)
    {
        return Err(WireError::new("invalid", "Preview bounds are out of range"));
    }
    Ok(rect)
}

fn usable(rect: native::Rect) -> bool {
    rect.width > 0.0 && rect.height > 0.0
}

async fn resize(
    entry: &Entry,
    key: native::SurfaceKey,
    rect: native::Rect,
    win: Option<u64>,
    zoom: f64,
) -> Result<f64, WireError> {
    let scale = entry
        .surface_change
        .call("nativeScale", super::native_scale(win))
        .await?;
    check(key)?;
    if !scale.is_finite()
        || scale <= 0.0
        || [rect.x, rect.y, rect.width, rect.height]
            .iter()
            .any(|value| {
                let physical = value * scale;
                !physical.is_finite() || physical < i32::MIN as f64 || physical > i32::MAX as f64
            })
    {
        return Err(WireError::new(
            "invalid",
            "Preview physical bounds are out of range",
        ));
    }
    if usable(rect) {
        let viewport = Viewport {
            width: rect.width as u32,
            height: rect.height as u32,
            device_scale_factor: scale,
        };
        entry
            .surface_change
            .call(
                "Emulation.setDeviceMetricsOverride",
                entry.page.resize(super::layout_metrics(viewport, zoom)?),
            )
            .await
            .map_err(super::wire)?;
        check(key)?;
        entry.document.lock().expect("Preview document").viewport = viewport;
        crate::native_sink::emit("wc.state", json!({"wcId":key.wc,"nativeScaleFactor":scale}));
    }
    Ok(scale)
}

async fn painting(entry: &Entry, key: native::SurfaceKey, visible: bool) -> Result<(), WireError> {
    check(key)?;
    super::set_painting(entry, visible).await?;
    check(key)
}

async fn detach(entry: &Entry, key: native::SurfaceKey) -> Result<(), WireError> {
    entry
        .surface_change
        .call("dispose", surface::dispose(key))
        .await?;
    *entry.publisher.lock().expect("Preview publisher") = None;
    let (current, _, _) = current(key.wc)?;
    if current.view != key.view {
        return Err(WireError::new("gone", "Preview view changed"));
    }
    painting(entry, current, false).await
}

pub(super) async fn operation(
    pages: &Arc<Pages>,
    wc: u64,
    params: &Value,
) -> Result<Value, WireError> {
    let entry = pages.entry(wc)?;
    let op = crate::string(params, "op")?;
    if op == "destroy" {
        super::close(pages, wc).await?;
        return Ok(json!({}));
    }
    let surface = &entry.surface_change;
    let _surface_change = surface.lock(op).await;
    // A queued layout can win the lock ahead of the observer's UI task.
    let (key, parent, zoom) = synchronized_view(
        params["viewId"].as_u64(),
        || current(wc),
        || super::synchronize_pending(&entry),
    )
    .await?;
    let args = &params["args"];
    match op {
        "attach" => {
            let win = crate::number(args, "winId")?;
            {
                let registry = runtime().registry.lock().expect("registry");
                if !registry
                    .by_window(win)
                    .is_some_and(|page| page.kind == Kind::App && page.state == PageState::Live)
                {
                    return Err(WireError::new(
                        "gone",
                        "native Preview parent must be a live app window",
                    ));
                }
            }
            let (rect, visible) = {
                let document = entry.document.lock().expect("Preview document");
                let layout = document
                    .layout
                    .as_ref()
                    .ok_or_else(|| WireError::new("invalid", "Preview view layout missing"))?;
                (layout.bounds, layout.visible)
            };
            let scale = resize(&entry, key, rect, Some(win), zoom).await?;
            if parent == Some(win) {
                surface
                    .call(
                        "bounds",
                        surface::bounds(key, native::Bounds { rect, scale }),
                    )
                    .await?;
                surface
                    .call("visible", surface::visible(key, visible && usable(rect)))
                    .await?;
            } else {
                if parent.is_some() {
                    detach(&entry, key).await?;
                }
                let publisher = surface
                    .call(
                        "attach",
                        surface::attach(
                            Arc::clone(pages),
                            Arc::clone(&entry),
                            key,
                            win,
                            native::Bounds { rect, scale },
                            false,
                        ),
                    )
                    .await?;
                let stored = {
                    let registry = runtime().registry.lock().expect("registry");
                    if registry.page(wc).is_some_and(|page| {
                        page.state == PageState::Live
                            && page.identity.generation == key.generation
                            && matches!(page.kind,Kind::PreviewView{view,..} if view==key.view)
                    }) {
                        *entry.publisher.lock().expect("Preview publisher") = Some(publisher);
                        true
                    } else {
                        false
                    }
                };
                if !stored {
                    let _ = surface.call("dispose", surface::dispose(key)).await;
                    return Err(WireError::new("gone", "Preview document changed"));
                }
                surface
                    .call("visible", surface::visible(key, visible && usable(rect)))
                    .await?;
            }
            painting(&entry, key, visible && usable(rect)).await?;
            if visible && usable(rect) {
                super::request_refresh(&entry, key, super::TEXT | super::AX);
            }
        }
        "detach" => {
            let win = crate::number(args, "winId")?;
            if parent == Some(win) {
                detach(&entry, key).await?;
            }
        }
        "setBounds" => {
            let rect = parse_bounds(&args["bounds"])?;
            let visible = entry
                .document
                .lock()
                .expect("Preview document")
                .layout
                .as_ref()
                .ok_or_else(|| WireError::new("invalid", "Preview view layout missing"))?
                .visible;
            if let Some(win) = parent {
                let scale = resize(&entry, key, rect, Some(win), zoom).await?;
                if !usable(rect) {
                    surface
                        .call("visible", surface::visible(key, false))
                        .await?;
                }
                surface
                    .call(
                        "bounds",
                        surface::bounds(key, native::Bounds { rect, scale }),
                    )
                    .await?;
                if usable(rect) {
                    surface
                        .call("visible", surface::visible(key, visible))
                        .await?;
                }
            }
            entry.document.lock().expect("Preview document").layout = Some(ViewLayout {
                bounds: rect,
                visible,
            });
            painting(&entry, key, parent.is_some() && visible && usable(rect)).await?;
            if parent.is_some() && visible && usable(rect) {
                super::request_refresh(&entry, key, super::TEXT | super::AX);
            }
        }
        "setVisible" => {
            let visible = args["visible"].as_bool().unwrap_or(false);
            let rect = entry
                .document
                .lock()
                .expect("Preview document")
                .layout
                .as_ref()
                .ok_or_else(|| WireError::new("invalid", "Preview view layout missing"))?
                .bounds;
            if parent.is_some() {
                surface
                    .call("visible", surface::visible(key, visible && usable(rect)))
                    .await?;
            }
            entry.document.lock().expect("Preview document").layout = Some(ViewLayout {
                bounds: rect,
                visible,
            });
            painting(&entry, key, parent.is_some() && visible && usable(rect)).await?;
            if parent.is_some() && visible && usable(rect) {
                super::request_refresh(&entry, key, super::TEXT | super::AX);
            }
        }
        op => return Err(crate::unsupported(&format!("view.op {op}"))),
    }
    Ok(json!({}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[tokio::test]
    async fn layout_follows_navigation_during_surface_sync_but_never_a_different_view() {
        let first = native::SurfaceKey {
            wc: 2,
            view: 1,
            generation: 1,
        };
        let next = native::SurfaceKey {
            generation: 2,
            ..first
        };
        let key = Cell::new(first);
        let read = || Ok((key.get(), Some(3), 1.0));
        // A navigation can replace the pending key during the UI call (false)
        // or just before synchronize_pending reads it (true).
        for settled in [false, true] {
            key.set(first);
            let calls = Cell::new(0);
            let state = synchronized_view(Some(1), read, || async {
                calls.set(calls.get() + 1);
                key.replace(next) == next || settled
            })
            .await
            .unwrap();
            assert_eq!(state.0, next);
            assert_eq!(calls.get(), 2);
        }
        let error = synchronized_view(Some(1), read, || async {
            key.set(native::SurfaceKey { view: 4, ..next });
            false
        })
        .await
        .unwrap_err();
        assert_eq!(error.code, "gone");
    }
}
