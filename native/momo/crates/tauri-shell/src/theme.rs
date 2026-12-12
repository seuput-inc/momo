use std::cell::RefCell;

use serde_json::{Value, json};
use shell_core::desk_state::{ThemeSource, effective_theme};
use tauri::Manager;

use crate::host::Call;
use crate::system;

#[derive(Default)]
struct State {
    source: ThemeSource,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
}

/// What `theme.facts` and `theme.setSource` answer: the effective facts under `source`, as `system` what the OS itself
/// says (a forced source hides it from the effective ones), and whether the OS asks for reduced motion. Nothing pushes
/// them: Node asks when it needs them (the diagnostics' Reduce motion line), and a window under no forced source
/// follows the OS by itself.
fn snapshot(source: ThemeSource) -> Value {
    let os = system::theme();
    let mut value = effective_theme(&os, source);
    #[cfg(feature = "test-automation")]
    {
        value["source"] = json!(format!("{source:?}").to_lowercase());
    }
    value["system"] = json!({
        "dark": os["dark"].as_bool().unwrap_or(false),
        "highContrast": os["highContrast"].as_bool().unwrap_or(false),
        "inverted": os["inverted"].as_bool().unwrap_or(false),
    });
    value["reducedMotion"] = json!(system::reduced_motion());
    value
}

pub fn for_new_window() -> Option<tauri::Theme> {
    STATE.with(|state| match state.borrow().source {
        ThemeSource::System => None,
        ThemeSource::Light => Some(tauri::Theme::Light),
        ThemeSource::Dark => Some(tauri::Theme::Dark),
    })
}

/// The page's background in each scheme (`--sc-bg`; src/renderer/styles/tokens.test.ts pins the file to it).
const WINDOW_BACKGROUND: &str = include_str!("../../../../../src/shared/window-background.json");

fn hex(colour: &str) -> Option<tauri::window::Color> {
    let digits = colour
        .strip_prefix('#')
        .filter(|digits| digits.len() == 6)?;
    let channel = |at: usize| u8::from_str_radix(&digits[at..at + 2], 16).ok();
    Some(tauri::window::Color(
        channel(0)?,
        channel(2)?,
        channel(4)?,
        255,
    ))
}

/// Whether a new app window opens dark: the scheme its page will paint in.
pub fn new_window_dark() -> bool {
    let source = STATE.with(|state| state.borrow().source);
    effective_theme(&system::theme(), source)["dark"]
        .as_bool()
        .unwrap_or(false)
}

/// The page's background (`--sc-bg`) in the scheme it shows now, as `#rrggbb`.
pub fn background_hex() -> Option<String> {
    let colours: Value = serde_json::from_str(WINDOW_BACKGROUND).ok()?;
    Some(
        colours[if new_window_dark() { "dark" } else { "light" }]
            .as_str()?
            .to_owned(),
    )
}

/// What a new app window is painted in until its page paints: the page's own background in the scheme it will open in,
/// so a window shown before a slow first paint is the app's colour, never white or black.
pub fn window_background() -> Option<tauri::window::Color> {
    hex(&background_hex()?)
}

/// Each accepted watch snapshot is queued in order, including the initial one before window creation.
pub(crate) fn from_prefs(values: &Value) {
    let Some(source) = values["themeSource"].as_str().and_then(ThemeSource::parse) else {
        return;
    };
    // The standalone native core boot test runs without a WebView.
    if crate::RUNTIME.get().is_none() {
        return;
    }
    crate::ui::run(move || {
        if STATE.with(|state| state.borrow().source != source)
            && let Err(error) = apply(source)
        {
            crate::log::log("theme.apply_failed", json!({"error":error}));
        }
    });
}

fn apply(source: ThemeSource) -> Result<(), String> {
    STATE.with(|state| state.borrow_mut().source = source);
    let theme = for_new_window();
    let app = &crate::runtime().app;
    app.set_theme(theme);
    for (label, window) in app.webview_windows() {
        window
            .set_theme(theme)
            .map_err(|error| format!("theme for window {label}: {error}"))?;
    }
    Ok(())
}

pub fn handle(call: Call) {
    match call.method.as_str() {
        "theme.facts" => {
            crate::ui::run(move || {
                let source = STATE.with(|state| state.borrow().source);
                call.ok(snapshot(source));
            });
        }
        "theme.setSource" => set_source(call),
        _ => call.unsupported(),
    }
}

fn set_source(call: Call) {
    let Some(source) = call.str("source").as_deref().and_then(ThemeSource::parse) else {
        return call.err(
            "invalid",
            "theme.setSource: source must be system, light or dark",
        );
    };
    crate::ui::run(move || {
        if let Err(error) = apply(source) {
            call.err("failed", error);
            return;
        }
        call.ok(snapshot(source));
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_schemes_have_an_opaque_window_background() {
        let colours: Value = serde_json::from_str(WINDOW_BACKGROUND).unwrap();
        for scheme in ["light", "dark"] {
            let colour = hex(colours[scheme].as_str().unwrap()).unwrap();
            assert_eq!(colour.3, 255, "{scheme}");
        }
    }
}
