//! The macOS message box stays on the screen however long its text is (the W01 review's blocker 3: a 150-line setup
//! script as NSAlert's informative text made the window 2,601 pt tall and put Allow and Don't allow below the screen).
//! AppKit builds windows on the main thread only, so this test has no libtest harness: `main` is the main thread.
#![allow(unsafe_code)]

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
fn main() {
    mac::run();
}

#[cfg(target_os = "macos")]
mod mac {
    use objc2::rc::Retained;
    use objc2::runtime::AnyObject;
    use objc2::{MainThreadMarker, class, msg_send};
    use objc2_foundation::{NSArray, NSRect, NSString};
    use serde_json::json;
    use shell_core::dialog_spec::MessageBoxSpec;
    use shell_core::sys_mac::dialogs::alert;

    /// The tallest the box may be: the visible height of a 13-inch MacBook's screen, menu bar and Dock taken off.
    const MOST_HEIGHT: f64 = 700.0;

    /// A setup hook as people write them: a comment on most lines and the command that matters last.
    fn script(lines: usize) -> String {
        let mut text = String::from("#!/bin/sh\nset -e\n");
        for line in 0..lines - 3 {
            text.push_str(&format!("# step {line}: prepare the checkout\n"));
        }
        text.push_str("bun install --frozen-lockfile\n");
        text
    }

    const BODY: &str = ".momo/worktree-setup is not the setup script approved for /Users/someone/code/project, so it did not run in /Users/someone/.omp/wt/project-feature; the worktree is ready without it.\n\nAllow runs exactly the text below there now, and again whenever this same text comes back. Don't allow keeps it from running; you are asked again the next time it appears.";

    fn text_of(value: Option<Retained<NSString>>) -> String {
        value.map(|text| text.to_string()).unwrap_or_default()
    }

    /// Lays `spec`'s alert out as `runModal` would and checks it fits and shows `script` whole.
    fn check(case: &str, spec: &MessageBoxSpec, script: &str) {
        let alert = alert(spec);
        // SAFETY: NSAlert, NSWindow, NSView and NSScreen messages on the main thread, each with its declared types.
        unsafe {
            let _: () = msg_send![&*alert, layout];
            let window: Retained<AnyObject> = msg_send![&*alert, window];
            let frame: NSRect = msg_send![&*window, frame];
            println!(
                "mac_alert: {case}: {} x {} pt",
                frame.size.width, frame.size.height
            );
            let mut most = MOST_HEIGHT;
            let screen: Option<Retained<AnyObject>> = msg_send![class!(NSScreen), mainScreen];
            if let Some(screen) = screen {
                let visible: NSRect = msg_send![&*screen, visibleFrame];
                most = most.min(visible.size.height);
            }
            assert!(
                frame.size.height <= most && frame.size.width <= 760.0,
                "{case}: the alert is {} x {} pt, past {most} pt",
                frame.size.width,
                frame.size.height
            );
            let content: Retained<AnyObject> = msg_send![&*window, contentView];
            let bounds: NSRect = msg_send![&*content, bounds];
            // `MOMO_ALERT_PNG=<folder>`: each case's alert as a picture, to look at.
            if let Some(folder) = std::env::var_os("MOMO_ALERT_PNG") {
                let image: Retained<AnyObject> =
                    msg_send![&*content, bitmapImageRepForCachingDisplayInRect: bounds];
                let _: () =
                    msg_send![&*content, cacheDisplayInRect: bounds, toBitmapImageRep: &*image];
                let properties = objc2_foundation::NSDictionary::<NSString, AnyObject>::new();
                // NSBitmapImageFileTypePNG.
                let png: Retained<AnyObject> =
                    msg_send![&*image, representationUsingType: 4usize, properties: &*properties];
                let file = std::path::Path::new(&folder).join(format!("{case}.png"));
                let file = NSString::from_str(&file.to_string_lossy());
                let _: bool = msg_send![&*png, writeToFile: &*file, atomically: true];
            }
            let buttons: Retained<NSArray<AnyObject>> = msg_send![&*alert, buttons];
            for index in 0..buttons.count() {
                let button: Retained<AnyObject> = msg_send![&*buttons, objectAtIndex: index];
                let at: NSRect = msg_send![&*button, frame];
                assert!(
                    at.origin.y >= 0.0 && at.origin.y + at.size.height <= bounds.size.height,
                    "{case}: button {index} at y {} is outside the window",
                    at.origin.y
                );
            }
            let inline = text_of(msg_send![&*alert, informativeText]);
            assert!(
                inline.chars().count() <= 1_000,
                "{case}: {} characters as the alert's own text",
                inline.chars().count()
            );
            let accessory: Option<Retained<AnyObject>> = msg_send![&*alert, accessoryView];
            let boxed = accessory.map(|scroll| {
                let size: NSRect = msg_send![&*scroll, frame];
                assert!(
                    size.size.height <= 320.0 && size.size.width <= 560.0,
                    "{case}: the text box is {} x {} pt",
                    size.size.width,
                    size.size.height
                );
                let has_scroller: bool = msg_send![&*scroll, hasVerticalScroller];
                assert!(has_scroller, "{case}: the text box cannot scroll");
                let view: Retained<AnyObject> = msg_send![&*scroll, documentView];
                let editable: bool = msg_send![&*view, isEditable];
                let selectable: bool = msg_send![&*view, isSelectable];
                assert!(
                    !editable && selectable,
                    "{case}: the text box must be read-only and selectable"
                );
                text_of(msg_send![&*view, string])
            });
            let shown = format!("{inline}\n{}", boxed.unwrap_or_default());
            assert!(
                shown.contains(script),
                "{case}: the script is not shown whole"
            );
        }
    }

    /// Runs every case and fails once with all that went wrong, so one case never hides another.
    fn each(cases: Vec<(&str, MessageBoxSpec, String)>) {
        let failed: Vec<String> = cases
            .into_iter()
            .filter_map(|(case, spec, script)| {
                std::panic::catch_unwind(|| check(case, &spec, &script))
                    .err()
                    .map(|panic| {
                        panic
                            .downcast_ref::<String>()
                            .cloned()
                            .unwrap_or_else(|| case.to_owned())
                    })
            })
            .collect();
        assert!(failed.is_empty(), "{}", failed.join("\n"));
    }

    pub fn run() {
        assert!(MainThreadMarker::new().is_some(), "not on the main thread");
        // SAFETY: the shared application on the main thread.
        let _: Retained<AnyObject> = unsafe { msg_send![class!(NSApplication), sharedApplication] };
        let lines = script(150);
        assert!(lines.len() > 2_400, "{} bytes", lines.len());
        let buttons = json!(["Allow", "Don't allow"]);
        let title = "Run this worktree setup script?";
        // How ipc.ts asks: the explanation as the detail, the script in its own scrolling box.
        let mut cases = Vec::new();
        for (case, text) in [("150 lines", lines.clone()), ("256 KiB", script(9_000))] {
            let spec = MessageBoxSpec::from_json(&json!({
                "type": "question", "title": title, "message": title, "detail": BODY,
                "scrollText": text, "buttons": buttons, "defaultId": 1, "cancelId": 1,
            }));
            cases.push((case, spec, text));
        }
        // A long detail on its own scrolls too: the script in the detail, as the approval sent it before.
        let spec = MessageBoxSpec::from_json(&json!({
            "type": "question", "title": title, "message": title,
            "detail": format!("{BODY}\n\n{lines}"), "buttons": buttons, "defaultId": 1, "cancelId": 1,
        }));
        cases.push(("150 lines in the detail", spec, lines));
        each(cases);
        // A short detail is the alert's own text, as before.
        let spec = MessageBoxSpec::from_json(&json!({
            "type": "question", "message": "Quit?", "detail": "Two tabs are working.", "buttons": buttons,
        }));
        let alert = alert(&spec);
        // SAFETY: NSAlert messages on the main thread.
        let (inline, accessory): (Option<Retained<NSString>>, Option<Retained<AnyObject>>) = unsafe {
            (
                msg_send![&*alert, informativeText],
                msg_send![&*alert, accessoryView],
            )
        };
        assert_eq!(text_of(inline), "Two tabs are working.");
        assert!(accessory.is_none());
        println!("mac_alert: ok");
    }
}
