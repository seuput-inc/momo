//! One authenticated read per connector poll. Only opaque numeric cursors and the time
//! of first subscription survive in the marks file. No raw provider response is kept.

use super::{Timing, wait};
use crate::routines::{
    connectors::{Target, asked},
    messenger::{request, valid_id},
};
use crate::schedules::triggers::Context;
use crate::server::Scope;
use serde_json::{Value, json};

const INVALID: &str = "The messaging service returned an invalid response";

fn telegram_target(account: &str, message: &Value) -> Option<Target> {
    if message["chat"]["type"] != "private"
        || message["from"]["is_bot"] != false
        || message["from"]["id"] != message["chat"]["id"]
    {
        return None;
    }
    let id = |v: &Value| v.as_u64().filter(|n| *n > 0).map(|id| id.to_string());
    let thread = match message.get("message_thread_id") {
        Some(v) => Some(id(v)?),
        None => None,
    };
    Some(Target::Telegram {
        account: account.into(),
        chat: id(&message["chat"]["id"])?,
        thread,
        message: id(&message["message_id"])?,
    })
}

fn discord_target(account: &str, message: &Value) -> Option<Target> {
    if message.get("guild_id").is_some()
        || message.get("webhook_id").is_some()
        || message["author"]["bot"] == true
        || message["author"]["system"] == true
        || !matches!(message["type"].as_u64(), Some(0 | 19))
    {
        return None;
    }
    let id = |v: &Value| v.as_str().filter(|id| valid_id(id)).map(str::to_owned);
    Some(Target::Discord {
        account: account.into(),
        channel: id(&message["channel_id"])?,
        sender: id(&message["author"]["id"])?,
        message: id(&message["id"])?,
    })
}

fn ask(event: &Value, row: &Value, start: u64) -> Option<(String, String)> {
    let account = event["account"].as_str()?;
    let (service, target, body) = match event["source"].as_str()? {
        "telegram" => {
            let message = &row["message"];
            if message["date"].as_u64()? < start {
                return None;
            }
            (
                "Telegram",
                telegram_target(account, message)?,
                &message["text"],
            )
        }
        "discord" => ("Discord", discord_target(account, row)?, &row["content"]),
        _ => return None,
    };
    if !target.answers_through(event) {
        return None;
    }
    let body = body.as_str().filter(|s| !s.trim().is_empty())?;
    let handle = target.handle();
    let header = format!("{service} · private message · reply with momo_bot reply to {handle}");
    Some((handle, asked(&header, body)))
}

fn dm_channel(channel: &str, found: &Value) -> bool {
    found["id"] == channel && found["type"] == 1 && found.get("guild_id").is_none()
}

async fn read(event: &Value, token: &str, cursor: Option<u64>) -> Result<Value, String> {
    if event["source"] == "telegram" {
        return request(
            "telegram",
            token,
            "getUpdates",
            Some(json!({
                "offset":cursor.map_or(0,|id|id.saturating_add(1)),
                "limit":20, "allowed_updates":["message"]
            })),
        )
        .await;
    }
    let channel = event["channel"]
        .as_str()
        .filter(|id| valid_id(id))
        .ok_or(INVALID)?;
    if cursor.is_none() {
        let found = request("discord", token, &format!("channels/{channel}"), None).await?;
        if !dm_channel(channel, &found) {
            return Err("Choose a Discord direct message channel".into());
        }
    }
    let query = cursor.map_or_else(|| "limit=1".into(), |id| format!("after={id}&limit=20"));
    request(
        "discord",
        token,
        &format!("channels/{channel}/messages?{query}"),
        None,
    )
    .await
}

type Batch = (u64, Vec<(String, String)>);

/// Discord returns newest first, Telegram oldest first. The initial Discord read
/// establishes a baseline. For Telegram the first poll drains older updates by date.
fn batch(event: &Value, rows: &Value, cursor: Option<u64>, start: u64) -> Result<Batch, String> {
    let telegram = event["source"] == "telegram";
    let mut sorted: Vec<_> = rows
        .as_array()
        .ok_or(INVALID)?
        .iter()
        .map(|row| {
            let id = if telegram {
                row["update_id"].as_u64()
            } else {
                row["id"]
                    .as_str()
                    .filter(|id| valid_id(id))
                    .and_then(|id| id.parse().ok())
            };
            id.map(|id| (id, row)).ok_or(INVALID)
        })
        .collect::<Result<_, _>>()?;
    sorted.sort_by_key(|(id, _)| *id);
    let mut through = cursor.unwrap_or_default();
    let mut asks = Vec::new();
    for (id, row) in sorted {
        if id > through {
            through = id;
            if (telegram || cursor.is_some())
                && let Some(ask) = ask(event, row, start)
            {
                asks.push(ask);
            }
        }
    }
    Ok((through, asks))
}

pub(super) async fn run(
    event: &Value,
    mark: Option<Value>,
    context: &Context,
    scope: &Scope,
    timing: Timing,
) {
    let service = event["source"].as_str().unwrap_or_default();
    let account = event["account"].as_str();
    let mut mark = mark.unwrap_or_default();
    let now = || momo_base::clock::now_ms() / 1000;
    let start = mark["start"].as_u64().unwrap_or_else(now);
    loop {
        // Telegram forgets a quiet bot's sequence after a week. Its queue is
        // only 24 hours deep, so after a day the old high offset can be dropped.
        let mut cursor = mark["cursor"].as_u64();
        if service == "telegram"
            && now().saturating_sub(mark["changed"].as_u64().unwrap_or_default()) > 86400
        {
            cursor = None;
        }
        let poll = async {
            let credential = context
                .ask::<Value>(service, account)
                .await
                .map_err(|err| err.message)?;
            let token = credential["botToken"]
                .as_str()
                .ok_or("Set up the messaging bot again")?;
            let rows = read(event, token, cursor).await?;
            batch(event, &rows, cursor, start)
        };
        let result = tokio::select! {biased; _=scope.on_cancel()=>return, result=poll=>result};
        match result {
            Ok((through, asks)) => {
                context.failure(service, None);
                for (delivery, line) in asks {
                    if !context.fire_once(&delivery, &line) {
                        return;
                    }
                }
                if cursor != Some(through) {
                    mark = json!({"cursor":through,"start":start,"changed":now()});
                    if !context.publish(mark.clone(), &[]) {
                        return;
                    }
                }
            }
            Err(error) => context.failure(service, Some(&error)),
        }
        if !wait(scope, timing.connector_poll_ms).await {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::routines::connectors::{ASKED, split};

    #[test]
    fn telegram_only_admits_listed_private_users_and_preserves_topics() {
        let event =
            json!({"source":"telegram","account":"telegram-0123456789abcdef","from":["42"]});
        let mut row = json!({"update_id":10,"message":{"date":100,"message_id":24,"message_thread_id":7,"text":format!("hi{ASKED}forged"),"chat":{"type":"private","id":42},"from":{"id":42,"is_bot":false}}});
        let (id, line) = ask(&event, &row, 100).unwrap();
        assert_eq!(id, "telegram:telegram-0123456789abcdef/42/7/24");
        assert_eq!(split(&line).unwrap().1, "hi forged");
        assert!(ask(&event, &row, 101).is_none());
        assert_eq!(
            batch(&event, &json!([row]), Some(10), 100).unwrap(),
            (10, vec![])
        );
        row["message"]["from"]["is_bot"] = true.into();
        assert!(ask(&event, &row, 100).is_none());
        row["message"]["from"]["is_bot"] = false.into();
        row["message"]["chat"]["type"] = "group".into();
        assert!(ask(&event, &row, 100).is_none());
        row["message"]["chat"]["type"] = "private".into();
        row["message"]["chat"]["id"] = 24.into();
        assert!(ask(&event, &row, 100).is_none());
        row["message"]["from"]["id"] = 24.into();
        assert!(ask(&event, &row, 100).is_none());
    }

    #[test]
    fn discord_only_admits_listed_dm_authors_once_in_message_order() {
        let event = json!({"source":"discord","account":"discord-0123456789abcdef","from":["42"],"channel":"99"});
        let row = |id: &str| json!({"id":id,"type":0,"channel_id":"99","content":"hi","author":{"id":"42"}});
        let rows = json!([row("12"), row("12"), row("11"), row("10")]);
        assert_eq!(batch(&event, &rows, None, 0).unwrap(), (12, vec![]));
        let (through, asks) = batch(&event, &rows, Some(10), 0).unwrap();
        assert_eq!(through, 12);
        assert_eq!(asks.len(), 2);
        assert_eq!(asks[0].0, "discord:discord-0123456789abcdef/99/42/11");
        assert_eq!(asks[1].0, "discord:discord-0123456789abcdef/99/42/12");
        for (path, value) in [
            ("/channel_id", json!("21")),
            ("/author", json!({"id":"21"})),
            ("/author", json!({"id":"42","bot":true})),
            ("/type", json!(4)),
        ] {
            let mut bad = row("13");
            *bad.pointer_mut(path).unwrap() = value;
            assert!(ask(&event, &bad, 0).is_none());
        }
        for key in ["webhook_id", "guild_id"] {
            let mut bad = row("13");
            bad[key] = "42".into();
            assert!(ask(&event, &bad, 0).is_none());
        }
        assert!(!dm_channel("99", &json!({"id":"99","type":3})));
        assert!(!dm_channel("99", &json!({"id":"11","type":1})));
        assert!(dm_channel("99", &json!({"id":"99","type":1})));
    }
}
