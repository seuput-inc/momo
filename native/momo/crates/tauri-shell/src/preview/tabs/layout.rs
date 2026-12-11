//! Geometry of the Preview's native views and the responsive frame of a streamed page (main's `previewLayout`,
//! moved here with the tab table). A resize places both native views before its event returns.
use serde::{Deserialize, Serialize};

/// JavaScript's `Math.round`: halves go up.
pub(super) fn js_round(value: f64) -> f64 {
    let floor = value.floor();
    if value - floor >= 0.5 {
        floor + 1.0
    } else {
        floor
    }
}

const DOCK_MIN: f64 = 120.0;
const DOCK_SHARE: f64 = 0.4;
/// Chromium's smallest page zoom factor.
const MIN_FRAME_SCALE: f64 = 0.25;

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
pub(super) struct Bounds {
    #[serde(default = "invalid_coordinate", deserialize_with = "coordinate")]
    pub(super) x: f64,
    #[serde(default = "invalid_coordinate", deserialize_with = "coordinate")]
    pub(super) y: f64,
    #[serde(default = "invalid_coordinate", deserialize_with = "coordinate")]
    pub(super) width: f64,
    #[serde(default = "invalid_coordinate", deserialize_with = "coordinate")]
    pub(super) height: f64,
}

// JSON.stringify omits undefined and sends non-finite coordinates as null. Both hide the surface.
fn invalid_coordinate() -> f64 {
    f64::NAN
}

fn coordinate<'de, D: serde::Deserializer<'de>>(d: D) -> Result<f64, D::Error> {
    Ok(serde_json::Value::deserialize(d)?
        .as_f64()
        .unwrap_or(f64::NAN))
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Size {
    pub(super) width: f64,
    pub(super) height: f64,
}

pub(super) struct Layout {
    pub(super) bounds: Bounds,
    pub(super) frame: Option<Size>,
    pub(super) window: Option<[f64; 2]>,
    pub(super) docked: bool,
    pub(super) visible: bool,
    pub(super) zoom: f64,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Surface {
    pub(super) bounds: Option<Bounds>,
    pub(super) visible: bool,
}

pub(super) struct Placement {
    pub(super) page: Surface,
    pub(super) dock: Option<Surface>,
    pub(super) factor: f64,
}

impl Bounds {
    /// The page keeps at least 120 DIPs above the dock when both can fit that much.
    fn split_dock(self) -> (Self, Self) {
        let dock_height = if self.height >= DOCK_MIN * 2.0 {
            (self.height * DOCK_SHARE).clamp(DOCK_MIN, self.height - DOCK_MIN)
        } else {
            self.height / 2.0
        };
        let height = js_round(self.height - dock_height);
        (
            Self { height, ..self },
            Self {
                y: self.y + height,
                height: self.height - height,
                ..self
            },
        )
    }

    /// Fit whole pixels first. The exact zoom those pixels imply preserves the page's CSS viewport width.
    fn fit(self, frame: Option<Size>) -> (Self, f64) {
        let Some(frame) = frame.filter(|_| self.width > 0.0 && self.height > 0.0) else {
            return (self, 1.0);
        };
        let fit = (self.width / frame.width)
            .min(self.height / frame.height)
            .clamp(MIN_FRAME_SCALE, 1.0);
        let width = js_round(self.width).min(js_round(frame.width * fit));
        let height = js_round(self.height).min(js_round(frame.height * fit));
        (
            Self {
                x: js_round(self.x + (self.width - width) / 2.0),
                width,
                height,
                ..self
            },
            (width / frame.width).max(MIN_FRAME_SCALE),
        )
    }

    fn surface(self, window: Option<[f64; 2]>, visible: bool) -> Surface {
        if ![self.x, self.y, self.width, self.height]
            .into_iter()
            .all(f64::is_finite)
        {
            return Surface {
                bounds: None,
                visible: false,
            };
        }
        let bounds = if let Some([w, h]) = window {
            let x = js_round(self.x).min(w).max(0.0);
            let y = js_round(self.y).min(h).max(0.0);
            Self {
                x,
                y,
                width: js_round(self.width).min(w - x).max(0.0),
                height: js_round(self.height).min(h - y).max(0.0),
            }
        } else {
            self
        };
        Surface {
            bounds: Some(bounds),
            visible: visible && bounds.width > 0.0 && bounds.height > 0.0,
        }
    }
}

impl Layout {
    pub(super) fn place(self) -> Placement {
        let (page, dock) = if self.docked {
            let (page, dock) = self.bounds.split_dock();
            (page, Some(dock.surface(self.window, self.visible)))
        } else {
            (self.bounds, None)
        };
        let (page, fit) = page.fit(self.frame);
        Placement {
            page: page.surface(self.window, self.visible),
            dock,
            factor: (self.zoom * fit).max(MIN_FRAME_SCALE),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f64, y: f64, width: f64, height: f64) -> Bounds {
        Bounds {
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn clips_only_native_views_and_hides_invalid_or_empty_surfaces() {
        let bounds = rect(800.2, 100.7, 500.0, 900.0);
        let page = bounds.surface(Some([1000.0, 700.0]), true);
        assert_eq!(page.bounds, Some(rect(800.0, 101.0, 200.0, 599.0)));
        assert!(page.visible);
        assert_eq!(bounds.surface(None, true).bounds, Some(bounds));
        let small = rect(0.0, 0.0, 10.0, 10.0);
        for json in [
            r#"{"y":0,"width":10,"height":10}"#,
            r#"{"x":"0","y":0,"width":10,"height":10}"#,
        ] {
            let invalid: Bounds = serde_json::from_str(json).unwrap();
            assert!(invalid.surface(Some([100.0, 100.0]), true).bounds.is_none());
        }
        for (input, visible, expected) in [
            (small, false, Some(small)),
            (
                Bounds { x: 1000.0, ..small },
                true,
                Some(rect(100.0, 0.0, 0.0, 10.0)),
            ),
            (
                Bounds {
                    x: f64::NAN,
                    ..small
                },
                true,
                None,
            ),
        ] {
            let surface = input.surface(Some([100.0, 100.0]), visible);
            assert_eq!(surface.bounds, expected);
            assert!(!surface.visible);
        }
    }

    #[test]
    fn centers_frames_at_whole_pixels_and_preserves_their_css_width() {
        let panel = rect(100.0, 50.0, 600.0, 1000.0);
        let phone = Some(Size {
            width: 390.0,
            height: 844.0,
        });
        assert_eq!(panel.fit(None), (panel, 1.0));
        assert_eq!(panel.fit(phone), (rect(205.0, 50.0, 390.0, 844.0), 1.0));
        assert_eq!(
            panel.fit(Some(Size {
                width: 768.0,
                height: 1024.0
            })),
            (rect(100.0, 50.0, 600.0, 800.0), 600.0 / 768.0)
        );
        let small = rect(0.0, 0.0, 100.0, 100.0);
        assert_eq!(
            small.fit(Some(Size {
                width: 1366.0,
                height: 768.0
            })),
            (small, 0.25)
        );
        let empty = rect(0.0, 0.0, 0.0, 0.0);
        assert_eq!(empty.fit(phone), (empty, 1.0));
        let negative = rect(-5.0, 7.5, 391.0, 845.0);
        assert_eq!(negative.fit(phone).0, rect(-4.0, 7.5, 390.0, 844.0));
    }

    #[test]
    fn fits_above_the_dock_before_clipping_to_the_owner() {
        for (height, page_height, dock_height) in [(601.0, 361.0, 240.0), (201.0, 101.0, 100.0)] {
            let layout = Layout {
                bounds: rect(20.0, 10.0, 450.0, height),
                frame: None,
                window: Some([400.0, 700.0]),
                docked: true,
                visible: true,
                zoom: 1.5,
            }
            .place();
            assert_eq!(
                layout.page.bounds,
                Some(rect(20.0, 10.0, 380.0, page_height))
            );
            assert_eq!(
                layout.dock.unwrap().bounds,
                Some(rect(20.0, 10.0 + page_height, 380.0, dock_height))
            );
            assert_eq!(layout.factor, 1.5);
        }
    }
}
