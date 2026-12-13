//! A single image request on the account the role router chose. This has to run
//! without a live omp process (including for native Direct API and CLI callers).
//! Like pi-ai's images/openai-hosted, Codex uses a chat model with a hosted
//! image tool and streams the result. Never follow a provider-supplied URL or
//! pass its raw error body (which may echo credentials) to the caller.

use std::time::Duration;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, json};

use super::SseFrameDecoder;
use crate::{accounts::validate_account_custom_base_url, http};

#[derive(Clone, Copy)]
pub enum Api<'a> {
    Gemini,
    Imagen,
    Images,
    Responses,
    Codex { account_id: Option<&'a str> },
}

pub struct Request<'a> {
    pub api: Api<'a>,
    /// Includes the API version or the Codex backend path.
    pub base_url: &'a str,
    pub key: &'a str,
    pub model: &'a str,
    pub prompt: &'a str,
    pub size: Option<&'a str>,
    pub aspect_ratio: Option<&'a str>,
    pub references: &'a [(&'a str, Vec<u8>)],
    pub proxy: Option<&'a str>,
}

#[derive(Debug)]
pub struct Error {
    pub status: Option<u16>,
    pub message: &'static str,
}

pub(super) fn error(message: &'static str) -> Error {
    Error {
        status: None,
        message,
    }
}

pub(super) fn rejected(status: u16) -> Error {
    let message = match status {
        401 | 403 => "Check the selected account's sign-in and image generation access.",
        429 => "The selected account has reached its image generation limit.",
        400 | 404 | 422 => {
            "Check that this model supports image generation and the requested size and references."
        }
        500..=599 => "The image service is temporarily unavailable.",
        _ => "The image service rejected the request.",
    };
    Error {
        status: Some(status),
        message,
    }
}

pub(super) fn gpt_image(id: &str) -> bool {
    id.starts_with("gpt-image-") || id.starts_with("chatgpt-image-")
}

// These native requests also run without omp installed. Match pi-ai's
// resolveOpenAIImageSize, withCodexFormatDirective, and pi-catalog's
// getCodexResidency (pinned by the wire tests below).
fn openai_size<'a>(request: &Request<'a>) -> Option<&'a str> {
    request.size.or(match request.aspect_ratio {
        Some("1:1") => Some("1024x1024"),
        Some("2:3" | "3:4" | "9:16") => Some("1024x1536"),
        Some("3:2" | "4:3" | "16:9") => Some("1536x1024"),
        _ => None,
    })
}

fn dimensions(value: &str, separator: char) -> Option<(u32, u32)> {
    let (width, height) = value.split_once(separator)?;
    let (width, height) = (width.parse().ok()?, height.parse().ok()?);
    (width > 0 && height > 0).then_some((width, height))
}

fn codex_prompt(request: &Request<'_>) -> String {
    let pixels = request.size.and_then(|s| dimensions(s, 'x'));
    let Some((w, h)) = pixels.or_else(|| dimensions(request.aspect_ratio?, ':')) else {
        return request.prompt.to_owned();
    };
    let shape = match w.cmp(&h) {
        std::cmp::Ordering::Equal => "square",
        std::cmp::Ordering::Greater => "landscape",
        std::cmp::Ordering::Less => "portrait",
    };
    let format = if pixels.is_some() {
        format!("{w}x{h} pixels")
    } else {
        format!("{w}:{h} aspect ratio")
    };
    format!(
        "{}\n\nOutput format: {shape} image, {format}.",
        request.prompt
    )
}

fn codex_residency(key: &str) -> Option<String> {
    let claims = crate::accounts::identity::token_claims(key)?;
    let auth = &claims["https://api.openai.com/auth"];
    let value = ["chatgpt_data_residency", "chatgpt_compute_residency"]
        .into_iter()
        .filter_map(|key| auth[key].as_str())
        .map(str::trim)
        .find(|s| !s.is_empty())?;
    (!value.eq_ignore_ascii_case("no_constraint") && value.bytes().all(|c| c.is_ascii_graphic()))
        .then(|| value.to_owned())
}

/// Pixel requests use the smallest tier covering the long edge. Choose a
/// supported shape when only dimensions were supplied. Explicit ratios win.
pub(super) fn google_size<'a>(
    size: Option<&str>,
    ratio: Option<&'a str>,
    imagen: bool,
) -> Result<(Option<&'static str>, Option<&'a str>), Error> {
    let Some(size) = size else {
        return Ok((None, ratio));
    };
    let invalid = || {
        error(if imagen {
            "Use 1K, 2K or pixel dimensions up to 2048 for Imagen."
        } else {
            "Use 1K, 2K, 4K or pixel dimensions up to 4096 for Gemini."
        })
    };
    let pixels = dimensions(size, 'x');
    let edge = match (pixels, size) {
        (Some((w, h)), _) => w.max(h),
        (_, "1K" | "1k") => 1024,
        (_, "2K" | "2k") => 2048,
        (_, "4K" | "4k") => 4096,
        _ => return Err(invalid()),
    };
    let tier = match edge {
        ..=1024 => "1K",
        1025..=2048 => "2K",
        2049..=4096 if !imagen => "4K",
        _ => return Err(invalid()),
    };
    let ratio = ratio.or_else(|| {
        let (w, h) = pixels?;
        let formats = if imagen {
            &["1:1", "4:3", "3:4", "16:9", "9:16"][..]
        } else {
            &[
                "1:1", "4:3", "3:4", "3:2", "2:3", "5:4", "4:5", "16:9", "9:16", "21:9",
            ][..]
        };
        formats.iter().copied().min_by_key(|s| {
            let (x, y) = dimensions(s, ':').unwrap();
            (w * y).abs_diff(h * x) * 100 / y
        })
    });
    Ok((Some(tier), ratio))
}

fn payload(request: &Request<'_>) -> Result<(String, Value), Error> {
    let Request {
        api,
        model,
        prompt,
        references,
        ..
    } = request;
    let edit = !references.is_empty();
    let mut options = json!({});
    if matches!(api, Api::Gemini | Api::Imagen) {
        let imagen = matches!(api, Api::Imagen);
        let (size, ratio) = google_size(request.size, request.aspect_ratio, imagen)?;
        if let Some(ratio) = ratio {
            options["aspectRatio"] = json!(ratio);
        }
        if let Some(size) = size {
            options[if imagen {
                "sampleImageSize"
            } else {
                "imageSize"
            }] = json!(size);
        }
        let model = http::encode_uri_component(model.trim_start_matches("models/"));
        if matches!(api, Api::Imagen) {
            if edit {
                return Err(error(
                    "Choose an image editing model to use reference images.",
                ));
            }
            options["sampleCount"] = json!(1);
            return Ok((
                format!("models/{model}:predict"),
                json!({"instances":[{"prompt":prompt}], "parameters":options}),
            ));
        }
        let mut parts = vec![json!({"text":prompt})];
        for (mime, bytes) in *references {
            parts.push(json!({"inlineData":{"mimeType":mime,"data":STANDARD.encode(bytes)}}));
        }
        let mut config = json!({"responseModalities":["IMAGE"]});
        if request.size.is_some() || request.aspect_ratio.is_some() {
            config["imageConfig"] = options;
        }
        // Move the base64 inputs into the envelope without cloning large values.
        let mut body = json!({"contents":[{"role":"user"}], "generationConfig":config});
        body["contents"][0]["parts"] = Value::Array(parts);
        return Ok((format!("models/{model}:generateContent"), body));
    }

    if let Some(size) = openai_size(request) {
        options["size"] = json!(size);
    }
    let images = references.iter().map(|(mime, bytes)| {
        let data_url = format!("data:{mime};base64,{}", STANDARD.encode(bytes));
        json!({"image_url":data_url})
    });
    if matches!(api, Api::Images) {
        options["model"] = json!(model);
        options["prompt"] = json!(prompt);
        // Older Images endpoints default to a URL. GPT Image only supports
        // inline data and rejects this extra parameter.
        if !gpt_image(model) {
            options["response_format"] = json!("b64_json");
        }
        if edit {
            options["images"] = Value::Array(images.collect());
            return Ok(("images/edits".into(), options));
        }
        return Ok(("images/generations".into(), options));
    }

    let text = if matches!(api, Api::Codex { .. }) {
        codex_prompt(request)
    } else {
        (*prompt).to_owned()
    };
    let mut content = vec![json!({"type":"input_text","text":text})];
    for mut image in images {
        image["type"] = json!("input_image");
        content.push(image);
    }
    options["type"] = json!("image_generation");
    options["action"] = json!(if edit { "edit" } else { "generate" });
    let mut body = json!({
        "model":model, "input":[{"role":"user"}],
        "tools":[options], "tool_choice":{"type":"image_generation"}, "store":false
    });
    body["input"][0]["content"] = Value::Array(content);
    if matches!(api, Api::Codex { .. }) {
        body["stream"] = json!(true);
        body["instructions"] = json!("Generate one image with the image generation tool.");
    }
    Ok(("responses".into(), body))
}

fn result(item: &Value) -> Option<&str> {
    if item["type"] == "image_generation_call" {
        item["result"].as_str()
    } else {
        None
    }
}

fn output(response: &Value) -> Option<&str> {
    response["output"].as_array()?.iter().find_map(result)
}

fn inline_image(part: &Value) -> Option<&str> {
    if part["thought"] == true {
        return None;
    }
    part["inlineData"]["data"]
        .as_str()
        .or_else(|| part["inline_data"]["data"].as_str())
}

fn decode(data: &str) -> Result<Vec<u8>, Error> {
    STANDARD
        .decode(data)
        .ok()
        .filter(|bytes| !bytes.is_empty())
        .ok_or_else(|| error("The service returned invalid image data."))
}

fn limited(detail: &Value) -> bool {
    ["code", "type"].into_iter().any(|key| {
        matches!(
            detail[key].as_str(),
            Some("rate_limit_exceeded" | "usage_limit_reached" | "insufficient_quota")
        )
    })
}

fn parse(api: Api<'_>, bytes: &[u8]) -> Result<Vec<u8>, Error> {
    let missing = || {
        error(
            "No image was returned. Check the prompt and the selected model's image generation support.",
        )
    };
    if let Ok(body) = serde_json::from_slice::<Value>(bytes) {
        if limited(&body["error"]) {
            return Err(rejected(429));
        }
        let data = match api {
            Api::Gemini => body["candidates"][0]["content"]["parts"]
                .as_array()
                .and_then(|parts| parts.iter().find_map(inline_image)),
            Api::Imagen => body["predictions"][0]["bytesBase64Encoded"].as_str(),
            Api::Images => body["data"][0]["b64_json"].as_str(),
            Api::Responses | Api::Codex { .. } => output(&body),
        };
        return decode(data.ok_or_else(missing)?);
    }
    if !matches!(api, Api::Codex { .. } | Api::Responses) {
        return Err(missing());
    }
    let mut decoder = SseFrameDecoder::new();
    let frames = decoder.push_bytes(bytes).map_err(|_| missing())?;
    let mut image = None;
    for frame in frames
        .into_iter()
        .chain(decoder.finish().map_err(|_| missing())?)
    {
        if frame.data == "[DONE]" {
            break;
        }
        let event: Value = serde_json::from_str(&frame.data).map_err(|_| missing())?;
        match event["type"].as_str() {
            Some("error" | "response.failed") => {
                if limited(&event["response"]["error"])
                    || limited(&event["error"])
                    || limited(&event)
                {
                    return Err(rejected(429));
                }
                return Err(missing());
            }
            Some("response.output_item.done") if image.is_none() => {
                image = result(&event["item"]).map(decode).transpose()?;
            }
            Some("response.completed" | "response.done") if image.is_none() => {
                image = output(&event["response"]).map(decode).transpose()?;
            }
            _ => {}
        }
    }
    image.ok_or_else(missing)
}

/// Returns the first complete image. The caller validates its file format before saving.
pub async fn generate(request: Request<'_>) -> Result<Vec<u8>, Error> {
    validate_account_custom_base_url(request.base_url, true)
        .map_err(|_| error("Use HTTPS or a local address for the image service."))?;
    let (endpoint, body) = payload(&request)?;
    let url = format!("{}/{endpoint}", request.base_url.trim_end_matches('/'));
    let mut headers = vec![("content-type", "application/json")];
    let bearer;
    if matches!(request.api, Api::Gemini | Api::Imagen) {
        headers.push(("x-goog-api-key", request.key));
    } else if !request.key.is_empty() {
        bearer = format!("Bearer {}", request.key);
        headers.push(("authorization", &bearer));
    }
    let residency;
    if let Api::Codex { account_id } = request.api {
        residency = codex_residency(request.key);
        if let Some(value) = residency.as_deref() {
            headers.push(("x-openai-internal-codex-residency", value));
        }
        headers.extend([
            ("originator", "momo"),
            ("accept", "text/event-stream"),
            ("user-agent", "momo"),
        ]);
        if let Some(id) = account_id {
            headers.push(("chatgpt-account-id", id));
        }
    }
    let bytes = serde_json::to_vec(&body).map_err(|_| error("Invalid image request."))?;
    drop(body);
    let post = http::send_once(http::Request {
        url: &url,
        headers: &headers,
        body: Some(&bytes),
        proxy: request.proxy,
    });
    // send_once limits the complete response to http::BODY_MAX (including SSE frames).
    let response = tokio::time::timeout(Duration::from_secs(300), post)
        .await
        .map_err(|_| error("The image service timed out."))?
        .map_err(|failure| match failure {
            http::Failure::TooLarge => {
                error("The response is too large. Try a smaller image size.")
            }
            _ => error("Could not read a response from the image service."),
        })?;
    if !(200..300).contains(&response.status) {
        return Err(rejected(response.status));
    }
    parse(request.api, &response.body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::{io::AsyncWriteExt, net::TcpListener};

    const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+a1ZkAAAAASUVORK5CYII=";

    fn request(api: Api<'_>) -> Request<'_> {
        Request {
            api,
            base_url: "",
            key: "test-secret",
            model: "fixture",
            prompt: "Draw a cup",
            size: None,
            aspect_ratio: Some("16:9"),
            references: &[],
            proxy: None,
        }
    }

    async fn exchange(
        request: Request<'_>,
        status: u16,
        response: &str,
    ) -> (String, Value, Result<Vec<u8>, Error>) {
        let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/v1/", server.local_addr().unwrap());
        let handler = async {
            let (mut socket, _) = server.accept().await.unwrap();
            let raw = http::test_support::read_request(&mut socket).await;
            let reply = format!(
                "HTTP/1.1 {status} Mock\r\nContent-Length: {}\r\n\r\n{response}",
                response.len()
            );
            socket.write_all(reply.as_bytes()).await.unwrap();
            String::from_utf8(raw).unwrap()
        };
        let (sent, result) = tokio::join!(
            tokio::time::timeout(Duration::from_secs(5), handler),
            generate(Request {
                base_url: &url,
                ..request
            })
        );
        let sent = sent.expect("missing image request");
        let (head, body) = sent.split_once("\r\n\r\n").unwrap();
        (head.to_owned(), serde_json::from_str(body).unwrap(), result)
    }

    #[tokio::test]
    async fn gemini_sends_references_and_skips_thought_images() {
        let references = [("image/png", STANDARD.decode(PNG).unwrap())];
        let mut req = request(Api::Gemini);
        req.references = &references;
        req.model = "models/fixture";
        req.size = Some("2K");
        let reply = json!({"candidates":[{"content":{"parts":[
            {"thought":true,"inlineData":{"data":"AA=="}},
            {"text":"Done"},{"inlineData":{"mimeType":"image/png","data":PNG}}
        ]}}]});
        let (head, body, image) = exchange(req, 200, &reply.to_string()).await;
        assert!(head.starts_with("POST /v1/models/fixture:generateContent "));
        assert!(head.contains("x-goog-api-key: test-secret"));
        assert!(!head.contains("authorization:"));
        assert_eq!(
            body["generationConfig"]["imageConfig"],
            json!({"aspectRatio":"16:9","imageSize":"2K"})
        );
        assert_eq!(body["contents"][0]["parts"][1]["inlineData"]["data"], PNG);
        assert_eq!(image.unwrap(), references[0].1);
    }

    #[tokio::test]
    async fn imagen_uses_prediction_format_and_never_discards_reference_input() {
        let reply = json!({"predictions":[{"bytesBase64Encoded":PNG}]});
        let (head, body, image) = exchange(request(Api::Imagen), 200, &reply.to_string()).await;
        assert!(head.starts_with("POST /v1/models/fixture:predict "));
        assert_eq!(body["parameters"]["sampleCount"], 1);
        assert_eq!(image.unwrap(), STANDARD.decode(PNG).unwrap());
        assert!(
            payload(&Request {
                references: &[("image/png", vec![1])],
                ..request(Api::Imagen)
            })
            .is_err()
        );
    }

    #[tokio::test]
    async fn openai_images_use_generation_and_edit_endpoints() {
        let reference = [("image/png", STANDARD.decode(PNG).unwrap())];
        let reply = json!({"data":[{"b64_json":PNG}]}).to_string();
        for edit in [true, false] {
            let mut req = request(Api::Images);
            if edit {
                req.references = &reference;
            }
            let (head, body, image) = exchange(req, 200, &reply).await;
            assert!(head.contains("authorization: Bearer test-secret"));
            assert_eq!(body["size"], "1536x1024");
            assert_eq!(body["response_format"], "b64_json");
            if edit {
                assert!(head.starts_with("POST /v1/images/edits "));
                assert_eq!(
                    body["images"][0]["image_url"],
                    format!("data:image/png;base64,{PNG}")
                );
            } else {
                assert!(head.starts_with("POST /v1/images/generations "));
                assert!(body.get("images").is_none());
            }
            assert_eq!(image.unwrap(), reference[0].1);
        }
    }

    #[tokio::test]
    async fn chat_models_force_the_image_tool_and_codex_streams_only_final_images() {
        let item = json!({"type":"image_generation_call","result":PNG});
        let reply = json!({"output":[{"type":"message"},item]}).to_string();
        let (head, body, image) = exchange(request(Api::Responses), 200, &reply).await;
        assert!(head.starts_with("POST /v1/responses "));
        assert_eq!(body["tool_choice"]["type"], "image_generation");
        assert_eq!(body["store"], false);
        assert_eq!(image.unwrap(), STANDARD.decode(PNG).unwrap());

        let codex = Api::Codex {
            account_id: Some("fixture-account"),
        };
        let done = json!({"type":"response.output_item.done","item":item});
        let partial = json!({"type":"response.image_generation_call.partial_image","partial_image_b64":"AA=="});
        let response = format!("data: {partial}\r\n\r\ndata: {done}\r\n\r\ndata: [DONE]\n\n");
        let key = token(" eu ", "us");
        let (head, body, image) = exchange(
            Request {
                key: &key,
                ..request(codex)
            },
            200,
            &response,
        )
        .await;
        assert!(head.contains("x-openai-internal-codex-residency: eu"));
        assert_eq!(body["tools"][0]["size"], "1536x1024");
        assert_eq!(
            body["input"][0]["content"][0]["text"],
            "Draw a cup\n\nOutput format: landscape image, 16:9 aspect ratio."
        );
        assert!(head.contains("chatgpt-account-id: fixture-account"));
        assert_eq!(body["stream"], true);
        assert_eq!(image.unwrap(), STANDARD.decode(PNG).unwrap());
    }

    fn token(data: &str, compute: &str) -> String {
        let claims = json!({"https://api.openai.com/auth":{"chatgpt_data_residency": data,"chatgpt_compute_residency":compute}});
        format!(
            "fixture.{}.sig",
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(claims.to_string())
        )
    }

    #[test]
    fn codex_respects_data_residency_and_pixel_shape_and_images_omit_format_only_for_gpt() {
        assert_eq!(codex_residency(&token("NO_CONSTRAINT", "eu")), None);
        assert_eq!(codex_residency(&token("  ", "eu")).as_deref(), Some("eu"));
        assert_eq!(codex_residency(&token("eu\r\nx", "us")), None);
        let mut req = request(Api::Codex { account_id: None });
        for ratio in ["3:4", "2:3", "9:16"] {
            req.aspect_ratio = Some(ratio);
            assert_eq!(openai_size(&req), Some("1024x1536"));
        }
        req.size = Some("1024x1024");
        assert!(codex_prompt(&req).ends_with("square image, 1024x1024 pixels."));
        for model in [
            "gpt-image-1",
            "chatgpt-image-latest",
            "flux",
            "grok-imagine-image",
        ] {
            let (_, body) = payload(&Request {
                model,
                ..request(Api::Images)
            })
            .unwrap();
            assert_eq!(
                body.get("response_format").is_none(),
                model.contains("gpt-image-")
            );
        }
    }

    #[test]
    fn google_pixel_sizes_become_supported_resolution_and_shape_hints() {
        for (api, name, ratio) in [
            (Api::Gemini, "imageSize", "3:2"),
            (Api::Imagen, "sampleImageSize", "4:3"),
        ] {
            let mut req = request(api);
            req.size = Some("1536x1024");
            req.aspect_ratio = None;
            let (_, body) = payload(&req).unwrap();
            let options = if matches!(api, Api::Imagen) {
                &body["parameters"]
            } else {
                &body["generationConfig"]["imageConfig"]
            };
            assert_eq!(options[name], "2K");
            assert_eq!(options["aspectRatio"], ratio);
            assert_eq!(
                options.as_object().unwrap().contains_key("imageSize"),
                matches!(api, Api::Gemini)
            );
            req.size = Some("bad");
            assert!(payload(&req).is_err());
            req.size = Some("4K");
            assert_eq!(payload(&req).is_ok(), matches!(api, Api::Gemini));
        }
    }

    #[tokio::test]
    async fn failures_hide_secrets_and_preserve_quota_status_without_following_urls() {
        for status in [400, 401, 403, 429, 503] {
            let (_, _, result) = exchange(request(Api::Images), status, "error test-secret").await;
            let err = result.unwrap_err();
            assert_eq!(err.status, Some(status));
            assert!(!err.message.contains("test-secret"));
        }
        for invalid in [
            r#"{"data":[{"url":"https://example.invalid/image"}]}"#,
            r#"{"data":[{"b64_json":"!"}]}"#,
            "{}",
        ] {
            assert!(parse(Api::Images, invalid.as_bytes()).is_err());
        }
        let failure = br#"data: {"type":"response.failed","response":{"error":{"code":"usage_limit_reached"}}}"#;
        let err = parse(Api::Codex { account_id: None }, failure).unwrap_err();
        assert_eq!(err.status, Some(429));
        let err = parse(Api::Images, br#"{"error":{"type":"insufficient_quota"}}"#).unwrap_err();
        assert_eq!(err.status, Some(429));
    }
}
