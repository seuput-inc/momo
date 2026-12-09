#![allow(unsafe_code)]

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;

use block2::RcBlock;
use objc2::msg_send;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;

use super::native::Done;

// SAFETY: The caller supplies the live platform view on the UI thread.
unsafe fn cookie_store(
    view: &tauri::webview::PlatformWebview,
) -> Result<Retained<AnyObject>, String> {
    let webview = view.inner().cast::<AnyObject>();
    if webview.is_null() {
        return Err("WKWebView is unavailable".into());
    }
    // SAFETY: The objects are obtained from the supplied live WKWebView on its UI thread.
    unsafe {
        let configuration: *mut AnyObject = msg_send![webview, configuration];
        if configuration.is_null() {
            return Err("WKWebView configuration is unavailable".into());
        }
        let data_store: *mut AnyObject = msg_send![configuration, websiteDataStore];
        if data_store.is_null() {
            return Err("WKWebsiteDataStore is unavailable".into());
        }
        let store: Option<Retained<AnyObject>> = msg_send![data_store, httpCookieStore];
        store.ok_or_else(|| "WKHTTPCookieStore is unavailable".into())
    }
}

/// The cookies a clear still has to delete, one at a time on the UI thread.
struct Pending {
    store: Retained<AnyObject>,
    cookies: VecDeque<Retained<AnyObject>>,
    done: Option<Done<()>>,
}

fn finish(pending: &Rc<RefCell<Pending>>, result: Result<(), String>) {
    let done = pending.borrow_mut().done.take();
    if let Some(done) = done {
        done(result);
    }
}

fn advance(pending: Rc<RefCell<Pending>>) {
    let cookie = pending.borrow_mut().cookies.pop_front();
    let Some(cookie) = cookie else {
        finish(&pending, Ok(()));
        return;
    };
    let next = pending.clone();
    let fired = Cell::new(false);
    let callback = RcBlock::new(move || {
        if !fired.replace(true) {
            advance(next.clone());
        }
    });
    let store = pending.borrow().store.clone();
    // SAFETY: The retained store and cookie are live on the UI thread. WebKit copies the block.
    unsafe {
        let _: () = msg_send![&*store, deleteCookie: &*cookie, completionHandler: &*callback];
    }
}

pub fn clear(view: tauri::webview::PlatformWebview, done: Done<()>) {
    // SAFETY: Tauri calls this entry point on the UI thread with its live platform view.
    let store = match unsafe { cookie_store(&view) } {
        Ok(store) => store,
        Err(error) => {
            done(Err(error));
            return;
        }
    };
    let pending = Rc::new(RefCell::new(Pending {
        store,
        cookies: VecDeque::new(),
        done: Some(done),
    }));
    let next = pending.clone();
    let fired = Cell::new(false);
    let callback = RcBlock::new(move |cookies: *mut AnyObject| {
        if fired.replace(true) {
            return;
        }
        if cookies.is_null() {
            finish(
                &next,
                Err("WKHTTPCookieStore returned no cookie list".into()),
            );
            return;
        }
        // SAFETY: WebKit supplies a live NSArray of NSHTTPCookie objects to this UI-thread block.
        unsafe {
            let count: usize = msg_send![cookies, count];
            let mut state = next.borrow_mut();
            for index in 0..count {
                let cookie: Retained<AnyObject> = msg_send![cookies, objectAtIndex: index];
                state.cookies.push_back(cookie);
            }
        }
        advance(next.clone());
    });
    let store = pending.borrow().store.clone();
    // SAFETY: The retained store belongs to the supplied webview, and WebKit copies the block.
    unsafe {
        let _: () = msg_send![&*store, getAllCookies: &*callback];
    }
}
