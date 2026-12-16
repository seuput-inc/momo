//! Handing a URL to the system's own handler (the default browser, the mail app, a settings pane). Every opening goes
//! through [`open`] (the shell's own, main's `shell.openExternal`/`shell.openPageExternal` in `shellops.rs`), so a
//! test build can record them instead of opening anything (`automation::record_external`); `system:open-external` is
//! the page's way in ([`page_link`]).

use crate::shell_args::page_external_url;
use serde_json::{Value, json};

/// Opens `url` with the system's handler on the Windows shell STA or the macOS UI thread.
pub(crate) fn open(url: &str) -> Result<(), String> {
    #[cfg(feature = "test-automation")]
    if let Some(recorded) = crate::automation::record_external(url) {
        return recorded;
    }
    #[cfg(windows)]
    use crate::sys::shellops::open_external;
    #[cfg(target_os = "macos")]
    use crate::sys_mac::shellops::open_external;
    #[cfg(not(any(windows, target_os = "macos")))]
    fn open_external(url: &str) -> Result<(), String> {
        Err(format!("no system handler opens '{url}' on this OS"))
    }
    open_external(url)
}

/// `system:open-external`: a link on a page, handed to the default browser. Only web and mail links
/// open (`page_external_url`); anything else, and a call without a URL, answers without opening anything. A refusal
/// of the system's handler is the caller's error.
pub(crate) fn page_link(args: &Value) -> Result<Value, Value> {
    let Some(url) = args[0]
        .as_str()
        .filter(|url| page_external_url(url))
        .map(str::to_owned)
    else {
        return Ok(Value::Null);
    };
    let (done, opened) = std::sync::mpsc::channel();
    crate::native_services::shellops::dispatch(move |ready| {
        let _ = done.send(ready.and_then(|()| open(&url)));
    });
    match opened.recv() {
        Ok(Ok(())) => Ok(Value::Null),
        Ok(Err(why)) => Err(json!({"code": "failed", "message": why})),
        Err(_) => Err(json!({"code": "failed", "message": "the shell dropped the link"})),
    }
}

#[cfg(test)]
mod tests {
    use super::page_link;
    use serde_json::{Value, json};

    #[test]
    fn a_page_opens_web_and_mail_links_only() {
        for args in [
            json!([]),
            json!([42]),
            json!(["file:///etc/hosts"]),
            json!(["javascript:alert(1)"]),
            json!(["mailto:"]),
        ] {
            assert_eq!(page_link(&args), Ok(Value::Null), "{args}");
        }
    }
}
