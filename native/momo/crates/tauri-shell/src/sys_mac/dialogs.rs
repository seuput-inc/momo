//! Asynchronous AppKit presentation. The completion owns the alert or panel until
//! AppKit returns its result. No UI task waits on the person or runs a nested loop.

use crate::native_chrome::dialog::{Dialog, message};
use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool, NSObject};
use objc2::{
    DefinedClass, MainThreadMarker, MainThreadOnly, class, define_class, ffi, msg_send, sel,
};
use objc2_foundation::{NSArray, NSURL};
use serde_json::{Value, json};
use shell_core::dialog_spec::{MessageBoxResult, MessageBoxSpec};
use shell_core::sys_mac::dialogs::{alert, file_panel};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;

type Completion = Box<dyn FnOnce(isize)>;

// AppKit can discard both the active sheet's completion and any sheets
// queued behind it on parent close. Only submit the front request to AppKit.
// Keep every answer here until either the native callback or close takes it.
type Begin = Box<dyn FnOnce(Completion)>;

struct Sheet {
    token: Rc<()>,
    begin: Option<Begin>,
    complete: Completion,
}

thread_local! {
    static SHEETS: RefCell<HashMap<isize, VecDeque<Sheet>>> = RefCell::default();
}

fn enqueue(parent: isize, begin: Begin, complete: Completion) {
    SHEETS.with_borrow_mut(|windows| {
        windows.entry(parent).or_default().push_back(Sheet {
            token: Rc::new(()),
            begin: Some(begin),
            complete,
        });
    });
    start_next(parent);
}

fn start_next(parent: isize) {
    let next = SHEETS.with_borrow_mut(|windows| {
        let front = windows.get_mut(&parent)?.front_mut()?;
        Some((front.begin.take()?, front.token.clone()))
    });
    let Some((begin, token)) = next else { return };
    // No borrow crosses an AppKit call. An old callback must never answer
    // another sheet, even if a new parent has reused the same address.
    begin(Box::new(move |code| {
        let finished = SHEETS.with_borrow_mut(|windows| {
            let queue = windows.get_mut(&parent)?;
            if !Rc::ptr_eq(&queue.front()?.token, &token) {
                return None;
            }
            let sheet = queue.pop_front()?;
            if queue.is_empty() {
                windows.remove(&parent);
            }
            Some(sheet.complete)
        });
        if let Some(complete) = finished {
            complete(code);
            start_next(parent);
        }
    }));
}

fn close_parent(parent: isize, end_sheet: impl FnOnce()) {
    let Some(queue) = SHEETS.with_borrow_mut(|windows| windows.remove(&parent)) else {
        return;
    };
    // Detach first: endSheet can invoke its callback synchronously.
    if queue.front().is_some_and(|sheet| sheet.begin.is_none()) {
        end_sheet();
    }
    for sheet in queue {
        (sheet.complete)(-1001);
    }
}

/// The parent is still a live NSWindow on the main thread.
pub(crate) fn cancel_sheets(parent: isize) {
    close_parent(parent, || {
        // SAFETY: called immediately before destruction or in NSWindowWillClose.
        unsafe {
            let window = parent as *mut AnyObject;
            let active: Option<Retained<AnyObject>> = msg_send![window, attachedSheet];
            if let Some(active) = active {
                let _: () = msg_send![window, endSheet: &*active, returnCode: 0isize];
            }
        }
    });
}

// Native close (outside the normal destroy path) also needs a live parent.
// The default center keeps this single, process-wide observer until exit.
fn observe_close() {
    static WATCH: std::sync::Once = std::sync::Once::new();
    WATCH.call_once(|| {
        // SAFETY: AppKit posts the notification synchronously on the main
        // thread with the closing NSWindow as its object.
        unsafe {
            let center: Retained<AnyObject> = msg_send![class!(NSNotificationCenter), defaultCenter];
            let name = objc2_foundation::NSString::from_str("NSWindowWillCloseNotification");
            let close = RcBlock::new(|notification: *mut AnyObject| {
                let window: *mut AnyObject = msg_send![notification, object];
                cancel_sheets(window as isize);
            });
            let _: Retained<AnyObject> = msg_send![&*center, addObserverForName: &*name,
                object: std::ptr::null::<AnyObject>(), queue: std::ptr::null::<AnyObject>(), usingBlock: &*close];
        }
    });
}

// NSAlert has no beginWithCompletionHandler:. When the app has no visible
// owner (e.g. Quit from the tray), show its window with the same button keys.
define_class!(
    // SAFETY: NSObject has no subclassing requirements. AppKit invokes both methods
    // on the main thread, with a button and a close notification respectively.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Cell<Option<Completion>>]
    #[name = "MomoAlertTarget"]
    struct AlertTarget;

    impl AlertTarget {
        #[unsafe(method(choose:))]
        fn choose(&self, button: &AnyObject) {
            if let Some(complete) = self.ivars().take() {
                // SAFETY: the button is one of this alert's buttons, tagged in standalone.
                let code: isize = unsafe { msg_send![button, tag] };
                complete(code);
            }
        }

        #[unsafe(method(windowWillClose:))]
        fn closed(&self, _notification: &AnyObject) {
            if let Some(complete) = self.ivars().take() {
                complete(-1001);
            }
        }
    }
);

fn standalone(alert: &AnyObject, main: MainThreadMarker, complete: Completion) {
    static TARGET: u8 = 0;
    // SAFETY: the window retains the target for its weak delegate and button actions.
    // Taking the completion on either path releases its reference to the alert.
    unsafe {
        let window: Retained<AnyObject> = msg_send![alert, window];
        let _: () = msg_send![alert, layout];
        let this = AlertTarget::alloc(main).set_ivars(Cell::new(Some(complete)));
        let target: Retained<AlertTarget> = msg_send![super(this), init];
        ffi::objc_setAssociatedObject(
            Retained::as_ptr(&window).cast_mut(),
            (&raw const TARGET).cast(),
            Retained::as_ptr(&target).cast_mut().cast(),
            ffi::OBJC_ASSOCIATION_RETAIN_NONATOMIC,
        );
        let _: () = msg_send![&*window, setReleasedWhenClosed: false];
        let _: () = msg_send![&*window, setDelegate: &*target];
        let buttons: Retained<NSArray<AnyObject>> = msg_send![alert, buttons];
        for (index, button) in buttons.iter().enumerate() {
            let _: () = msg_send![&*button, setTag: 1000 + index as isize];
            let _: () = msg_send![&*button, setTarget: &*target];
            let _: () = msg_send![&*button, setAction: sel!(choose:)];
        }
        let _: () = msg_send![&*window, center];
        let _: () = msg_send![&*window, makeKeyAndOrderFront: std::ptr::null::<AnyObject>()];
    }
}

fn response(spec: &MessageBoxSpec, code: isize) -> usize {
    code.checked_sub(1000)
        .and_then(|n| usize::try_from(n).ok())
        .filter(|index| *index < spec.buttons.len())
        .unwrap_or(spec.cancel_id)
}

fn result(panel: &AnyObject, dialog: &Dialog, code: isize) -> Result<Value, String> {
    // SAFETY: panel is the object created for this dialog, alive until the
    // completion returns. The panels only promise URLs on NSModalResponseOK.
    unsafe {
        match dialog {
            Dialog::Message(spec) => {
                let checkbox_checked = if spec.checkbox_label.is_some() {
                    let button: Retained<AnyObject> = msg_send![panel, suppressionButton];
                    let state: isize = msg_send![&*button, state];
                    state == 1
                } else {
                    false
                };
                Ok(message(MessageBoxResult {
                    response: response(spec, code),
                    checkbox_checked,
                }))
            }
            _ if code != 1 => Ok(Value::Null),
            Dialog::Open(_) => {
                let urls: Retained<NSArray<NSURL>> = msg_send![panel, URLs];
                Ok(json!(
                    urls.iter()
                        .map(|url| url.path().map(|s| s.to_string()).unwrap_or_default())
                        .collect::<Vec<_>>()
                ))
            }
            Dialog::Save(_) => {
                let url: Option<Retained<NSURL>> = msg_send![panel, URL];
                url.and_then(|url| url.path())
                    .map(|path| Value::String(path.to_string()))
                    .ok_or_else(|| "the save panel returned no file".into())
            }
        }
    }
}

pub(crate) fn present(
    owner: Option<isize>,
    dialog: Dialog,
    done: impl FnOnce(Result<Value, String>) + 'static,
) {
    let main = MainThreadMarker::new().expect("AppKit thread");
    let panel = match &dialog {
        Dialog::Message(spec) => alert(spec),
        Dialog::Open(spec) => file_panel(main, spec, false),
        Dialog::Save(spec) => file_panel(main, spec, true),
    };
    // SAFETY: the live NSWindow handle was resolved on this same main-queue turn.
    // A sheet on a hidden or minimized window would hide its controls as well.
    let parent = owner.filter(|owner| unsafe {
        let window = *owner as *mut AnyObject;
        let visible: Bool = msg_send![window, isVisible];
        let minimized: Bool = msg_send![window, isMiniaturized];
        visible.as_bool() && !minimized.as_bool()
    });
    let modeless = parent.is_none() && matches!(dialog, Dialog::Message(_));
    let held = panel.clone();
    let complete: Completion = Box::new(move |code| {
        let answer = result(&held, &dialog, code);
        if modeless && code >= 1000 {
            // SAFETY: only an ownerless NSAlert's button action takes this path.
            unsafe {
                let window: Retained<AnyObject> = msg_send![&*held, window];
                let _: () = msg_send![&*window, orderOut: std::ptr::null::<AnyObject>()];
            }
        }
        done(answer);
    });
    if modeless {
        return standalone(&panel, main, complete);
    }
    if let Some(parent) = parent {
        observe_close();
        enqueue(
            parent,
            Box::new(move |answer| begin(panel, Some(parent), answer)),
            complete,
        );
    } else {
        begin(panel, None, complete);
    }
}

fn begin(panel: Retained<AnyObject>, parent: Option<isize>, complete: Completion) {
    let once = Cell::new(Some(complete));
    let handler = RcBlock::new(move |code: isize| {
        if let Some(complete) = once.take() {
            complete(code);
        }
    });
    // SAFETY: AppKit copies the completion block and invokes it on the main thread.
    unsafe {
        if let Some(parent) = parent {
            let _: () = msg_send![&*panel, beginSheetModalForWindow: parent as *mut AnyObject, completionHandler: &*handler];
        } else {
            let _: () = msg_send![&*panel, beginWithCompletionHandler: &*handler];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closing_a_parent_cancels_active_and_queued_sheets_once_even_if_appkit_reenters() {
        let (started, handlers) = std::sync::mpsc::channel();
        let (answers, received) = std::sync::mpsc::channel();
        for (parent, request) in [(1, 10), (1, 11), (1, 12), (2, 20)] {
            let started = started.clone();
            let answers = answers.clone();
            enqueue(
                parent,
                Box::new(move |complete| started.send((request, complete)).unwrap()),
                Box::new(move |code| answers.send((request, code)).unwrap()),
            );
        }
        let (first, late) = handlers.try_recv().unwrap();
        let (other, finish) = handlers.try_recv().unwrap();
        assert_eq!((first, other), (10, 20));
        assert!(handlers.try_recv().is_err());
        close_parent(1, || late(1000));
        close_parent(1, || panic!("ended twice"));
        assert_eq!(
            received.try_iter().collect::<Vec<_>>(),
            [(10, -1001), (11, -1001), (12, -1001)]
        );
        assert!(handlers.try_recv().is_err());
        finish(1000);
        assert_eq!(received.try_iter().collect::<Vec<_>>(), [(20, 1000)]);
        close_parent(2, || panic!("already completed"));
    }

    #[test]
    fn a_late_callback_cannot_finish_a_new_sheet_at_the_same_address() {
        let (started, callbacks) = std::sync::mpsc::channel();
        let (sent, answers) = std::sync::mpsc::channel();
        let add = |request| {
            let started = started.clone();
            let sent = sent.clone();
            enqueue(
                1,
                Box::new(move |complete| started.send(complete).unwrap()),
                Box::new(move |code| sent.send((request, code)).unwrap()),
            );
        };
        add(1);
        let late = callbacks.try_recv().unwrap();
        close_parent(1, || {});
        add(2);
        add(3);
        late(1000);
        let second = callbacks.try_recv().unwrap();
        assert!(callbacks.try_recv().is_err());
        second(1001);
        callbacks.try_recv().unwrap()(1000);
        assert_eq!(
            answers.try_iter().collect::<Vec<_>>(),
            [(1, -1001), (2, 1001), (3, 1000)]
        );
    }

    #[test]
    fn alert_buttons_keep_their_indexes_and_dismissal_uses_cancel() {
        let spec = MessageBoxSpec::from_json(&json!({"buttons":["Yes", "No"], "cancelId":1}));
        assert_eq!(response(&spec, 1000), 0);
        assert_eq!(response(&spec, 1001), 1);
        assert_eq!(response(&spec, -1001), 1);
        assert_eq!(response(&spec, 1002), 1);
    }
}
