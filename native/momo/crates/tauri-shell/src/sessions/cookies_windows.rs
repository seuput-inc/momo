#![allow(unsafe_code)]

use std::cell::RefCell;
use std::rc::Rc;

use webview2_com::ClearBrowsingDataCompletedHandler;
use webview2_com::Microsoft::Web::WebView2::Win32::{
    COREWEBVIEW2_BROWSING_DATA_KINDS_COOKIES, ICoreWebView2, ICoreWebView2_13,
    ICoreWebView2Profile2,
};
use windows::core::Interface;

use super::native::Done;

fn error(context: &str, error: windows::core::Error) -> String {
    format!("WebView2 cookie {context} failed ({})", error.code())
}

fn webview(view: &tauri::webview::PlatformWebview) -> Result<ICoreWebView2, String> {
    // SAFETY: Tauri hands this function the live controller on the owning UI thread.
    unsafe { view.controller().CoreWebView2() }.map_err(|e| error("controller", e))
}

pub fn clear(view: tauri::webview::PlatformWebview, done: Done<()>) {
    let profile = (|| {
        let view = webview(&view)?
            .cast::<ICoreWebView2_13>()
            .map_err(|e| error("profile interface", e))?;
        // SAFETY: the live WebView2 interface is called on its owning UI thread.
        let profile = unsafe { view.Profile() }.map_err(|e| error("profile", e))?;
        profile
            .cast::<ICoreWebView2Profile2>()
            .map_err(|e| error("clear interface", e))
    })();
    let profile = match profile {
        Ok(profile) => profile,
        Err(error) => return done(Err(error)),
    };
    let completion = Rc::new(RefCell::new(Some(done)));
    let output = completion.clone();
    let handler = ClearBrowsingDataCompletedHandler::create(Box::new(move |result| {
        if let Some(done) = output.borrow_mut().take() {
            done(result.map_err(|e| error("clear", e)));
        }
        Ok(())
    }));
    // SAFETY: the mask contains cookies only, preserving LocalStorage, IndexedDB and the HTTP cache. WebView2
    // retains the completion handler and answers only after the native profile deletion operation completes.
    if let Err(e) =
        unsafe { profile.ClearBrowsingData(COREWEBVIEW2_BROWSING_DATA_KINDS_COOKIES, &handler) }
        && let Some(done) = completion.borrow_mut().take()
    {
        done(Err(error("start clear", e)));
    }
}
