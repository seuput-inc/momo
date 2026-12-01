// UNVERIFIED on macOS: written against objc2 0.6 / objc2-foundation 0.3 and AppKit's headers; never compiled.
//! macOS counterpart of `sys::dialogs`: NSAlert for the message box, NSOpenPanel / NSSavePanel for files. AppKit is
//! reached with runtime `msg_send!` calls (no per-class cargo feature, as in `desk`). Everything runs on the main
//! thread (CEF's UI thread) and is modal.
#![allow(unsafe_code)]

use block2::RcBlock;
use objc2::rc::{Allocated, Retained};
use objc2::runtime::AnyObject;
use objc2::{class, msg_send};
use objc2_foundation::{NSArray, NSPoint, NSRect, NSSize, NSString, NSURL};

use crate::dialog_spec::{
    DialogCancel, FileDialogSpec, MessageBoxResult, MessageBoxSpec, MessageType, ModalSession,
    default_extension, split_default_path,
};

fn ns(text: &str) -> Retained<NSString> {
    NSString::from_str(text)
}

fn string_of(value: Option<Retained<NSString>>) -> String {
    value.map(|s| s.to_string()).unwrap_or_default()
}

/// The scrolling box under a long text (`MessageBoxSpec::mac_text`): wide enough for an 80-column script line in the
/// monospaced font, short enough that the alert with its own text and buttons fits a 13-inch screen.
const BOX_WIDTH: f64 = 540.0;
const BOX_HEIGHT: f64 = 280.0;

/// A read-only, selectable, monospaced text in a fixed-size box that scrolls: the alert's `accessoryView`.
///
/// # Safety
/// Main thread.
unsafe fn scrolling_text(text: &str) -> Retained<AnyObject> {
    // SAFETY: the caller's contract; NSScrollView, NSTextView, NSTextContainer and NSFont messages with arguments of
    // their declared types, each object alive for the call.
    unsafe {
        let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(BOX_WIDTH, BOX_HEIGHT));
        let scroll: Allocated<AnyObject> = msg_send![class!(NSScrollView), alloc];
        let scroll: Retained<AnyObject> = msg_send![scroll, initWithFrame: frame];
        let _: () = msg_send![&*scroll, setHasVerticalScroller: true];
        let _: () = msg_send![&*scroll, setHasHorizontalScroller: false];
        // NSBezelBorder.
        let _: () = msg_send![&*scroll, setBorderType: 2usize];
        let size: NSSize = msg_send![&*scroll, contentSize];
        let view: Allocated<AnyObject> = msg_send![class!(NSTextView), alloc];
        let view: Retained<AnyObject> = msg_send![
            view,
            initWithFrame: NSRect::new(NSPoint::new(0.0, 0.0), size)
        ];
        let _: () = msg_send![&*view, setEditable: false];
        let _: () = msg_send![&*view, setSelectable: true];
        let _: () = msg_send![&*view, setRichText: false];
        let _: () = msg_send![&*view, setVerticallyResizable: true];
        let _: () = msg_send![&*view, setHorizontallyResizable: false];
        let _: () = msg_send![&*view, setMinSize: NSSize::new(0.0, size.height)];
        let _: () = msg_send![&*view, setMaxSize: NSSize::new(f64::MAX, f64::MAX)];
        // NSViewWidthSizable: the text wraps at the box's width.
        let _: () = msg_send![&*view, setAutoresizingMask: 2usize];
        let container: Retained<AnyObject> = msg_send![&*view, textContainer];
        let _: () = msg_send![&*container, setWidthTracksTextView: true];
        // NSFontWeightRegular.
        let font: Retained<AnyObject> =
            msg_send![class!(NSFont), monospacedSystemFontOfSize: 11.0f64, weight: 0.0f64];
        let _: () = msg_send![&*view, setFont: &*font];
        let _: () = msg_send![&*view, setString: &*ns(text)];
        let _: () = msg_send![&*scroll, setDocumentView: &*view];
        scroll
    }
}

/// The NSAlert `message_box` runs for `spec`, configured and not yet shown. Main thread only. A detail past what the
/// alert's own text can hold and every `scrollText` go into a fixed-size scrolling box (`accessoryView`), so the alert
/// and its buttons stay on the screen however long the text is.
pub fn alert(spec: &MessageBoxSpec) -> Retained<AnyObject> {
    let (inline, boxed) = spec.mac_text();
    // SAFETY: NSAlert messages on the main thread; every argument is a live object or a plain value of the declared type.
    unsafe {
        let alert: Retained<AnyObject> = msg_send![class!(NSAlert), new];
        let _: () = msg_send![&*alert, setMessageText: &*ns(&spec.message)];
        let _: () = msg_send![&*alert, setInformativeText: &*ns(&inline)];
        if let Some(text) = boxed {
            let _: () = msg_send![&*alert, setAccessoryView: &*scrolling_text(&text)];
        }
        // NSAlertStyleWarning 0, Informational 1, Critical 2.
        let style: usize = match spec.kind {
            MessageType::Warning => 0,
            MessageType::Error => 2,
            _ => 1,
        };
        let _: () = msg_send![&*alert, setAlertStyle: style];
        if !spec.title.is_empty() {
            let window: Retained<AnyObject> = msg_send![&*alert, window];
            let _: () = msg_send![&*window, setTitle: &*ns(&spec.title)];
        }
        for label in &spec.buttons {
            let _: Retained<AnyObject> = msg_send![&*alert, addButtonWithTitle: &*ns(label)];
        }
        let buttons: Retained<NSArray<AnyObject>> = msg_send![&*alert, buttons];
        for index in 0..spec.buttons.len() {
            let button: Retained<AnyObject> = msg_send![&*buttons, objectAtIndex: index];
            // Return belongs to the default button, Escape to the one that backs out (when it is another one).
            let key = if index == spec.default_id {
                "\r"
            } else if index == spec.cancel_id {
                "\u{1b}"
            } else {
                ""
            };
            let _: () = msg_send![&*button, setKeyEquivalent: &*ns(key)];
        }
        if let Some(label) = &spec.checkbox_label {
            let _: () = msg_send![&*alert, setShowsSuppressionButton: true];
            let checkbox: Retained<AnyObject> = msg_send![&*alert, suppressionButton];
            let _: () = msg_send![&*checkbox, setTitle: &*ns(label)];
            let state: isize = isize::from(spec.checkbox_checked);
            let _: () = msg_send![&*checkbox, setState: state];
        }
        alert
    }
}

/// NSAlert, run as an application-modal dialog (the owner `winId` does not get a sheet: `runModal` blocks the app's
/// main thread until a button is chosen, which is what the caller waits for). A `cancel` queues an `abortModal` on the
/// main queue (served in the modal run loop's common modes), which runs only while this alert's own `ModalSession` is
/// live: the session ends on the main thread as soon as `runModal` returned, so a cancel that arrives late can never
/// end the next alert's session. The answer is `cancelId`.
pub fn message_box(
    _owner: isize,
    spec: &MessageBoxSpec,
    cancel: &DialogCancel,
) -> Result<MessageBoxResult, String> {
    if cancel.is_cancelled() {
        return Ok(MessageBoxResult {
            response: spec.cancel_id,
            checkbox_checked: spec.checkbox_checked,
        });
    }
    let alert = alert(spec);
    // SAFETY: NSAlert messages on the main thread; every argument is a live object or a plain value of the declared type.
    unsafe {
        let session = ModalSession::begin();
        let queued = session.clone();
        cancel.arm(move || {
            let job = RcBlock::new(move || {
                queued.abort_if_live(|| {
                    let app: Retained<AnyObject> =
                        msg_send![class!(NSApplication), sharedApplication];
                    let _: () = msg_send![&*app, abortModal];
                });
            });
            // `mainQueue` is the process's main operation queue, usable from any thread; it copies the block, which
            // then runs on the main thread, where `abort_if_live` and `end` are serialised.
            let main: Retained<AnyObject> = msg_send![class!(NSOperationQueue), mainQueue];
            let _: () = msg_send![&*main, addOperationWithBlock: &*job];
        });
        // NSAlertFirstButtonReturn is 1000; a button's response is 1000 + its index. An aborted session answers
        // NSModalResponseAbort (-1001), which is `cancelId`.
        let code: isize = msg_send![&*alert, runModal];
        session.end();
        cancel.disarm();
        let response = usize::try_from(code - 1000)
            .ok()
            .filter(|i| *i < spec.buttons.len())
            .unwrap_or(spec.cancel_id);
        let mut checked = false;
        if spec.checkbox_label.is_some() {
            let checkbox: Retained<AnyObject> = msg_send![&*alert, suppressionButton];
            let state: isize = msg_send![&*checkbox, state];
            checked = state == 1;
        }
        Ok(MessageBoxResult {
            response,
            checkbox_checked: checked,
        })
    }
}

fn file_url(path: &str) -> Retained<NSURL> {
    NSURL::fileURLWithPath(&ns(path))
}

/// Settings both panels share: title, prompt, message, start folder, hidden files, file types.
///
/// # Safety
/// `panel` must be a live NSSavePanel (or NSOpenPanel); main thread.
unsafe fn configure(panel: &AnyObject, spec: &FileDialogSpec, save: bool) {
    // SAFETY: the caller's contract; each message below is one NSSavePanel declares, with arguments of its types.
    unsafe {
        if let Some(title) = &spec.title {
            let _: () = msg_send![panel, setTitle: &*ns(title)];
        }
        if let Some(label) = &spec.button_label {
            let _: () = msg_send![panel, setPrompt: &*ns(label)];
        }
        if let Some(message) = &spec.message {
            let _: () = msg_send![panel, setMessage: &*ns(message)];
        }
        let _: () = msg_send![panel, setShowsHiddenFiles: spec.show_hidden];
        let _: () = msg_send![panel, setCanCreateDirectories: spec.create_directory || save];
        let _: () =
            msg_send![panel, setTreatsFilePackagesAsDirectories: spec.treat_package_as_directory];
        let any_file = spec
            .filters
            .iter()
            .any(|f| f.extensions.iter().any(|e| e == "*"));
        if !spec.filters.is_empty() && !any_file {
            let types: Vec<Retained<NSString>> = spec
                .filters
                .iter()
                .flat_map(|f| f.extensions.iter())
                .map(|e| ns(e))
                .collect();
            let list = NSArray::from_retained_slice(&types);
            let _: () = msg_send![panel, setAllowedFileTypes: &*list];
        }
        if let Some(path) = &spec.default_path {
            let split = split_default_path(path, |p| std::path::Path::new(p).is_dir());
            if let Some(folder) = split
                .folder
                .as_deref()
                .filter(|f| std::path::Path::new(f).is_dir())
            {
                let _: () = msg_send![panel, setDirectoryURL: &*file_url(folder)];
            }
            if save && let Some(name) = &split.name {
                let _: () = msg_send![panel, setNameFieldStringValue: &*ns(name)];
            }
        }
        if save {
            if let Some(label) = &spec.name_field_label {
                let _: () = msg_send![panel, setNameFieldLabel: &*ns(label)];
            }
            // Same as Windows: the first filter's extension is appended when the user types none.
            if default_extension(&spec.filters).is_some() && !any_file {
                let _: () = msg_send![panel, setExtensionHidden: false];
            }
        }
    }
}

/// `Ok(None)` when the user cancelled.
pub fn open_dialog(_owner: isize, spec: &FileDialogSpec) -> Result<Option<Vec<String>>, String> {
    // SAFETY: NSOpenPanel messages on the main thread, with arguments of the declared types.
    unsafe {
        let panel: Retained<AnyObject> = msg_send![class!(NSOpenPanel), openPanel];
        configure(&panel, spec, false);
        let files = spec.open_file || !spec.open_directory;
        let _: () = msg_send![&*panel, setCanChooseFiles: files];
        let _: () = msg_send![&*panel, setCanChooseDirectories: spec.open_directory];
        let _: () = msg_send![&*panel, setAllowsMultipleSelection: spec.multi_selections];
        // NSModalResponseOK is 1.
        let code: isize = msg_send![&*panel, runModal];
        if code != 1 {
            return Ok(None);
        }
        let urls: Retained<NSArray<NSURL>> = msg_send![&*panel, URLs];
        Ok(Some(urls.iter().map(|url| string_of(url.path())).collect()))
    }
}

/// `Ok(None)` when the user cancelled.
pub fn save_dialog(_owner: isize, spec: &FileDialogSpec) -> Result<Option<String>, String> {
    // SAFETY: NSSavePanel messages on the main thread, with arguments of the declared types.
    unsafe {
        let panel: Retained<AnyObject> = msg_send![class!(NSSavePanel), savePanel];
        configure(&panel, spec, true);
        let code: isize = msg_send![&*panel, runModal];
        if code != 1 {
            return Ok(None);
        }
        let url: Option<Retained<NSURL>> = msg_send![&*panel, URL];
        url.and_then(|u| u.path())
            .map(|p| p.to_string())
            .map(Some)
            .ok_or_else(|| "the save panel returned no file".to_string())
    }
}
