use shell_core::wire::WireError;

const ORIGINAL: &str = "momo-media://stream/";
const WINDOWS: &str = "http://momo-media.localhost/stream/";

pub(crate) fn for_webview(original: &str) -> Result<String, WireError> {
    let token = original
        .strip_prefix(ORIGINAL)
        .filter(|token| !token.is_empty())
        .ok_or_else(|| WireError::new("invalid", "native media result has an unexpected origin"))?;
    Ok(format!("{WINDOWS}{token}"))
}
/// Points a page's `fs:media-stream` answer at the origin WebView2 serves the scheme from. `ipc.invoke` answers
/// `{"value": <handler result>}`; a result other than `{ok: true, url}` passes unchanged.
#[cfg(any(windows, test))]
pub(crate) fn map_stream_answer(answer: &mut serde_json::Value) -> Result<(), WireError> {
    let Some(result) = answer
        .get_mut("value")
        .filter(|result| result["ok"] == true)
    else {
        return Ok(());
    };
    let original = result["url"]
        .as_str()
        .ok_or_else(|| WireError::new("invalid", "native media result has no URL"))?;
    result["url"] = serde_json::Value::String(for_webview(original)?);
    Ok(())
}
/// A page's call of a media channel as main's `MediaStreams` takes it, whichever owner serves the channel (main, or
/// momo-core, which asks main): a release names the original `momo-media://` stream, not the Windows origin.
#[cfg(any(windows, test))]
pub(crate) fn page_args(channel: &str, args: &mut serde_json::Value) -> Result<(), WireError> {
    if channel == "fs:media-release"
        && let Some(mapped) = args[0].as_str()
    {
        args[0] = serde_json::Value::String(original(mapped)?);
    }
    Ok(())
}
/// A media channel's answer as the page's WebView2 can load it, whichever owner served it (see `page_args`).
#[cfg(any(windows, test))]
pub(crate) fn page_answer(channel: &str, answer: &mut serde_json::Value) -> Result<(), WireError> {
    if channel == "fs:media-stream" {
        map_stream_answer(answer)?;
    }
    Ok(())
}
pub(crate) fn original(mapped: &str) -> Result<String, WireError> {
    let token = mapped
        .strip_prefix(WINDOWS)
        .filter(|token| !token.is_empty())
        .ok_or_else(|| {
            WireError::new(
                "invalid",
                "native media URL is outside its registered Windows origin",
            )
        })?;
    Ok(format!("{ORIGINAL}{token}"))
}
pub(super) fn from_request(uri: &tauri::http::Uri) -> Result<String, WireError> {
    if uri.scheme_str() == Some("momo-media")
        && uri
            .authority()
            .is_some_and(|host| host.as_str() == "stream")
    {
        return Ok(uri.to_string());
    }
    // wry hands a WebView2 handler `http://momo-media.localhost/<path>` rewritten as `momo-media://localhost/<path>`.
    if uri.scheme_str() == Some("momo-media")
        && uri
            .authority()
            .is_some_and(|host| host.as_str() == "localhost")
        && let Some(token) = uri
            .path_and_query()
            .and_then(|path| path.as_str().strip_prefix("/stream/"))
            .filter(|token| !token.is_empty())
    {
        return Ok(format!("{ORIGINAL}{token}"));
    }
    if uri.scheme_str() == Some("http")
        && uri
            .authority()
            .is_some_and(|host| host.as_str() == "momo-media.localhost")
    {
        return original(&uri.to_string());
    }
    Err(WireError::new(
        "denied",
        "media request is outside the registered native origin",
    ))
}

#[cfg(windows)]
pub(crate) fn configure(builder: tauri::Builder<tauri::Wry>) -> tauri::Builder<tauri::Wry> {
    use tauri::Manager;
    builder.register_asynchronous_uri_scheme_protocol(
        "momo-media",
        |context, request, responder| {
            let label = context.webview_label().to_owned();
            tauri::async_runtime::spawn(async move {
                let result = async {
                    if !matches!(
                        *request.method(),
                        tauri::http::Method::GET | tauri::http::Method::HEAD
                    ) {
                        return Err(WireError::new(
                            "invalid",
                            "native media accepts only GET or HEAD",
                        ));
                    }
                    let original = from_request(request.uri())?;
                    let webview = crate::runtime()
                        .app
                        .get_webview(&label)
                        .ok_or_else(|| WireError::new("denied", "native media caller ended"))?;
                    if !webview
                        .url()
                        .is_ok_and(|url| crate::trusted_url(url.as_str()))
                    {
                        return Err(WireError::new(
                            "denied",
                            "native media caller is not an app page",
                        ));
                    }
                    let identity = crate::runtime()
                        .registry
                        .lock()
                        .expect("registry")
                        .by_label(&label)
                        .filter(|page| crate::trusted_url(&page.url))
                        .map(|page| page.identity)
                        .ok_or_else(|| {
                            WireError::new("denied", "native media caller is not registered")
                        })?;
                    let destination = crate::runtime()
                        .gateway
                        .app_media_url("app", &original)
                        .await
                        .map_err(|error| WireError::new("denied", error))?;
                    if !crate::runtime()
                        .registry
                        .lock()
                        .expect("registry")
                        .current(identity)
                        || !webview
                            .url()
                            .is_ok_and(|url| crate::trusted_url(url.as_str()))
                    {
                        return Err(WireError::new("gone", "original native media caller ended"));
                    }
                    tauri::http::Response::builder()
                        .status(tauri::http::StatusCode::FOUND)
                        .header(tauri::http::header::LOCATION, destination)
                        .header(tauri::http::header::CONTENT_LENGTH, "0")
                        .header(tauri::http::header::CACHE_CONTROL, "no-store")
                        .body(Vec::<u8>::new())
                        .map_err(crate::failed)
                }
                .await;
                responder.respond(result.unwrap_or_else(|error| {
                    // Which check refused it, and the request's scheme and host (the path holds a capability token).
                    crate::log::log(
                        "media.native.denied",
                        serde_json::json!({
                            "code": error.code,
                            "message": error.message,
                            "scheme": request.uri().scheme_str(),
                            "host": request.uri().authority().map(|authority| authority.as_str()),
                            "webview": label,
                        }),
                    );
                    tauri::http::Response::builder()
                        .status(tauri::http::StatusCode::FORBIDDEN)
                        .header(tauri::http::header::CACHE_CONTROL, "no-store")
                        .body(Vec::<u8>::new())
                        .expect("valid denied response")
                }));
            });
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_stream_answer_in_its_invoke_envelope_gets_the_windows_origin() {
        let mut answer = serde_json::json!({"value": {"ok": true, "url": "momo-media://stream/tok", "mime": "video/webm"}});
        map_stream_answer(&mut answer).unwrap();
        assert_eq!(
            answer,
            serde_json::json!({"value": {"ok": true, "url": "http://momo-media.localhost/stream/tok", "mime": "video/webm"}})
        );
        let mut refused =
            serde_json::json!({"value": {"ok": false, "error": "missing", "code": "not_found"}});
        let before = refused.clone();
        map_stream_answer(&mut refused).unwrap();
        assert_eq!(refused, before);
        let mut without_url = serde_json::json!({"value": {"ok": true}});
        assert_eq!(
            map_stream_answer(&mut without_url).unwrap_err().code,
            "invalid"
        );
    }
    #[test]
    fn a_media_call_is_mapped_whichever_owner_serves_it() {
        // momo-core owns both channels (it asks main's MediaStreams): its route skipped the mapping main's had, so a
        // Windows player got `momo-media://` and could not load it.
        for (dir, channel) in [
            (crate::ipc_router::Dir::Invoke, "fs:media-stream"),
            (crate::ipc_router::Dir::Send, "fs:media-release"),
        ] {
            assert!(matches!(
                crate::ipc_router::route(dir, channel),
                crate::ipc_router::Route::Core
            ));
        }
        let mut answer =
            serde_json::json!({"value": {"ok": true, "url": "momo-media://stream/tok"}});
        page_answer("fs:media-stream", &mut answer).unwrap();
        assert_eq!(
            answer["value"]["url"],
            "http://momo-media.localhost/stream/tok"
        );
        let mut args = serde_json::json!(["http://momo-media.localhost/stream/tok"]);
        page_args("fs:media-release", &mut args).unwrap();
        assert_eq!(args, serde_json::json!(["momo-media://stream/tok"]));
        let mut other =
            serde_json::json!({"value": {"ok": true, "url": "momo-media://stream/tok"}});
        page_answer("fs:read", &mut other).unwrap();
        assert_eq!(other["value"]["url"], "momo-media://stream/tok");
    }
    #[test]
    fn windows_player_and_release_preserve_the_original_capability() {
        let source = "momo-media://stream/actual_registered_token?range=original#t=4";
        let mapped = for_webview(source).unwrap();
        assert_eq!(original(&mapped).unwrap(), source);
        let request = from_request(
            &"http://momo-media.localhost/stream/actual_registered_token?range=original"
                .parse()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(
            request,
            "momo-media://stream/actual_registered_token?range=original"
        );
        let wry_form = from_request(
            &"momo-media://localhost/stream/actual_registered_token?range=original"
                .parse()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(
            wry_form,
            "momo-media://stream/actual_registered_token?range=original"
        );
    }
    #[test]
    fn media_translation_does_not_accept_origin_lookalikes() {
        for uri in [
            "http://momo-media.localhost.attacker/stream/token",
            "http://momo-media.localhost:8080/stream/token",
            "momo-media://attacker/token",
            "momo-media://localhost/other/token",
            "momo-media://localhost/stream/",
            "momo-media://localhost:8080/stream/token",
            "file://momo-media.localhost/stream/token",
        ] {
            assert!(from_request(&uri.parse().unwrap()).is_err());
        }
    }
}
