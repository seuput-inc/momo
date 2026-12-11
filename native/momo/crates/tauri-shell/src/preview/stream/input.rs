//! A viewer's gestures and keys (`PreviewStreamInput` in `src/shared/preview.ts`) as what the offscreen page accepts,
//! ported from main's `web/preview-input.ts` (Stage 2 B3-48, #436): Electron's `sendInputEvent` mouse, wheel and key
//! events (they reach the page through the browser process as real input: `isTrusted`, user activation and the C143
//! real-input gate hold, `electron_input.rs`), committed text, and the page's zoom for a pinch.
//!
//! There is no touch type, so a touch becomes the mouse event it means: a tap is a click, a one-finger drag a wheel
//! scroll, a long press a right click, a long press and drag a left-button drag. A page that needs
//! `pointerType: "touch"` sees a mouse; holding a debugger on the page instead would turn `choose` off.

use serde_json::{Value, json};

/// The most events one `input` call carries, the longest text, and the largest wheel step: a phone cannot mean more.
pub const BATCH_MAX: usize = 64;
const TEXT_MAX: usize = 10_000;
const KEY_MAX: usize = 32;
const WHEEL_MAX: f64 = 5000.0;
const PINCH_MIN: f64 = 0.5;
const PINCH_MAX: f64 = 2.0;
const MODIFIERS: [&str; 4] = ["shift", "control", "alt", "meta"];

/// The size of the page's window in the units input events take (DIPs); gestures arrive as fractions of it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Surface {
    pub width: f64,
    pub height: f64,
    /// Window DIPs per CSS px of the frame the viewer shows (`profile.dpr / host screen scale`, main's
    /// `placeStreamed`): a wheel delta arrives in the frame's CSS px.
    pub scale: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Op {
    /// An Electron input event (`electron_input::commands` takes it).
    Event(Value),
    Text(String),
    /// Multiply the page's zoom by this.
    Pinch(f64),
}

#[derive(Debug, Clone, PartialEq)]
enum Input {
    Tap { x: f64, y: f64, count: u8 },
    Context { x: f64, y: f64 },
    Drag { phase: Phase, x: f64, y: f64 },
    Hover { x: f64, y: f64 },
    Wheel { x: f64, y: f64, dx: f64, dy: f64 },
    Pinch(f64),
    Key { key: String, mods: Vec<String> },
    Text(String),
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Phase {
    Start,
    Move,
    End,
}

fn finite(value: &Value, key: &str) -> Option<f64> {
    value[key].as_f64().filter(|number| number.is_finite())
}

/// One input as main's zod schema took it; anything else is None.
fn parse(value: &Value) -> Option<Input> {
    value.as_object()?;
    let point = || Some((finite(value, "x")?, finite(value, "y")?));
    Some(match value["t"].as_str()? {
        "tap" => {
            let (x, y) = point()?;
            let count = match value.get("count") {
                None => 1,
                Some(count) => count.as_u64().filter(|count| (1..=3).contains(count))? as u8,
            };
            Input::Tap { x, y, count }
        }
        "context" => {
            let (x, y) = point()?;
            Input::Context { x, y }
        }
        "drag" => {
            let (x, y) = point()?;
            let phase = match value["phase"].as_str()? {
                "start" => Phase::Start,
                "move" => Phase::Move,
                "end" => Phase::End,
                _ => return None,
            };
            Input::Drag { phase, x, y }
        }
        "hover" => {
            let (x, y) = point()?;
            Input::Hover { x, y }
        }
        "wheel" => {
            let (x, y) = point()?;
            Input::Wheel {
                x,
                y,
                dx: finite(value, "dx")?,
                dy: finite(value, "dy")?,
            }
        }
        "pinch" => Input::Pinch(finite(value, "scale").filter(|scale| *scale > 0.0)?),
        "key" => {
            let key = value["key"].as_str()?;
            let units = key.encode_utf16().count();
            if units == 0 || units > KEY_MAX {
                return None;
            }
            let mods = match value.get("mods") {
                None => Vec::new(),
                Some(mods) => {
                    let mods = mods.as_array()?;
                    if mods.len() > MODIFIERS.len() {
                        return None;
                    }
                    mods.iter()
                        .map(|name| {
                            name.as_str()
                                .filter(|name| MODIFIERS.contains(name))
                                .map(str::to_owned)
                        })
                        .collect::<Option<Vec<_>>>()?
                }
            };
            Input::Key {
                key: key.to_owned(),
                mods,
            }
        }
        "text" => {
            let text = value["text"].as_str()?;
            let units = text.encode_utf16().count();
            if units == 0 || units > TEXT_MAX {
                return None;
            }
            Input::Text(text.to_owned())
        }
        _ => return None,
    })
}

/// A batch as main took it: an array of at most `BATCH_MAX` valid inputs, else None (the whole batch is dropped).
fn batch(value: &Value) -> Option<Vec<Input>> {
    let items = value.as_array()?;
    if items.len() > BATCH_MAX {
        return None;
    }
    items.iter().map(parse).collect()
}

/// The key code and the character a DOM `key` types, or None for a key the page cannot be given.
fn electron_key(key: &str) -> Option<(String, Option<String>)> {
    let named = match key {
        "ArrowLeft" => Some("Left"),
        "ArrowRight" => Some("Right"),
        "ArrowUp" => Some("Up"),
        "ArrowDown" => Some("Down"),
        "Enter" => Some("Enter"),
        "Backspace" => Some("Backspace"),
        "Delete" => Some("Delete"),
        "Tab" => Some("Tab"),
        "Escape" => Some("Escape"),
        "Home" => Some("Home"),
        "End" => Some("End"),
        "PageUp" => Some("PageUp"),
        "PageDown" => Some("PageDown"),
        "Insert" => Some("Insert"),
        " " => Some("Space"),
        _ => None,
    };
    if let Some(named) = named {
        // Keys that also type something: a text field only changes on the `char` event that follows.
        let char = match key {
            "Enter" => Some("\r".to_owned()),
            " " => Some(" ".to_owned()),
            _ => None,
        };
        return Some((named.to_owned(), char));
    }
    if let Some(number) = key.strip_prefix('F')
        && let Ok(number) = number.parse::<u8>()
        && (1..=24).contains(&number)
        && number.to_string() == key[1..]
    {
        return Some((key.to_owned(), None));
    }
    // A single typed character (one code point, so an emoji is still one key).
    let mut chars = key.chars();
    if chars.next().is_some() && chars.next().is_none() {
        return Some((key.to_owned(), Some(key.to_owned())));
    }
    None
}

/// A DOM wheel delta as Electron's: opposite sign, capped, and a zero stays a plain zero.
fn flip_wheel(delta: f64) -> f64 {
    if delta == 0.0 {
        0.0
    } else {
        -delta.clamp(-WHEEL_MAX, WHEEL_MAX)
    }
}

/// A viewer's gesture state: a left-button drag in progress carries the button on its moves.
#[derive(Debug, Default)]
pub struct Mapper {
    dragging: bool,
}

impl Mapper {
    /// The ops of a batch, in order; None for a malformed batch, which is dropped whole as main dropped it.
    pub fn map_batch(&mut self, raw: &Value, surface: Surface) -> Option<Vec<Op>> {
        Some(
            batch(raw)?
                .into_iter()
                .flat_map(|input| self.map(input, surface))
                .collect(),
        )
    }

    fn map(&mut self, input: Input, surface: Surface) -> Vec<Op> {
        let point = |x: f64, y: f64| {
            (
                (x.clamp(0.0, 1.0) * (surface.width - 1.0).max(0.0)).round() as i64,
                (y.clamp(0.0, 1.0) * (surface.height - 1.0).max(0.0)).round() as i64,
            )
        };
        let mouse = |kind: &str, (x, y): (i64, i64), extra: Value| {
            let mut event = json!({"type": kind, "x": x, "y": y});
            if let (Some(event), Some(extra)) = (event.as_object_mut(), extra.as_object()) {
                event.extend(extra.clone());
            }
            Op::Event(event)
        };
        let click = |button: &str, count: u8| json!({"button": button, "clickCount": count});
        match input {
            Input::Tap { x, y, count } => {
                let at = point(x, y);
                vec![
                    mouse("mouseMove", at, json!({})),
                    mouse("mouseDown", at, click("left", count)),
                    mouse("mouseUp", at, click("left", count)),
                ]
            }
            Input::Context { x, y } => {
                let at = point(x, y);
                vec![
                    mouse("mouseMove", at, json!({})),
                    mouse("mouseDown", at, click("right", 1)),
                    mouse("mouseUp", at, click("right", 1)),
                ]
            }
            Input::Drag { phase, x, y } => {
                let at = point(x, y);
                match phase {
                    Phase::Start => {
                        self.dragging = true;
                        vec![
                            mouse("mouseMove", at, json!({})),
                            mouse("mouseDown", at, click("left", 1)),
                        ]
                    }
                    _ if !self.dragging => Vec::new(),
                    Phase::Move => vec![mouse(
                        "mouseMove",
                        at,
                        json!({"modifiers": ["leftbuttondown"]}),
                    )],
                    Phase::End => {
                        self.dragging = false;
                        vec![mouse("mouseUp", at, click("left", 1))]
                    }
                }
            }
            Input::Hover { x, y } if !self.dragging => {
                vec![mouse("mouseMove", point(x, y), json!({}))]
            }
            Input::Hover { .. } => Vec::new(),
            // Electron's wheel delta has the opposite sign of the DOM's: positive scrolls the content down.
            Input::Wheel { x, y, dx, dy } => vec![mouse(
                "mouseWheel",
                point(x, y),
                json!({
                    "deltaX": flip_wheel(dx * surface.scale),
                    "deltaY": flip_wheel(dy * surface.scale),
                    "hasPreciseScrollingDeltas": true,
                    "canScroll": true,
                }),
            )],
            Input::Pinch(scale) => vec![Op::Pinch(scale.clamp(PINCH_MIN, PINCH_MAX))],
            Input::Text(text) => vec![Op::Text(text)],
            Input::Key { key, mods } => {
                let Some((code, char)) = electron_key(&key) else {
                    return Vec::new();
                };
                let event = |kind: &str, code: &str| {
                    let mut event = json!({"type": kind, "keyCode": code});
                    if !mods.is_empty() {
                        event["modifiers"] = json!(mods);
                    }
                    Op::Event(event)
                };
                let mut events = vec![event("keyDown", &code)];
                // A shortcut (Ctrl or Meta held) is a command, never a typed character.
                let command = mods.iter().any(|name| name == "control" || name == "meta");
                if let Some(char) = char.filter(|_| !command) {
                    events.push(event("char", &char));
                }
                events.push(event("keyUp", &code));
                events
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SURFACE: Surface = Surface {
        width: 391.0,
        height: 845.0,
        scale: 1.0,
    };

    fn map(mapper: &mut Mapper, input: Value) -> Vec<Op> {
        mapper
            .map_batch(&json!([input]), SURFACE)
            .expect("valid input")
    }

    fn events(ops: &[Op]) -> Vec<Value> {
        ops.iter()
            .map(|op| match op {
                Op::Event(event) => event.clone(),
                other => panic!("not an event: {other:?}"),
            })
            .collect()
    }

    #[test]
    fn a_tap_is_a_click_at_its_point_of_the_window() {
        let ops = map(
            &mut Mapper::default(),
            json!({"t":"tap","x":0.5,"y":0.25,"count":2}),
        );
        assert_eq!(
            events(&ops),
            vec![
                json!({"type":"mouseMove","x":195,"y":211}),
                json!({"type":"mouseDown","x":195,"y":211,"button":"left","clickCount":2}),
                json!({"type":"mouseUp","x":195,"y":211,"button":"left","clickCount":2}),
            ]
        );
        let outside = map(&mut Mapper::default(), json!({"t":"context","x":2,"y":-1}));
        assert_eq!(
            events(&outside)[1],
            json!({"type":"mouseDown","x":390,"y":0,"button":"right","clickCount":1})
        );
    }

    #[test]
    fn a_drag_holds_the_button_and_a_stray_move_is_dropped() {
        let mut mapper = Mapper::default();
        assert!(map(&mut mapper, json!({"t":"drag","phase":"move","x":0,"y":0})).is_empty());
        assert_eq!(
            map(&mut mapper, json!({"t":"drag","phase":"start","x":0,"y":0})).len(),
            2
        );
        assert_eq!(
            events(&map(
                &mut mapper,
                json!({"t":"drag","phase":"move","x":0,"y":0})
            ))[0]["modifiers"],
            json!(["leftbuttondown"])
        );
        assert!(map(&mut mapper, json!({"t":"hover","x":0,"y":0})).is_empty());
        assert_eq!(
            events(&map(
                &mut mapper,
                json!({"t":"drag","phase":"end","x":0,"y":0})
            ))[0]["type"],
            "mouseUp"
        );
        assert_eq!(map(&mut mapper, json!({"t":"hover","x":0,"y":0})).len(), 1);
    }

    #[test]
    fn a_wheel_is_flipped_scaled_and_capped() {
        let mut mapper = Mapper::default();
        let ops = mapper
            .map_batch(
                &json!([{"t":"wheel","x":0,"y":0,"dx":0,"dy":240}]),
                Surface {
                    scale: 2.0,
                    ..SURFACE
                },
            )
            .unwrap();
        let event = &events(&ops)[0];
        assert_eq!(event["deltaY"], json!(-480.0));
        assert_eq!(event["deltaX"], json!(0.0));
        assert_eq!(event["hasPreciseScrollingDeltas"], json!(true));
        let capped = map(
            &mut mapper,
            json!({"t":"wheel","x":0,"y":0,"dx":-9000,"dy":9000}),
        );
        assert_eq!(events(&capped)[0]["deltaX"], json!(5000.0));
        assert_eq!(events(&capped)[0]["deltaY"], json!(-5000.0));
    }

    #[test]
    fn keys_type_their_character_unless_they_are_a_shortcut() {
        let mut mapper = Mapper::default();
        let typed = events(&map(&mut mapper, json!({"t":"key","key":"a"})));
        assert_eq!(
            typed,
            vec![
                json!({"type":"keyDown","keyCode":"a"}),
                json!({"type":"char","keyCode":"a"}),
                json!({"type":"keyUp","keyCode":"a"}),
            ]
        );
        let enter = events(&map(&mut mapper, json!({"t":"key","key":"Enter"})));
        assert_eq!(enter[1], json!({"type":"char","keyCode":"\r"}));
        let shortcut = events(&map(
            &mut mapper,
            json!({"t":"key","key":"c","mods":["meta"]}),
        ));
        assert_eq!(shortcut.len(), 2);
        assert_eq!(shortcut[0]["modifiers"], json!(["meta"]));
        assert_eq!(
            events(&map(&mut mapper, json!({"t":"key","key":"F12"})))[0]["keyCode"],
            "F12"
        );
        assert_eq!(
            events(&map(&mut mapper, json!({"t":"key","key":"ArrowLeft"}))).len(),
            2
        );
        assert_eq!(
            events(&map(&mut mapper, json!({"t":"key","key":"😀"}))).len(),
            3
        );
        for unknown in ["F25", "F01", "Shift", "Unidentified"] {
            assert!(
                map(&mut mapper, json!({"t":"key","key":unknown})).is_empty(),
                "{unknown}"
            );
        }
    }

    #[test]
    fn a_pinch_is_bounded_and_text_passes_whole() {
        let mut mapper = Mapper::default();
        assert_eq!(
            map(&mut mapper, json!({"t":"pinch","scale":9})),
            vec![Op::Pinch(2.0)]
        );
        assert_eq!(
            map(&mut mapper, json!({"t":"pinch","scale":0.1})),
            vec![Op::Pinch(0.5)]
        );
        assert_eq!(
            map(&mut mapper, json!({"t":"text","text":"한글"})),
            vec![Op::Text("한글".into())]
        );
    }

    #[test]
    fn a_malformed_or_oversized_batch_is_dropped_whole() {
        let mut mapper = Mapper::default();
        for bad in [
            json!({"t":"tap","x":0,"y":0}),
            json!([{"t":"tap","x":0,"y":0},{"t":"tap","x":"a","y":0}]),
            json!([{"t":"tap","x":0,"y":0,"count":4}]),
            json!([{"t":"pinch","scale":0}]),
            json!([{"t":"text","text":""}]),
            json!([{"t":"key","key":"a","mods":["hyper"]}]),
            json!([{"t":"drag","phase":"lift","x":0,"y":0}]),
            json!([{"t":"swipe"}]),
            json!(vec![json!({"t":"hover","x":0,"y":0}); BATCH_MAX + 1]),
        ] {
            assert_eq!(mapper.map_batch(&bad, SURFACE), None, "{bad}");
        }
        assert_eq!(mapper.map_batch(&json!([]), SURFACE), Some(Vec::new()));
    }
}
