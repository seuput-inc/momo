//! Bot API and Discord REST. Only the native vault supplies tokens. Every request goes to
//! the provider's fixed HTTPS origin, without redirects, and errors never include a URL or body.

use std::time::Duration;

use serde_json::{Value, json};

use super::connectors::Target;
use crate::http::{self, Request};

const INVALID: &str = "Invalid private message destination";
const REFUSED: &str = "The messaging service did not confirm the request";

pub(crate) fn valid_id(value: &str) -> bool {
    !value.starts_with('0')
        && value.bytes().all(|b| b.is_ascii_digit())
        && value.parse::<u64>().is_ok()
}

pub(crate) fn valid_account(service: &str, account: &str) -> bool {
    matches!(service, "telegram" | "discord")
        && super::accounts::bot_connectors::id_ok(account, &format!("{service}-"))
}

pub(super) fn valid_token(service: &str, token: &str) -> bool {
    let part = |text: &str| {
        !text.is_empty()
            && text
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    };
    (10..=300).contains(&token.len())
        && match service {
            "telegram" => token
                .split_once(':')
                .is_some_and(|(id, key)| valid_id(id) && part(key)),
            "discord" => token.split('.').count() == 3 && token.split('.').all(part),
            _ => false,
        }
}

pub(super) async fn request(
    service: &str,
    token: &str,
    method: &str,
    body: Option<Value>,
) -> Result<Value, String> {
    if !valid_token(service, token) {
        return Err("Check the saved bot token".into());
    }
    let mut headers = vec![("content-type", "application/json")];
    let auth;
    let url = if service == "telegram" {
        format!("https://api.telegram.org/bot{token}/{method}")
    } else {
        auth = format!("Bot {token}");
        headers.push(("authorization", &auth));
        headers.push((
            "user-agent",
            "DiscordBot (https://github.com/seuput-inc/momo, 1)",
        ));
        format!("https://discord.com/api/v10/{method}")
    };
    let body = body.map(|v| v.to_string());
    let response = tokio::time::timeout(
        Duration::from_secs(30),
        http::send_once(Request {
            url: &url,
            headers: &headers,
            body: body.as_deref().map(str::as_bytes),
            proxy: None,
        }),
    )
    .await
    .map_err(|_| REFUSED)?
    .map_err(|_| REFUSED)?;
    if !(200..300).contains(&response.status) {
        return Err(format!("{REFUSED} (HTTP {})", response.status));
    }
    let mut data: Value = serde_json::from_slice(&response.body).map_err(|_| REFUSED)?;
    if service == "telegram" {
        if data["ok"] != true || data["result"].is_null() {
            return Err(REFUSED.into());
        }
        return Ok(data["result"].take());
    }
    Ok(data)
}

/// The native import checks the token's service and identity before storing it.
pub(super) async fn identity(service: &str, token: &str) -> Result<String, String> {
    let method = if service == "telegram" {
        "getMe"
    } else {
        "users/@me"
    };
    let me = request(service, token, method, None).await?;
    bot_user(service, &me).ok_or_else(|| REFUSED.into())
}

fn bot_user(service: &str, me: &Value) -> Option<String> {
    match service {
        "telegram" if me["is_bot"] == true => {
            Some(me["id"].as_u64().filter(|id| *id > 0)?.to_string())
        }
        "discord" if me["bot"] == true => {
            Some(me["id"].as_str().filter(|id| valid_id(id))?.to_owned())
        }
        _ => None,
    }
}

/// Never downgrade a reply to a new message when the referenced message has gone.
fn reply(target: &Target, text: &str) -> Result<(String, Value), String> {
    if text.trim().is_empty() || Target::parse(&target.handle()).as_ref() != Some(target) {
        return Err(INVALID.into());
    }
    match target {
        Target::Telegram {
            chat,
            thread,
            message,
            ..
        } => {
            if text.encode_utf16().count() > 4096 {
                return Err("Telegram replies allow up to 4096 characters".into());
            }
            let mut body = json!({
                "chat_id":chat.parse::<u64>().map_err(|_| INVALID)?,
                "text":text,
                "link_preview_options":{"is_disabled":true},
                "reply_parameters":{"message_id":message.parse::<u64>().map_err(|_| INVALID)?, "allow_sending_without_reply":false},
            });
            if let Some(id) = thread {
                body["message_thread_id"] = id.parse::<u64>().map_err(|_| INVALID)?.into();
            }
            Ok(("sendMessage".into(), body))
        }
        Target::Discord {
            channel, message, ..
        } => {
            if text.encode_utf16().count() > 2000 {
                return Err("Discord replies allow up to 2000 characters".into());
            }
            Ok((
                format!("channels/{channel}/messages"),
                json!({
                    "content":text, "allowed_mentions":{"parse":[],"replied_user":false},
                    "message_reference":{"message_id":message,"channel_id":channel,"fail_if_not_exists":true},
                    "flags":4
                }),
            ))
        }
        _ => Err(INVALID.into()),
    }
}

/// Check the exact approved body before reserving a delivery receipt.
pub(crate) fn validate_reply(target: &Target, text: &str) -> Result<(), String> {
    reply(target, text).map(|_| ())
}

pub async fn post(target: &Target, token: &str, text: &str) -> Result<(), String> {
    let (method, body) = reply(target, text)?;
    let sent = request(target.source(), token, &method, Some(body)).await?;
    let confirmed = match target {
        Target::Telegram { chat, .. } => {
            sent["message_id"].is_u64()
                && sent["chat"]["id"]
                    .as_u64()
                    .is_some_and(|id| id.to_string() == *chat)
        }
        Target::Discord { channel, .. } => {
            sent["id"].as_str().is_some_and(valid_id) && sent["channel_id"] == *channel
        }
        _ => false,
    };
    if confirmed {
        Ok(())
    } else {
        Err(REFUSED.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_replies_are_bound_to_the_message_and_never_ping() {
        let telegram = Target::parse("telegram:telegram-0123456789abcdef/42/7/24").unwrap();
        let (method, body) = reply(&telegram, "hello").unwrap();
        assert_eq!(method, "sendMessage");
        assert_eq!(body["chat_id"], 42);
        assert_eq!(body["message_thread_id"], 7);
        assert_eq!(
            body["reply_parameters"],
            json!({"message_id":24,"allow_sending_without_reply":false})
        );
        let discord = Target::parse("discord:discord-0123456789abcdef/42/17/24").unwrap();
        let (method, body) = reply(&discord, "@everyone").unwrap();
        assert_eq!(method, "channels/42/messages");
        assert_eq!(
            body["allowed_mentions"],
            json!({"parse":[],"replied_user":false})
        );
        assert_eq!(
            body["message_reference"],
            json!({"message_id":"24","channel_id":"42","fail_if_not_exists":true})
        );
        assert!(reply(&discord, &"a".repeat(2001)).is_err());
    }

    #[test]
    fn provider_credentials_do_not_cross_services_or_accept_users() {
        let telegram = "42:synthetic_token";
        let discord = "synthetic.test.token";
        assert!(valid_token("telegram", telegram));
        assert!(valid_token("discord", discord));
        assert!(!valid_token("telegram", discord));
        assert!(!valid_token("discord", telegram));
        assert!(!valid_token("telegram", "42:synthetic/other"));
        assert!(!valid_token("discord", "synthetic.test.token\r"));
        assert!(bot_user("telegram", &json!({"id":42,"is_bot":false})).is_none());
        assert!(bot_user("discord", &json!({"id":"42"})).is_none());
    }
}
