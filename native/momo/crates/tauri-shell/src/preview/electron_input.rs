//! `webContents.sendInputEvent` (`wc.input`): Electron's mouse, wheel and keyboard input events as the
//! `Input.dispatch*` DevTools commands that reach the page through the browser process the same way.

use crate::wire::WireError;
use serde_json::{Value, json};

fn invalid(message: impl Into<String>) -> WireError {
    WireError::new("invalid", message)
}

fn modifiers(event: &Value) -> impl Iterator<Item = &str> {
    event["modifiers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
}

fn modifier_bits(event: &Value) -> u32 {
    modifiers(event).fold(0, |bits, modifier| {
        bits | match modifier.to_lowercase().as_str() {
            "alt" => 1,
            "control" | "ctrl" => 2,
            "meta" | "command" | "cmd" => 4,
            "shift" => 8,
            _ => 0,
        }
    })
}

fn button_bit(button: &str) -> Option<u32> {
    match button {
        "left" => Some(1),
        "right" => Some(2),
        "middle" => Some(4),
        _ => None,
    }
}

fn held_buttons(event: &Value) -> u32 {
    modifiers(event).fold(0, |bits, modifier| {
        bits | modifier
            .strip_suffix("buttondown")
            .and_then(button_bit)
            .unwrap_or(0)
    })
}

/// The DOM `key`, DOM `code` and virtual-key code of an Electron `keyCode` (US layout).
fn key_info(key_code: &str) -> (String, String, u32) {
    let named = |key: &str, code: &str, vk| (key.to_owned(), code.to_owned(), vk);
    let named = match key_code {
        "Left" => Some(named("ArrowLeft", "ArrowLeft", 37)),
        "Right" => Some(named("ArrowRight", "ArrowRight", 39)),
        "Up" => Some(named("ArrowUp", "ArrowUp", 38)),
        "Down" => Some(named("ArrowDown", "ArrowDown", 40)),
        "Enter" | "Return" => Some(named("Enter", "Enter", 13)),
        "Backspace" => Some(named("Backspace", "Backspace", 8)),
        "Delete" => Some(named("Delete", "Delete", 46)),
        "Tab" => Some(named("Tab", "Tab", 9)),
        "Escape" | "Esc" => Some(named("Escape", "Escape", 27)),
        "Home" => Some(named("Home", "Home", 36)),
        "End" => Some(named("End", "End", 35)),
        "PageUp" => Some(named("PageUp", "PageUp", 33)),
        "PageDown" => Some(named("PageDown", "PageDown", 34)),
        "Insert" => Some(named("Insert", "Insert", 45)),
        "Space" => Some(named(" ", "Space", 32)),
        _ => None,
    };
    if let Some(info) = named {
        return info;
    }
    let same = |code: String, vk| (key_code.to_owned(), code, vk);
    if let Some(n) = key_code
        .strip_prefix('F')
        .filter(|n| !n.starts_with('0') && n.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|n| n.parse::<u32>().ok())
        .filter(|n| (1..=24).contains(n))
    {
        return same(key_code.to_owned(), 111 + n);
    }
    let mut chars = key_code.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        if c.is_ascii_alphabetic() {
            let upper = c.to_ascii_uppercase();
            return same(format!("Key{upper}"), u32::from(upper));
        }
        if c.is_ascii_digit() {
            return same(format!("Digit{c}"), u32::from(c));
        }
        let punctuation = match c {
            ';' => Some(("Semicolon", 186)),
            '=' => Some(("Equal", 187)),
            ',' => Some(("Comma", 188)),
            '-' => Some(("Minus", 189)),
            '.' => Some(("Period", 190)),
            '/' => Some(("Slash", 191)),
            '`' => Some(("Backquote", 192)),
            '[' => Some(("BracketLeft", 219)),
            '\\' => Some(("Backslash", 220)),
            ']' => Some(("BracketRight", 221)),
            '\'' => Some(("Quote", 222)),
            _ => None,
        };
        if let Some((code, vk)) = punctuation {
            return same(code.to_owned(), vk);
        }
    }
    same(String::new(), 0)
}

fn coordinate(event: &Value, field: &str, zoom: f64) -> Result<f64, WireError> {
    event[field]
        .as_f64()
        .map(|value| value / zoom)
        .ok_or_else(|| invalid(format!("input {field} must be a number")))
}

/// The DevTools commands that deliver `event`. Positions are window DIPs divided by page zoom; a zoom that is not a
/// finite number above 0 is refused, since a coordinate sent as if the page were unzoomed would land on another
/// element. Wheel magnitudes instead need native pixels: Blink divides DOM wheel deltas by devicePixelRatio, while
/// CDP's input handler does not multiply them by the emulated device scale (wheel_event.cc and input_handler.cc in
/// Chromium). Keys and text have no position and pass as they are.
pub fn commands(
    event: &Value,
    zoom: f64,
    native_scale: f64,
) -> Result<Vec<(&'static str, Value)>, WireError> {
    let kind = event["type"]
        .as_str()
        .ok_or_else(|| invalid("input type must be a string"))?;
    let modifiers = modifier_bits(event);
    let zoom = || {
        if zoom.is_finite() && zoom > 0.0 {
            Ok(zoom)
        } else {
            Err(invalid(format!(
                "The page's zoom factor must be a finite number above 0, not {zoom}"
            )))
        }
    };
    const MOUSE: &str = "Input.dispatchMouseEvent";
    const KEY: &str = "Input.dispatchKeyEvent";
    if kind == "mouseWheel" {
        let zoom = zoom()?;
        if !native_scale.is_finite() || native_scale <= 0.0 {
            return Err(invalid(
                "Wheel input requires the page's actual positive native scale factor",
            ));
        }
        // Electron's delta has the opposite sign of the protocol's (positive scrolls the content down there).
        let delta = |field: &str| match event[field].as_f64() {
            None | Some(0.0) => 0.0,
            Some(dips) => -dips * native_scale,
        };
        return Ok(vec![(
            MOUSE,
            json!({
                "type": "mouseWheel",
                "x": coordinate(event, "x", zoom)?,
                "y": coordinate(event, "y", zoom)?,
                "deltaX": delta("deltaX"),
                "deltaY": delta("deltaY"),
                "modifiers": modifiers,
            }),
        )]);
    }
    if let Some(key_code) = event.get("keyCode") {
        let key_code = key_code
            .as_str()
            .ok_or_else(|| invalid("input keyCode must be a string"))?;
        if kind == "char" {
            let text = if key_code == "Enter" { "\r" } else { key_code };
            return Ok(vec![(
                KEY,
                json!({"type": "char", "text": text, "unmodifiedText": text, "key": text, "modifiers": modifiers}),
            )]);
        }
        let (key, code, vk) = key_info(key_code);
        return Ok(vec![(
            KEY,
            json!({
                "type": if kind == "keyUp" { "keyUp" } else { "rawKeyDown" },
                "key": key,
                "code": code,
                "windowsVirtualKeyCode": vk,
                "nativeVirtualKeyCode": vk,
                "modifiers": modifiers,
            }),
        )]);
    }
    let zoom = zoom()?;
    let button = event["button"].as_str().unwrap_or("left");
    let click_count = match &event["clickCount"] {
        Value::Null => json!(1),
        count => count.clone(),
    };
    let held = held_buttons(event);
    let base = |kind: &str, button: &str, buttons: u32| {
        Ok::<_, WireError>(json!({
            "type": kind,
            "x": coordinate(event, "x", zoom)?,
            "y": coordinate(event, "y", zoom)?,
            "modifiers": modifiers,
            "button": button,
            "buttons": buttons,
        }))
    };
    let clicked = |mut params: Value, count: Value| {
        params["clickCount"] = count;
        params
    };
    Ok(match kind {
        "mouseDown" => vec![(
            MOUSE,
            clicked(
                base("mousePressed", button, button_bit(button).unwrap_or(1))?,
                click_count.clone(),
            ),
        )],
        "mouseUp" => vec![(
            MOUSE,
            clicked(base("mouseReleased", button, 0)?, click_count.clone()),
        )],
        "contextMenu" => vec![
            (MOUSE, clicked(base("mousePressed", "right", 2)?, json!(1))),
            (MOUSE, clicked(base("mouseReleased", "right", 0)?, json!(1))),
        ],
        _ => vec![(
            MOUSE,
            base("mouseMoved", if held == 0 { "none" } else { "left" }, held)?,
        )],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sent(event: Value, zoom: f64, native_scale: f64) -> Vec<(&'static str, Value)> {
        commands(&event, zoom, native_scale).unwrap()
    }

    fn one(event: Value, zoom: f64, native_scale: f64) -> Value {
        let mut commands = sent(event, zoom, native_scale);
        assert_eq!(commands.len(), 1);
        commands.remove(0).1
    }

    #[test]
    fn a_click_is_a_move_press_and_release_at_the_zoomed_position() {
        assert_eq!(
            one(json!({"type":"mouseMove","x":200,"y":116}), 2.0, 1.0),
            json!({"type":"mouseMoved","x":100.0,"y":58.0,"modifiers":0,"button":"none","buttons":0})
        );
        assert_eq!(
            sent(
                json!({"type":"mouseDown","x":200,"y":116,"button":"left","clickCount":1}),
                0.5,
                2.0
            ),
            vec![(
                "Input.dispatchMouseEvent",
                json!({"type":"mousePressed","x":400.0,"y":232.0,"modifiers":0,"button":"left","buttons":1,"clickCount":1})
            )]
        );
        assert_eq!(
            one(
                json!({"type":"mouseUp","x":40,"y":12,"button":"middle","clickCount":2}),
                1.0,
                1.0
            ),
            json!({"type":"mouseReleased","x":40.0,"y":12.0,"modifiers":0,"button":"middle","buttons":0,"clickCount":2})
        );
        assert_eq!(
            one(
                json!({"type":"mouseDown","x":0,"y":0,"button":"right"}),
                1.0,
                1.0
            )["buttons"],
            2
        );
    }

    #[test]
    fn a_drag_move_holds_its_buttons_and_modifiers_are_bits() {
        assert_eq!(
            one(
                json!({"type":"mouseMove","x":1,"y":2,"modifiers":["leftbuttondown","middlebuttondown","Shift","cmd"]}),
                1.0,
                1.0
            ),
            json!({"type":"mouseMoved","x":1.0,"y":2.0,"modifiers":12,"button":"left","buttons":5})
        );
        assert_eq!(
            one(
                json!({"type":"mouseEnter","x":1,"y":2,"modifiers":["alt","Control","meta","LeftButtonDown","bogus"]}),
                1.0,
                1.0
            ),
            json!({"type":"mouseMoved","x":1.0,"y":2.0,"modifiers":7,"button":"none","buttons":0})
        );
    }

    #[test]
    fn a_context_menu_is_a_right_press_and_release() {
        let commands = sent(json!({"type":"contextMenu","x":10,"y":20}), 2.0, 1.0);
        assert_eq!(
            commands,
            vec![
                (
                    "Input.dispatchMouseEvent",
                    json!({"type":"mousePressed","x":5.0,"y":10.0,"modifiers":0,"button":"right","buttons":2,"clickCount":1})
                ),
                (
                    "Input.dispatchMouseEvent",
                    json!({"type":"mouseReleased","x":5.0,"y":10.0,"modifiers":0,"button":"right","buttons":0,"clickCount":1})
                ),
            ]
        );
    }

    #[test]
    fn wheel_positions_follow_zoom_and_magnitudes_follow_native_scale() {
        let wheel = json!({"type":"mouseWheel","x":200,"y":116,"deltaX":-60,"deltaY":-480});
        assert_eq!(
            one(wheel.clone(), 2.0, 1.0),
            json!({"type":"mouseWheel","x":100.0,"y":58.0,"deltaX":60.0,"deltaY":480.0,"modifiers":0})
        );
        assert_eq!(
            one(wheel, 0.5, 2.0),
            json!({"type":"mouseWheel","x":400.0,"y":232.0,"deltaX":120.0,"deltaY":960.0,"modifiers":0})
        );
        // The phone mapper's wheel on a 2x host: half the DIPs of a 1x host, the same native pixels.
        let phone = one(
            json!({"type":"mouseWheel","x":0,"y":0,"deltaX":-30,"deltaY":-240}),
            1.0,
            2.0,
        );
        assert_eq!(
            (phone["deltaX"].clone(), phone["deltaY"].clone()),
            (json!(60.0), json!(480.0))
        );
        let zero = one(
            json!({"type":"mouseWheel","x":5,"y":6,"deltaX":0,"deltaY":40}),
            1.0,
            1.5,
        );
        assert_eq!(zero["deltaX"].as_f64().unwrap().to_bits(), 0.0f64.to_bits());
        assert_eq!(zero["deltaY"], -60.0);
        assert_eq!(
            one(json!({"type":"mouseWheel","x":5,"y":6}), 1.0, 2.0)["deltaY"],
            0.0
        );
    }

    #[test]
    fn a_zoom_or_wheel_scale_that_is_not_positive_and_finite_is_refused() {
        for zoom in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            for event in [
                json!({"type":"mouseMove","x":1,"y":1}),
                json!({"type":"mouseWheel","x":1,"y":1,"deltaY":1}),
            ] {
                let error = commands(&event, zoom, 1.0).unwrap_err();
                assert_eq!(error.code, "invalid");
                assert!(error.message.contains("zoom factor"), "{}", error.message);
            }
        }
        for scale in [0.0, -2.0, f64::NAN] {
            let error =
                commands(&json!({"type":"mouseWheel","x":1,"y":1}), 1.0, scale).unwrap_err();
            assert!(error.message.contains("native scale"), "{}", error.message);
        }
        // Keys have no position: a broken zoom does not stop them.
        assert!(commands(&json!({"type":"keyDown","keyCode":"a"}), 0.0, 0.0).is_ok());
        assert!(commands(&json!({"type":"mouseMove","y":1}), 1.0, 1.0).is_err());
    }

    #[test]
    fn keys_carry_dom_key_code_and_virtual_key() {
        let key = |code: &str, kind: &str| {
            let params = one(json!({"type":kind,"keyCode":code}), 1.0, 1.0);
            (
                params["type"].as_str().unwrap().to_owned(),
                params["key"].as_str().unwrap().to_owned(),
                params["code"].as_str().unwrap().to_owned(),
                params["windowsVirtualKeyCode"].as_u64().unwrap(),
                params["nativeVirtualKeyCode"].as_u64().unwrap(),
            )
        };
        let expect = |kind: &str, k: &str, c: &str, vk: u64| {
            (kind.to_owned(), k.to_owned(), c.to_owned(), vk, vk)
        };
        assert_eq!(
            key("Left", "keyDown"),
            expect("rawKeyDown", "ArrowLeft", "ArrowLeft", 37)
        );
        assert_eq!(
            key("Return", "rawKeyDown"),
            expect("rawKeyDown", "Enter", "Enter", 13)
        );
        assert_eq!(key("Esc", "keyUp"), expect("keyUp", "Escape", "Escape", 27));
        assert_eq!(
            key("Space", "keyDown"),
            expect("rawKeyDown", " ", "Space", 32)
        );
        assert_eq!(key("a", "keyDown"), expect("rawKeyDown", "a", "KeyA", 65));
        assert_eq!(key("Z", "keyUp"), expect("keyUp", "Z", "KeyZ", 90));
        assert_eq!(key("7", "keyDown"), expect("rawKeyDown", "7", "Digit7", 55));
        assert_eq!(key("F1", "keyDown"), expect("rawKeyDown", "F1", "F1", 112));
        assert_eq!(
            key("F24", "keyDown"),
            expect("rawKeyDown", "F24", "F24", 135)
        );
        assert_eq!(key("F25", "keyDown"), expect("rawKeyDown", "F25", "", 0));
        assert_eq!(key("F0", "keyDown"), expect("rawKeyDown", "F0", "", 0));
        assert_eq!(key("F01", "keyDown"), expect("rawKeyDown", "F01", "", 0));
        assert_eq!(key("F+1", "keyDown"), expect("rawKeyDown", "F+1", "", 0));
        assert_eq!(
            key(";", "keyDown"),
            expect("rawKeyDown", ";", "Semicolon", 186)
        );
        assert_eq!(key("'", "keyDown"), expect("rawKeyDown", "'", "Quote", 222));
        assert_eq!(
            key("\\", "keyDown"),
            expect("rawKeyDown", "\\", "Backslash", 220)
        );
        assert_eq!(key("한", "keyDown"), expect("rawKeyDown", "한", "", 0));
        assert_eq!(key("left", "keyDown"), expect("rawKeyDown", "left", "", 0));
        assert_eq!(
            one(
                json!({"type":"keyDown","keyCode":"a","modifiers":["shift"]}),
                1.0,
                1.0
            )["modifiers"],
            8
        );
    }

    #[test]
    fn char_events_keep_their_text_and_enter_is_a_carriage_return() {
        assert_eq!(
            one(
                json!({"type":"char","keyCode":"한","modifiers":["shift"]}),
                1.0,
                1.0
            ),
            json!({"type":"char","text":"한","unmodifiedText":"한","key":"한","modifiers":8})
        );
        assert_eq!(
            one(json!({"type":"char","keyCode":"Enter"}), 1.0, 1.0),
            json!({"type":"char","text":"\r","unmodifiedText":"\r","key":"\r","modifiers":0})
        );
    }
}
