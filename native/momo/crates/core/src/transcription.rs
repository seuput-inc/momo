//! A dictation take sent to the OpenAI-compatible service the person chose (Settings › Dictation; Orca's cloud
//! transcription target, `src/main/speech/cloud-transcription-target.ts`, MIT, commit d75eb51c). Main keeps the choice
//! and the API key (`src/main/transcription-target.ts`, the OS keystore through `SecretBox`) and hands this side one take
//! at a time with its ready `authorization` header; nothing of it is kept past the request. Takes stay on the computer
//! (stock's speech model, through the bridge) unless the person chose a service: main never calls this then.
//!
//! `transcription.send {id, url, model, mimeType, authorization?, timeoutMs, proxyPref}` with the audio as the call's
//! `bin` posts one `multipart/form-data` request (`file`, `model`, `response_format=json`) and answers `{text}`. The
//! request is bounded by `timeoutMs` (5 s to 11 minutes) and ends at once when its caller cancels it (`{"cancel": id}`,
//! main's AbortSignal). A failure is a `transcription_*` code the composer words: `auth` (401, 403), `rate_limited`
//! (429), `unavailable` (5xx), `refused` (another status), `network`, `timeout`, `malformed` (no JSON `text`), `empty`
//! (no words). No message holds the key: the service's own words are cut short and the key is masked in them.

use std::time::Duration;

use http_body_util::{BodyExt, LengthLimitError, Limited};
use serde::Deserialize;
use serde_json::Value;
use url::Url;

use crate::http::{self, Failure, Request};
use crate::ipc::port::IpcPort;
use crate::ipc::{Handled, IpcContext};
use crate::server::{Fault, Registry, Reply};

/// `transcription-target:command` (Settings › Dictation's service): main answers it, where the key is kept.
static PORT: IpcPort = IpcPort::new(
    "transcription_unavailable",
    "The dictation service settings are not connected",
);

pub(crate) fn ipc_command(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("command", ctx, args)
}

const MIN_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_TIMEOUT: Duration = Duration::from_secs(11 * 60);
/// A transcript is text: a service answering more than this is not answering a take.
const ANSWER_LIMIT: usize = 4 * 1024 * 1024;
/// How much of a service's own error words a failure carries.
const SERVICE_WORDS: usize = 300;
const BOUNDARY: &str = "momo-transcription-7d1f3a9c5e2b";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Send {
    url: String,
    model: String,
    #[serde(default)]
    mime_type: Option<String>,
    #[serde(default)]
    authorization: Option<String>,
    timeout_ms: u64,
    #[serde(default)]
    proxy_pref: Value,
}

/// The service's URL, if it is one a take may go to: `http` or `https` with a host and without credentials.
fn checked_url(url: &str) -> Result<Url, Fault> {
    let parsed = Url::parse(url).map_err(|_| refused_url())?;
    if !matches!(parsed.scheme(), "http" | "https")
        || parsed.host_str().is_none_or(str::is_empty)
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return Err(refused_url());
    }
    Ok(parsed)
}

fn refused_url() -> Fault {
    Fault::new(
        "invalid_params",
        "The transcription service's address must be an http:// or https:// URL without a user or password",
    )
}

/// A form value: one line, no quote that could end the part's header.
fn form_value(value: &str) -> String {
    value
        .chars()
        .filter(|char| !char.is_control() && *char != '"')
        .collect()
}

/// The multipart body of one take.
fn form(model: &str, mime_type: &str, audio: &[u8]) -> Vec<u8> {
    let extension = if mime_type.contains("wav") {
        "wav"
    } else {
        "audio"
    };
    let mut body = Vec::with_capacity(audio.len() + 512);
    for (name, value) in [
        ("model", form_value(model)),
        ("response_format", "json".into()),
    ] {
        body.extend_from_slice(
            format!(
                "--{BOUNDARY}\r\ncontent-disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n"
            )
            .as_bytes(),
        );
    }
    body.extend_from_slice(
        format!(
            "--{BOUNDARY}\r\ncontent-disposition: form-data; name=\"file\"; filename=\"take.{extension}\"\r\ncontent-type: {}\r\n\r\n",
            form_value(mime_type)
        )
        .as_bytes(),
    );
    body.extend_from_slice(audio);
    body.extend_from_slice(format!("\r\n--{BOUNDARY}--\r\n").as_bytes());
    body
}

/// `text` masked of the key the request carried, on one line and cut short.
fn masked(text: &str, authorization: Option<&str>) -> String {
    let mut words: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if let Some(key) = authorization
        .map(|header| header.strip_prefix("Bearer ").unwrap_or(header).trim())
        .filter(|key| key.len() >= 4)
    {
        words = words.replace(key, "[key]");
    }
    if words.chars().count() > SERVICE_WORDS {
        words = words.chars().take(SERVICE_WORDS).collect::<String>() + "…";
    }
    words
}

/// What a service says went wrong: OpenAI's `{"error": {"message"}}`, a bare `{"error": "…"}` or `{"message"}`, else
/// nothing (an HTML error page says nothing a person can act on).
fn service_words(body: &[u8]) -> Option<String> {
    let value: Value = serde_json::from_slice(body).ok()?;
    let error = value.get("error");
    error
        .and_then(|error| error.get("message"))
        .or(error)
        .or_else(|| value.get("message"))
        .or_else(|| value.get("detail"))
        .and_then(Value::as_str)
        .map(str::to_owned)
        .filter(|words| !words.trim().is_empty())
}

/// The failure an answer's status is, or None for a 2xx.
fn status_fault(
    status: u16,
    host: &str,
    body: &[u8],
    authorization: Option<&str>,
) -> Option<Fault> {
    let said = service_words(body)
        .map(|words| format!(": {}", masked(&words, authorization)))
        .unwrap_or_default();
    match status {
        200..=299 => None,
        401 | 403 => Some(Fault::new(
            "transcription_auth",
            format!("{host} refused the API key (HTTP {status}){said}"),
        )),
        429 => Some(Fault::new(
            "transcription_rate_limited",
            format!("{host} is limiting requests (HTTP 429){said}"),
        )),
        500..=599 => Some(Fault::new(
            "transcription_unavailable",
            format!("{host} could not transcribe right now (HTTP {status}){said}"),
        )),
        _ => Some(Fault::new(
            "transcription_refused",
            format!("{host} refused the take (HTTP {status}){said}"),
        )),
    }
}

/// The words of a 2xx answer.
fn transcript(body: &[u8], host: &str) -> Result<String, Fault> {
    let text = serde_json::from_slice::<Value>(body)
        .ok()
        .and_then(|value| value.get("text").and_then(Value::as_str).map(str::to_owned))
        .ok_or_else(|| {
            Fault::new(
                "transcription_malformed",
                format!("{host} answered without a transcript"),
            )
        })?;
    if text.trim().is_empty() {
        return Err(Fault::new(
            "transcription_empty",
            format!("{host} heard no words in the take"),
        ));
    }
    Ok(text)
}

fn network_fault(failure: &Failure, host: &str) -> Fault {
    let words = match failure {
        Failure::Connect => format!("Could not connect to {host}"),
        Failure::Tls(words) => format!("No secure connection to {host}: {words}"),
        Failure::TooLarge => format!("{host} answered more than a transcript"),
        Failure::Proxy | Failure::ProxyUnsupported => {
            format!("The proxy refused the connection to {host}")
        }
        Failure::Request | Failure::Insecure => {
            format!("{host} is not an address this app can reach")
        }
        Failure::Redirect | Failure::Broken => format!("The connection to {host} broke"),
    };
    Fault::new("transcription_network", words)
}

async fn exchange(
    url: &str,
    headers: &[(&'static str, &str)],
    body: &[u8],
    proxy: Option<&str>,
) -> Result<(u16, Vec<u8>), Failure> {
    let response = http::open(Request {
        url,
        headers,
        body: Some(body),
        proxy,
    })
    .await?;
    let status = response.status().as_u16();
    let body = Limited::new(response.into_body(), ANSWER_LIMIT)
        .collect()
        .await
        .map_err(|error| {
            if error.is::<LengthLimitError>() {
                Failure::TooLarge
            } else {
                Failure::Broken
            }
        })?
        .to_bytes()
        .to_vec();
    Ok((status, body))
}

/// One take to the service, its words or why there are none. The caller bounds nothing: the deadline is `timeout`.
async fn send(
    ask: &Send,
    audio: &[u8],
    timeout: Duration,
    proxy: Option<&str>,
) -> Result<String, Fault> {
    let url = checked_url(&ask.url)?;
    let host = url.host_str().unwrap_or_default().to_owned();
    if audio.is_empty() {
        return Err(Fault::new("invalid_params", "No audio to transcribe"));
    }
    let content_type = format!("multipart/form-data; boundary={BOUNDARY}");
    let mut headers: Vec<(&'static str, &str)> = vec![
        ("accept", "application/json"),
        ("user-agent", "Momo"),
        ("content-type", &content_type),
    ];
    let authorization = ask
        .authorization
        .as_deref()
        .filter(|value| !value.is_empty());
    if let Some(authorization) = authorization {
        headers.push(("authorization", authorization));
    }
    let body = form(
        &ask.model,
        ask.mime_type.as_deref().unwrap_or("audio/wav"),
        audio,
    );
    let (status, answer) =
        tokio::time::timeout(timeout, exchange(url.as_str(), &headers, &body, proxy))
            .await
            .map_err(|_| {
                Fault::new(
                    "transcription_timeout",
                    format!("{host} did not answer within {} s", timeout.as_secs()),
                )
            })?
            .map_err(|failure| network_fault(&failure, &host))?;
    if let Some(fault) = status_fault(status, &host, &answer, authorization) {
        return Err(fault);
    }
    transcript(&answer, &host)
}

pub fn register(registry: &mut Registry) {
    registry.add("transcription.ipcPort", |call| PORT.open_call(call));
    registry.add("transcription.send", |call| {
        Box::pin(async move {
            let ask: Send = call.params()?;
            let audio = call.bin.as_deref().unwrap_or_default();
            let timeout = Duration::from_millis(ask.timeout_ms).clamp(MIN_TIMEOUT, MAX_TIMEOUT);
            let proxy = crate::trackers::proxy(&ask.proxy_pref).await;
            let text = tokio::select! {
                outcome = send(&ask, audio, timeout, proxy.as_deref()) => outcome?,
                () = call.scope.on_cancel() => return Err(Fault::new("transcription_cancelled", "The transcription was cancelled")),
            };
            Reply::json(&serde_json::json!({ "text": text }))
        })
    });
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;

    /// A one-request server on loopback: answers `status` and `body`, keeps what it was sent.
    async fn server(status: u16, body: &'static str) -> (String, Arc<Mutex<Vec<u8>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let kept = seen.clone();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let request = http::test_support::read_request(&mut socket).await;
            kept.lock().unwrap().extend_from_slice(&request);
            let answer = format!(
                "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            socket.write_all(answer.as_bytes()).await.unwrap();
        });
        (format!("http://{address}/v1/audio/transcriptions"), seen)
    }

    fn ask(url: &str, authorization: Option<&str>) -> Send {
        Send {
            url: url.to_owned(),
            model: "whisper-1".into(),
            mime_type: Some("audio/wav".into()),
            authorization: authorization.map(str::to_owned),
            timeout_ms: 5_000,
            proxy_pref: Value::Null,
        }
    }

    #[tokio::test]
    async fn posts_the_take_as_a_form_with_the_key_and_answers_the_words() {
        let (url, seen) = server(200, r#"{"text":"hello there"}"#).await;
        let text = send(
            &ask(&url, Some("Bearer sk-secret-1")),
            b"RIFFaudio",
            MIN_TIMEOUT,
            None,
        )
        .await
        .unwrap();
        assert_eq!(text, "hello there");
        let request = String::from_utf8_lossy(&seen.lock().unwrap()).into_owned();
        assert!(
            request.starts_with("POST /v1/audio/transcriptions "),
            "{request}"
        );
        assert!(request.contains("authorization: Bearer sk-secret-1"));
        assert!(request.contains(&format!("multipart/form-data; boundary={BOUNDARY}")));
        assert!(request.contains("name=\"model\"\r\n\r\nwhisper-1\r\n"));
        assert!(
            request
                .contains("filename=\"take.wav\"\r\ncontent-type: audio/wav\r\n\r\nRIFFaudio\r\n")
        );
    }

    #[tokio::test]
    async fn words_each_refusal_by_its_code_and_never_echoes_the_key() {
        for (status, body, code) in [
            (
                401,
                r#"{"error":{"message":"Incorrect API key sk-secret-2"}}"#,
                "transcription_auth",
            ),
            (403, "{}", "transcription_auth"),
            (
                429,
                r#"{"error":"slow down"}"#,
                "transcription_rate_limited",
            ),
            (503, "<html>down</html>", "transcription_unavailable"),
            (400, r#"{"message":"bad file"}"#, "transcription_refused"),
            (200, "not json", "transcription_malformed"),
            (200, r#"{"words":"x"}"#, "transcription_malformed"),
            (200, r#"{"text":"  "}"#, "transcription_empty"),
        ] {
            let (url, _) = server(status, body).await;
            let fault = send(
                &ask(&url, Some("Bearer sk-secret-2")),
                b"RIFF",
                MIN_TIMEOUT,
                None,
            )
            .await
            .unwrap_err();
            assert_eq!(fault.code, code, "{status} {body}");
            assert!(!fault.message.contains("sk-secret-2"), "{}", fault.message);
        }
    }

    #[tokio::test]
    async fn a_closed_port_is_a_network_failure_and_a_silent_server_a_timeout() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        drop(listener);
        let fault = send(
            &ask(&format!("http://{address}/v1/audio/transcriptions"), None),
            b"RIFF",
            MIN_TIMEOUT,
            None,
        )
        .await
        .unwrap_err();
        assert_eq!(fault.code, "transcription_network");

        let silent = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = silent.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut socket, _) = silent.accept().await.unwrap();
            let mut sink = [0u8; 1024];
            while socket.read(&mut sink).await.is_ok_and(|read| read > 0) {}
        });
        let fault = send(
            &ask(&format!("http://{address}/v1/audio/transcriptions"), None),
            b"RIFF",
            Duration::from_millis(200),
            None,
        )
        .await
        .unwrap_err();
        assert_eq!(fault.code, "transcription_timeout");
    }

    #[test]
    fn refuses_other_schemes_and_credentials_in_the_address() {
        for url in [
            "file:///etc/passwd",
            "ftp://example.com/v1",
            "https://user:pw@example.com/v1",
            "not a url",
        ] {
            assert_eq!(
                checked_url(url).unwrap_err().code,
                "invalid_params",
                "{url}"
            );
        }
        assert!(checked_url("https://api.example.com/v1/audio/transcriptions").is_ok());
    }

    #[test]
    fn a_form_value_cannot_break_out_of_its_part() {
        assert_eq!(form_value("whisper\r\n\"x\""), "whisperx");
        assert_eq!(
            masked("bad key sk-abcdef here", Some("Bearer sk-abcdef")),
            "bad key [key] here"
        );
    }
}
