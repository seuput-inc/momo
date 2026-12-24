//! A bot's Slack thread chats as main reaches them (`routines/slack_mirror.rs` holds the rules):
//! - `schedules.threadChat {service, run, session}`: the chat the desktop opened for a thread's first ask
//!   (`AgentControl::thread_chat`).
//! - `schedules.mirror {service, session, text}`: the owner typed `text` in `session`; when it is a thread's
//!   chat set to post, it posts there (checking Slack Connect before each post). Answers
//!   `{posted: bool}`. The bot token is read from the core's vault for this one call (`routines::accounts`, #408).
//! - `schedules.command {request: {action: "mirror", id, key, op, post?, on?}}`: the owner's `set` (the chat's switch),
//!   `retry` and `dismiss` of a failed post, `delete` of a posted one from Slack.
//!
//! After Orca `main/external-conversations/slack-mirror.ts:80-217` (`admitted`, `retry`, `dismiss`, `deleteFromSlack`).

use std::sync::Arc;

use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::{RunParams, Service, asked};
use crate::relock::Relock;
use crate::routines::slack_mirror::{self, place_of};
use crate::server::{Call, Fault, Registry, Reply};

type Object = Map<String, Value>;

#[derive(Deserialize)]
struct ThreadChatParams {
    #[serde(flatten)]
    run: RunParams,
    session: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MirrorParams {
    session: String,
    text: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ActionParams {
    id: String,
    key: String,
    op: String,
    #[serde(default)]
    post: Option<String>,
    #[serde(default)]
    on: Option<bool>,
}

/// The bot token a post goes with: the kept one of the Slack app routine `id` listens to (`routines::accounts`, #408).
fn bot_token(service: &Service, id: &str) -> Option<String> {
    let app = service.engine.relock().slack_app(id)?.to_owned();
    crate::routines::accounts::slack_tokens(&app).map(|tokens| tokens.bot_token)
}

fn post_row(id: &str, text: &str, state: &str, now: i64) -> Object {
    let mut post = Object::new();
    post.insert("id".into(), id.into());
    post.insert("text".into(), slack_mirror::kept_text(text).into());
    post.insert("state".into(), state.into());
    post.insert("at".into(), crate::schedules::rules::iso(now).into());
    post
}

/// One message on its way to a Slack thread.
struct Outgoing<'a> {
    id: &'a str,
    key: &'a str,
    post_id: &'a str,
    text: &'a str,
    /// The chat it was typed in; none for a Retry, which the owner asks for on the thread itself.
    typed_in: Option<&'a str>,
}

/// The last look before a message goes out: the thread still posts, and the chat it was typed in is still that
/// thread's. One made the bot's home chat meanwhile is not (`release_threads`).
fn admitted(service: &Service, message: &Outgoing<'_>, external: bool, now: i64) -> bool {
    service.with(|engine| {
        let mut admitted = false;
        engine.change_thread(message.id, message.key, |row| {
            row.insert("external".into(), external.into());
            let chat = row.get("session").and_then(Value::as_str);
            admitted = slack_mirror::posts(row)
                && message.typed_in.is_none_or(|typed| chat == Some(typed));
            if admitted {
                let post = post_row(message.post_id, message.text, "posting", now);
                slack_mirror::with_post(row, message.post_id, Some(post));
            }
        });
        admitted
    })
}

/// Posts one message of a thread chat and records what became of it; a refusal that leaves the chat unable to post
/// blocks it (Orca `slackMirrorBlockOf`).
async fn send(service: &Arc<Service>, message: Outgoing<'_>, token: &str) -> bool {
    let Outgoing {
        id,
        key,
        post_id,
        text,
        ..
    } = message;
    let now = service.at(None);
    let Some((_, channel, thread)) = place_of(key) else {
        return false;
    };
    let external = slack_mirror::external(token, channel).await.unwrap_or(true);
    if !admitted(service, &message, external, now) {
        return false;
    }
    let sent = slack_mirror::post(token, channel, thread, text).await;
    let now = service.at(None);
    let posted = sent.is_ok();
    service.with(|engine| {
        engine.change_thread(id, key, |row| {
            let mut post = post_row(post_id, text, if posted { "posted" } else { "failed" }, now);
            match &sent {
                Ok(ts) => {
                    post.insert("ts".into(), ts.as_str().into());
                }
                Err(error) => {
                    post.insert("error".into(), error.as_str().into());
                    if let Some(blocked) = slack_mirror::block_of(error) {
                        row.insert("blocked".into(), blocked.into());
                    }
                }
            }
            slack_mirror::with_post(row, post_id, Some(post));
        })
    });
    posted
}

async fn mirror(call: Call) -> Result<Reply, Fault> {
    let (service, now, params): (_, _, MirrorParams) = asked(&call)?;
    let found = service.with(|engine| engine.thread_of_session(&params.session));
    let Some((id, row)) = found else {
        return Reply::json(&json!({ "posted": false }));
    };
    let key = row
        .get("key")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    if params.text.trim().is_empty() || !slack_mirror::may_post(&row) {
        return Reply::json(&json!({ "posted": false }));
    }
    // A vault that cannot be read now posts nothing; its card says so once the owner opens the bot's page.
    let Some(token) = bot_token(&service, &id) else {
        return Reply::json(&json!({ "posted": false }));
    };
    let post_id = format!("post-{now}-{}", super::uuid());
    let message = Outgoing {
        id: &id,
        key: &key,
        post_id: &post_id,
        text: &params.text,
        typed_in: Some(&params.session),
    };
    let posted = send(&service, message, &token).await;
    Reply::json(&json!({ "posted": posted }))
}

pub(super) async fn action(service: &Arc<Service>, request: Value) -> Result<Value, Fault> {
    let params: ActionParams = serde_json::from_value(request).map_err(Fault::invalid_params)?;
    let Some(row) = service.with(|engine| engine.thread_row(&params.id, &params.key)) else {
        return Err(Fault::new(
            "schedule_error",
            "That Slack thread's chat is no longer kept",
        ));
    };
    let post = params
        .post
        .as_deref()
        .and_then(|post| slack_mirror::post_of(&row, post))
        .cloned();
    let token = bot_token(service, &params.id);
    if token.is_none() && params.op != "set" && params.op != "dismiss" {
        return Err(Fault::new(
            "schedule_error",
            "The Slack app's bot token is not kept on this computer",
        ));
    }
    let token = token.as_deref().unwrap_or_default();
    match params.op.as_str() {
        "set" => {
            let on = params.on == Some(true);
            service.with(|engine| {
                engine.change_thread(&params.id, &params.key, |row| {
                    row.insert("mirror".into(), on.into());
                    // Only a switch shown as external grants permission to post outside the workspace.
                    if on {
                        row.insert(
                            "chosen".into(),
                            (row.get("external") == Some(&Value::Bool(true))).into(),
                        );
                        row.shift_remove("blocked");
                    }
                })
            });
        }
        "retry" => {
            let post = post
                .filter(|post| post.get("state").and_then(Value::as_str) == Some("failed"))
                .ok_or_else(|| Fault::new("schedule_error", "That message did not fail to post"))?;
            let text = post
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let post_id = post
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            service.with(|engine| {
                engine.change_thread(&params.id, &params.key, |row| {
                    row.shift_remove("blocked");
                })
            });
            let message = Outgoing {
                id: &params.id,
                key: &params.key,
                post_id: &post_id,
                text: &text,
                typed_in: None,
            };
            send(service, message, token).await;
        }
        "dismiss" => {
            let post_id = params.post.clone().unwrap_or_default();
            service.with(|engine| {
                engine.change_thread(&params.id, &params.key, |row| {
                    slack_mirror::with_post(row, &post_id, None)
                })
            });
        }
        "delete" => {
            let post = post
                .filter(|post| post.get("state").and_then(Value::as_str) == Some("posted"))
                .ok_or_else(|| Fault::new("schedule_error", "That message is not posted"))?;
            let ts = post.get("ts").and_then(Value::as_str).unwrap_or_default();
            let Some((_, channel, _)) = place_of(&params.key) else {
                return Err(Fault::new(
                    "schedule_error",
                    "That Slack thread's chat is no longer kept",
                ));
            };
            slack_mirror::unpost(token, channel, ts)
                .await
                .map_err(|error| Fault::new("slack_error", error))?;
            let post_id = params.post.clone().unwrap_or_default();
            service.with(|engine| {
                engine.change_thread(&params.id, &params.key, |row| {
                    slack_mirror::with_post(row, &post_id, None)
                })
            });
        }
        _ => return Err(Fault::new("invalid_params", "Unknown mirror action")),
    }
    Ok(service.engine.relock().state())
}

pub(super) fn register(registry: &mut Registry) {
    momo_base::handle!(registry, "schedules.threadChat", |call| async move {
        let (service, now, params): (_, _, ThreadChatParams) = asked(&call)?;
        service.with(|engine| engine.thread_chat(&params.run.run, &params.session, now));
        Reply::json(&())
    });
    registry.add("schedules.mirror", |call| Box::pin(mirror(call)));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_message_goes_out_only_while_its_chat_is_still_the_threads() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("schedules.json");
        let stored = json!({
            "schedules": [{
                "id":"slack-1","name":"slack","prompt":"Answer","cwd":"/work","model":null,"autoApprove":false,
                "enabled":true,"createdAt":"2026-11-01T09:00:00.000Z","wakeSession":"/bot/home.jsonl",
                "frequency":{"kind":"event","event":{"source":"slack","account":"slack-a","from":["U1"]}},
            }],
            "threads": {"slack-1":[
                {"key":"slack-a:C1:5.1","session":"/bot/c1.jsonl","at":"2026-11-01T09:00:00.000Z","chosen":true},
            ]},
        });
        let name = super::super::open_for_test(&file, &stored);
        let service = super::super::service_for_file(&file).unwrap();
        let typed_in = |chat| Outgoing {
            id: "slack-1",
            key: "slack-a:C1:5.1",
            post_id: "post-1",
            text: "hi",
            typed_in: chat,
        };
        assert!(admitted(
            &service,
            &typed_in(Some("/bot/c1.jsonl")),
            false,
            0
        ));
        // Typed while it was the thread's chat, made the bot's home before Slack answered.
        super::super::release_threads(&file, &["/bot/c1.jsonl".to_owned()]);
        assert!(!admitted(
            &service,
            &typed_in(Some("/bot/c1.jsonl")),
            false,
            0
        ));
        let row = service.with(|engine| {
            assert!(engine.thread_of_session("/bot/c1.jsonl").is_none());
            engine.thread_row("slack-1", "slack-a:C1:5.1").unwrap()
        });
        assert_eq!(row["chosen"], true, "the thread keeps its switch");
        super::super::close_for_test(&name);
    }
}
