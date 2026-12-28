//! What the question inbox's history keeps of a request a tab held (`agentctl/journal/items/questions.rs`): made as the
//! request leaves `request_owners`, whoever answered or withdrew it. Only what the owner's inbox listed: a question of
//! this computer's own tab (a paired host's is that host's), never a sign-in's own traffic, nor one the bot that asked
//! for the work holds.

use momo_base::control::js::string_of_value;
use momo_base::web_peek::decode_entities;
use serde_json::Value;

use super::routes::ESCALATED_PREFIX;
use super::state::{Ctx, Held, Pool, Routed};
use crate::agentctl::journal::items::{
    ItemDecision, ItemQuestion, QuestionEntry, names_secret, picked_only,
};

/// The answer of a tool approval that refuses it, as stock offers it last.
const APPROVE_DENY: &str = "Deny";

fn words(value: &Value) -> String {
    value.as_str().unwrap_or_default().trim().to_owned()
}

/// The labels of the choices a question offers, each a string or an object with its `label`.
fn labels(options: &Value) -> Vec<String> {
    options
        .as_array()
        .into_iter()
        .flatten()
        .map(|option| {
            words(if option.is_string() {
                option
            } else {
                &option["label"]
            })
        })
        .filter(|label| !label.is_empty())
        .collect()
}

/// The questions of an `ask`, none for any other request.
fn questions(held: &Held) -> &[Value] {
    held.request["questions"]
        .as_array()
        .map_or(&[], Vec::as_slice)
}

/// The request's own words and choices. An approval keeps the headline other devices see, never its whole command.
fn question_of(held: &Held) -> ItemQuestion {
    let request = &held.request;
    let asked = |question: &Value| {
        let text = words(&question["question"]);
        if text.is_empty() {
            words(&question["header"])
        } else {
            text
        }
    };
    let recommended = |question: &Value| {
        question["recommended"]
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
    };
    let mut question = ItemQuestion::default();
    match request["method"].as_str() {
        Some("ask") => {
            let list = questions(held);
            if let [one] = list
                && one["multi"] != true
            {
                question.text = asked(one);
                question.options = labels(&one["options"]);
                question.recommended = recommended(one);
            } else {
                question.decisions = list
                    .iter()
                    .map(|one| ItemDecision {
                        question: asked(one),
                        options: labels(&one["options"]),
                        recommended: recommended(one),
                        multi: one["multi"] == true,
                        images: Vec::new(),
                    })
                    .collect();
            }
        }
        Some("select") => {
            question.text = if held.kinds.approval {
                held.label.clone()
            } else {
                words(&request["title"])
            };
            // An approval's answers name the folder or command they cover.
            if !held.kinds.approval {
                question.options = labels(&request["options"]);
            }
        }
        Some("confirm") => {
            question.text = [words(&request["title"]), words(&request["message"])]
                .into_iter()
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join("\n");
        }
        Some("input" | "editor") => question.text = words(&request["title"]),
        _ => question.text.clone_from(&held.label),
    }
    question
}

/// A form's values, a line each. An A2UI surface sends its action as one JSON text, whose `context` holds them.
fn form_words(data: &Value) -> String {
    let action = data["a2ui_answer"]
        .as_str()
        .and_then(|text| serde_json::from_str::<Value>(text).ok());
    let fields = action.as_ref().map_or(data, |action| &action["context"]);
    let shown = |value: &Value| match value {
        Value::String(text) => text.trim().to_owned(),
        Value::Array(list) => list
            .iter()
            .map(|one| one.as_str().map_or_else(|| one.to_string(), str::to_owned))
            .collect::<Vec<_>>()
            .join(", "),
        Value::Null | Value::Object(_) => String::new(),
        other => other.to_string(),
    };
    let lines: Vec<String> = fields
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(name, _)| !names_secret(name))
        .filter_map(|(name, value)| {
            let value = shown(value);
            (!value.is_empty()).then(|| format!("{name}: {value}"))
        })
        .collect();
    if lines.is_empty() {
        action.map_or_else(String::new, |action| words(&action["name"]))
    } else {
        lines.join("\n")
    }
}

/// `html` without its tags, `gap` where each stood.
fn without_tags(html: &str, gap: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut tag = false;
    for c in html.chars() {
        match c {
            '<' => {
                tag = true;
                out.push_str(gap);
            }
            '>' if tag => tag = false,
            _ if !tag => out.push(c),
            _ => {}
        }
    }
    out
}

/// Whether a form asks for a secret, by its headline or anywhere in its HTML: the text a person reads, whole or split
/// by tags, and the attributes (`type`, `placeholder`, `aria-label`). A field's own name often says nothing (`value`).
fn form_asks_secret(held: &Held) -> bool {
    let html = held.request["html"].as_str().unwrap_or_default();
    names_secret(&held.label)
        || [
            html.to_owned(),
            without_tags(html, " "),
            without_tags(html, ""),
        ]
        .iter()
        .any(|text| names_secret(&decode_entities(text)))
}

/// What a form's answer says of itself, or nothing where it holds nothing to show or the form asks for a secret.
fn form_answer(data: &Value, held: &Held) -> Option<String> {
    Some(form_words(data)).filter(|said| !said.is_empty() && !form_asks_secret(held))
}

/// `form_answer` for the sessions told how the question closed. An A2UI surface's words are not in its marker form, so
/// what it asked for is unknown here and its answer is not repeated.
pub(super) fn form_choice(data: &Value, held: &Held) -> Option<String> {
    data.get("a2ui_answer")
        .is_none()
        .then(|| form_answer(data, held))
        .flatten()
}

/// Whether any of `asked`'s own `fields`, all shown beside the answer, asks for a secret.
fn names_secret_in(asked: &Value, fields: &[&str]) -> bool {
    fields
        .iter()
        .any(|field| asked[field].as_str().is_some_and(names_secret))
}

/// Whether an offered choice, by its label or its description, asks for a secret: it may say what to type beside it.
fn offers_secret(options: &Value) -> bool {
    labels(options).iter().any(|label| names_secret(label))
        || options
            .as_array()
            .into_iter()
            .flatten()
            .any(|option| names_secret_in(option, &["description"]))
}

fn question_asks_secret(question: &Value) -> bool {
    names_secret_in(question, &["question", "header", "context"])
        || offers_secret(&question["options"])
}

/// Whether the request asks for a secret anywhere, whatever its kind.
pub(super) fn asks_secret(held: &Held) -> bool {
    form_asks_secret(held)
        || names_secret_in(&held.request, &["title", "placeholder", "prefill"])
        || offers_secret(&held.request["options"])
        || offers_secret(&held.request["optionDetails"])
        || questions(held).iter().any(question_asks_secret)
}

/// What may be repeated of the `value` given to an `input`, `editor` or `select`: at a question for a secret only the
/// choices it offered, never what was typed.
pub(super) fn value_words(value: &str, held: &Held) -> String {
    if asks_secret(held) {
        picked_only(&labels(&held.request["options"]), value)
    } else {
        value.to_owned()
    }
}

/// What may be repeated of `given`, one answer of an `ask`: its picks, then what was typed. Where its question asks for
/// a secret only the picks that question offered stay. An answer that names no question of the request is judged by all
/// of them.
pub(super) fn given_words(given: &Value, held: &Held) -> Vec<String> {
    let asked: Vec<&Value> = questions(held)
        .iter()
        .filter(|question| question["id"] == given["id"])
        .collect();
    let secret = if asked.is_empty() {
        asks_secret(held)
    } else {
        asked.iter().any(|question| question_asks_secret(question))
    };
    let picks = given["selectedOptions"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|pick| string_of_value(pick).trim().to_owned());
    if secret {
        let offered: Vec<String> = asked
            .iter()
            .flat_map(|question| labels(&question["options"]))
            .collect();
        picks.filter(|pick| offered.contains(pick)).collect()
    } else {
        picks
            .chain([words(&given["customInput"])])
            .filter(|said| !said.is_empty())
            .collect()
    }
}

/// How `frame` answered `held`, into `entry`. What was typed at a question for a secret is never kept, only the choices
/// it offered.
fn answer(entry: &mut QuestionEntry, held: &Held, frame: &Value) {
    if frame["cancelled"] == true {
        let outcome = if frame["timedOut"] == true {
            "expired"
        } else {
            "canceled"
        };
        entry.outcome = outcome.to_owned();
        return;
    }
    if let Some(value) = frame["value"].as_str() {
        if held.kinds.approval {
            entry.confirmed = Some(value != APPROVE_DENY);
            return;
        }
        entry.answer = Some(value_words(value, held)).filter(|said| !said.is_empty());
    } else if let Some(confirmed) = frame["confirmed"].as_bool() {
        entry.confirmed = Some(confirmed);
    } else if let Some(answers) = frame["answers"].as_array() {
        let each: Vec<String> = questions(held)
            .iter()
            .map(|question| {
                answers
                    .iter()
                    .find(|given| given["id"] == question["id"])
                    .map_or_else(String::new, |given| given_words(given, held).join(", "))
            })
            .collect();
        let said = each
            .iter()
            .filter(|part| !part.is_empty())
            .cloned()
            .collect::<Vec<_>>()
            .join(" · ");
        entry.answer = Some(said).filter(|said| !said.is_empty());
        if each.len() > 1 {
            entry.answers = each;
        }
    } else if frame["data"].is_object() {
        entry.answer = form_answer(&frame["data"], held);
    }
}

/// The actor of an answer another session's agent gave.
pub(super) const AGENT: &str = "agent";

/// Who answers in a person's place (`momo_session_answer`): a bot by its id, or another session's agent.
pub(super) fn agent_actor(bot: Option<&str>) -> String {
    bot.map_or_else(|| AGENT.to_owned(), |bot| format!("bot:{bot}"))
}

/// The answer `actor` gives on a paired computer: that host keeps the question's row, so it is told when no person
/// answered. An older host ignores the field.
pub(super) fn for_host(mut frame: Value, actor: &str) -> Value {
    if actor == AGENT || actor.starts_with("bot:") {
        frame["answeredBy"] = AGENT.into();
    }
    frame
}

/// Takes what `for_host` added off a paired computer's answer, before the session sees it.
pub(super) fn from_device(frame: &mut Value) -> &'static str {
    let by = frame
        .as_object_mut()
        .and_then(|frame| frame.remove("answeredBy"));
    if by.is_some_and(|by| by == AGENT) {
        AGENT
    } else {
        "unknown"
    }
}

/// The history row of the open request `id` as it ends: answered by `frame`, or withdrawn (`None`).
pub(super) fn entry_of(
    pool: &Pool,
    id: &str,
    frame: Option<&Value>,
    actor: &str,
    now: i64,
) -> Option<QuestionEntry> {
    let key = id.to_owned();
    let owner = pool.by_seq(*pool.request_owners.get(&key)?)?;
    let held = pool.request_bodies.get(&key)?;
    if !held.kinds.blocking
        || held.request["method"] == "open_url"
        || pool.sign_in_requests.contains(id)
        || owner.device.is_some()
        || owner.hosted_view
    {
        return None;
    }
    // Listed under the chat that showed it, as the summaries do.
    let (chat, shown) = match pool.routed.get(id) {
        None => (owner, key),
        Some(Routed::Escalated(chat)) => (pool.entry(chat)?, format!("{ESCALATED_PREFIX}{id}")),
        Some(Routed::Deciding | Routed::Bot) => return None,
    };
    let source = if held.kinds.approval {
        "approval"
    } else {
        "ask"
    };
    let title = [&chat.title, &chat.auto_title]
        .into_iter()
        .find_map(|title| title.clone().flatten().filter(|title| !title.is_empty()));
    let session = chat
        .session_file
        .clone()
        .or_else(|| chat.provisional_file.clone());
    let mut entry = QuestionEntry {
        key: format!(
            "{source}:{}:{shown}:{}",
            session.as_deref().unwrap_or(&chat.tab_id),
            held.asked_at
        ),
        source: source.to_owned(),
        session,
        cwd: chat.cwd.clone(),
        backend: chat.backend,
        title: title.unwrap_or_default(),
        question: question_of(held),
        outcome: "canceled".to_owned(),
        asked_at: Some(held.asked_at),
        at: now,
        ..Default::default()
    };
    match frame {
        Some(frame) => {
            let bot = actor.strip_prefix("bot:");
            entry.outcome = if bot.is_some() || actor == AGENT {
                "self_decided"
            } else {
                "answered"
            }
            .to_owned();
            entry.decided_by = bot.map(str::to_owned);
            answer(&mut entry, held, frame);
        }
        None => {
            if let Some(limit) = held.request["timeout"].as_i64().filter(|limit| *limit > 0)
                && now >= held.asked_at.saturating_add(limit)
            {
                entry.outcome = "expired".to_owned();
            }
        }
    }
    Some(entry)
}

/// Writes `entries` off the hub's thread.
fn save(entries: Vec<QuestionEntry>) -> Option<tokio::task::JoinHandle<()>> {
    if entries.is_empty() {
        return None;
    }
    let control = crate::agentctl::service::instance(super::desktop_control::PORT).ok()?;
    Some(tokio::task::spawn_blocking(move || {
        for entry in entries {
            control.record_question(entry);
        }
    }))
}

impl Ctx {
    /// The open request `id` ends now. Call it while the pool still holds the request.
    pub(super) fn log_question(&self, pool: &Pool, id: &str, frame: Option<&Value>, actor: &str) {
        if self.out.id() == super::DESKTOP {
            let now = momo_base::clock::now_ms() as i64;
            save(entry_of(pool, id, frame, actor, now).into_iter().collect());
        }
    }

    /// Every request the tab still held ends unanswered with it.
    pub(super) fn log_questions_of(
        &self,
        pool: &Pool,
        seq: u64,
    ) -> Option<tokio::task::JoinHandle<()>> {
        if self.out.id() != super::DESKTOP {
            return None;
        }
        let now = momo_base::clock::now_ms() as i64;
        let entries = pool
            .request_owners
            .iter()
            .filter(|(_, owner)| **owner == seq)
            .filter_map(|(id, _)| entry_of(pool, id, None, "", now))
            .collect();
        save(entries)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::desktop_resume::test_desktop;
    use super::super::state::Kinds;
    use super::*;

    /// The tab's request `q1`, open since `asked` and named `label` for other devices.
    fn hold(ctx: &Ctx, request: &Value, approval: bool, label: &str) {
        ctx.with(|pool| {
            let kinds = Kinds {
                blocking: true,
                approval,
                ..Kinds::default()
            };
            Ctx::hold_request(pool, 1, request, kinds, &json!(label), None);
            let id = request["id"].as_str().unwrap().to_owned();
            pool.request_bodies.get_mut(&id).unwrap().asked_at = 1_000;
        });
    }

    fn entry(ctx: &Ctx, frame: Option<&Value>, actor: &str) -> Option<QuestionEntry> {
        ctx.with(|pool| entry_of(pool, "q1", frame, actor, 5_000))
    }

    #[tokio::test]
    async fn a_sessions_answered_question_keeps_its_words_choices_and_answer() {
        let (_profile, ctx) = test_desktop();
        ctx.with(|pool| {
            let tab = pool.entry_mut("held").unwrap();
            tab.session_file = Some("/s/a.jsonl".into());
            tab.title = Some(Some("Release notes".into()));
        });
        let one = json!({"id":"q1","method":"ask","questions":[
            {"id":"a","header":"Ship","question":"Ship it?","recommended":0,
             "options":[{"label":"Yes"},{"label":"No"}]}]});
        hold(&ctx, &one, false, "Ship");
        let frame = json!({"id":"q1","answers":[{"id":"a","selectedOptions":["Yes"],"customInput":"today"}]});
        let row = entry(&ctx, Some(&frame), "owner").unwrap();
        assert_eq!(row.key, "ask:/s/a.jsonl:q1:1000");
        assert_eq!(
            (row.title.as_str(), row.outcome.as_str()),
            ("Release notes", "answered")
        );
        assert_eq!(row.question.text, "Ship it?");
        assert_eq!(row.question.options, ["Yes", "No"]);
        assert_eq!(row.question.recommended, Some(0));
        assert_eq!(row.answer.as_deref(), Some("Yes, today"));
        assert!(row.answers.is_empty());
        assert_eq!((row.asked_at, row.at), (Some(1_000), 5_000));
        // An agent that answered in the owner's place decided it itself, a bot by name.
        assert_eq!(row.decided_by, None);
        for (bot, decided_by) in [(Some("ada"), Some("ada")), (None, None)] {
            let row = entry(&ctx, Some(&frame), &agent_actor(bot)).unwrap();
            assert_eq!(row.outcome, "self_decided");
            assert_eq!(row.decided_by.as_deref(), decided_by);
        }

        let several = json!({"id":"q1","method":"ask","questions":[
            {"id":"a","question":"Where?","options":["Here","There"]},
            {"id":"b","question":"Which?","multi":true,"options":["One","Two"]}]});
        hold(&ctx, &several, false, "Where");
        let frame = json!({"id":"q1","answers":[{"id":"b","selectedOptions":["One","Two"]}]});
        let row = entry(&ctx, Some(&frame), "owner").unwrap();
        assert_eq!(row.answers, ["", "One, Two"]);
        assert_eq!(row.answer.as_deref(), Some("One, Two"));
        assert!(row.question.decisions[1].multi);
    }

    #[test]
    fn a_paired_computer_learns_that_an_agent_answered_and_the_session_does_not() {
        let frame = json!({"type":"extension_ui_response","id":"q1","value":"Yes"});
        for actor in ["agent", "bot:ada"] {
            let mut sent = for_host(frame.clone(), actor);
            assert_ne!(sent, frame);
            assert_eq!(from_device(&mut sent), AGENT);
            assert_eq!(sent, frame);
        }
        let mut sent = for_host(frame.clone(), "person");
        assert_eq!(sent, frame);
        assert_eq!(from_device(&mut sent), "unknown");
    }

    #[tokio::test]
    async fn an_approval_keeps_its_headline_and_a_secret_its_silence() {
        let (_profile, ctx) = test_desktop();
        let approval = json!({"id":"q1","method":"select","title":"Run?\nrm -rf /private/folder",
            "options":["Approve","Deny"]});
        hold(&ctx, &approval, true, "Run a command");
        let row = entry(&ctx, Some(&json!({"id":"q1","value":"Approve"})), "owner").unwrap();
        assert_eq!(row.source, "approval");
        assert_eq!(row.question.text, "Run a command");
        assert_eq!((row.answer, row.confirmed), (None, Some(true)));
        assert!(row.question.options.is_empty());
        let row = entry(&ctx, Some(&json!({"id":"q1","value":"Deny"})), "owner").unwrap();
        assert_eq!(row.confirmed, Some(false));

        hold(
            &ctx,
            &json!({"id":"q1","method":"input","title":"API key for the feed"}),
            false,
            "",
        );
        let row = entry(&ctx, Some(&json!({"id":"q1","value":"k-12345"})), "owner").unwrap();
        assert_eq!((row.outcome.as_str(), row.answer), ("answered", None));

        hold(&ctx, &json!({"id":"q1","method":"form"}), false, "Sign up");
        let frame = json!({"id":"q1","data":{"name":"Sam","password":"hunter2"}});
        assert_eq!(
            entry(&ctx, Some(&frame), "owner")
                .unwrap()
                .answer
                .as_deref(),
            Some("name: Sam")
        );

        hold(
            &ctx,
            &json!({"id":"q1","method":"confirm","title":"Delete?","message":"3 files"}),
            false,
            "",
        );
        let row = entry(&ctx, Some(&json!({"id":"q1","confirmed":false})), "owner").unwrap();
        assert_eq!(
            (row.question.text.as_str(), row.confirmed),
            ("Delete?\n3 files", Some(false))
        );
    }

    #[tokio::test]
    async fn what_a_person_typed_at_a_question_for_a_secret_is_never_kept() {
        let (_profile, ctx) = test_desktop();
        let one = |question: Value| json!({"id":"q1","method":"ask","questions":[question]});
        let typed = |picks: Value| {
            json!({"id":"q1","answers":[
                {"id":"a","selectedOptions":picks,"customInput":"blue horse"}]})
        };
        for question in [
            json!({"id":"a","question":"What is the password?","options":["Skip"]}),
            json!({"id":"a","header":"API key","question":"Paste it here","options":["Skip"]}),
            json!({"id":"a","question":"배포 토큰을 알려 주세요","options":["Skip"]}),
            json!({"id":"a","header":"verification_code","question":"Paste it here","options":["Skip"]}),
            json!({"id":"a","header":"private_key","question":"Paste it here","options":["Skip"]}),
            json!({"id":"a","header":"access_key","question":"Paste it here","options":["Skip"]}),
            json!({"id":"a","question":"What is verification_code?","options":["Skip"]}),
            json!({"id":"a","question":"What is private_key?","options":["Skip"]}),
            json!({"id":"a","question":"What is access_key?","options":["Skip"]}),
        ] {
            hold(&ctx, &one(question), false, "");
            let row = entry(&ctx, Some(&typed(json!([]))), "owner").unwrap();
            assert_eq!((row.outcome.as_str(), row.answer), ("answered", None));
            // Its choices are the question's own words; anything else said to be one is typed text.
            let row = entry(&ctx, Some(&typed(json!(["Skip", "red cow"]))), "agent").unwrap();
            assert_eq!(row.answer.as_deref(), Some("Skip"));
        }

        // Beside another question only the secret one's words go.
        let two = json!({"id":"q1","method":"ask","questions":[
            {"id":"a","question":"Which token?","options":["Old","New"]},
            {"id":"b","question":"When?","options":["Now"]}]});
        hold(&ctx, &two, false, "");
        let frame = json!({"id":"q1","answers":[
            {"id":"a","selectedOptions":["New"],"customInput":"blue horse"},
            {"id":"b","selectedOptions":["Now"],"customInput":"after lunch"}]});
        let row = entry(&ctx, Some(&frame), "owner").unwrap();
        assert_eq!(row.answers, ["New", "Now, after lunch"]);
        assert_eq!(row.answer.as_deref(), Some("New · Now, after lunch"));

        let value = json!({"id":"q1","value":"blue horse"});
        for method in ["input", "editor", "select"] {
            let asked =
                json!({"id":"q1","method":method,"title":"Private key?","options":["Skip"]});
            hold(&ctx, &asked, false, "");
            assert_eq!(entry(&ctx, Some(&value), "owner").unwrap().answer, None);
        }
        // Only the field's own words may say it, or what stands above the question.
        for asked in [
            json!({"id":"q1","method":"input","title":"Value","placeholder":"Your password"}),
            json!({"id":"q1","method":"editor","title":"Fill it in","prefill":"API key: "}),
        ] {
            hold(&ctx, &asked, false, "");
            assert_eq!(entry(&ctx, Some(&value), "owner").unwrap().answer, None);
        }
        // Or a choice it offers, which is itself kept.
        let offers = one(json!({"id":"a","question":"어떻게 진행할까요?","options":[
            {"label":"계속","description":"직접 입력란에 인증 코드를 입력하세요"},{"label":"건너뛰기"}]}));
        hold(&ctx, &offers, false, "");
        let row = entry(&ctx, Some(&typed(json!([]))), "owner").unwrap();
        assert_eq!((row.outcome.as_str(), row.answer), ("answered", None));
        let row = entry(&ctx, Some(&typed(json!(["건너뛰기"]))), "owner").unwrap();
        assert_eq!(row.answer.as_deref(), Some("건너뛰기"));
        let asked =
            one(json!({"id":"a","context":"인증 코드","question":"Value","options":["Skip"]}));
        hold(&ctx, &asked, false, "");
        let row = entry(&ctx, Some(&typed(json!(["Skip"]))), "owner").unwrap();
        assert_eq!(row.answer.as_deref(), Some("Skip"));
        hold(
            &ctx,
            &json!({"id":"q1","method":"form"}),
            false,
            "Sign-in password",
        );
        let frame = json!({"id":"q1","data":{"value":"blue horse"}});
        assert_eq!(entry(&ctx, Some(&frame), "owner").unwrap().answer, None);
        // The form may say it only in its own text.
        let mut form = json!({"id":"q1","method":"form",
            "html":"<form><p>인증 코드</p><input name=\"value\"></form>"});
        hold(&ctx, &form, false, "");
        assert_eq!(entry(&ctx, Some(&frame), "owner").unwrap().answer, None);
        form["html"] = json!("<form><p>Name the horse</p><input name=\"value\"></form>");
        hold(&ctx, &form, false, "");
        assert_eq!(
            entry(&ctx, Some(&frame), "owner")
                .unwrap()
                .answer
                .as_deref(),
            Some("value: blue horse")
        );
    }

    #[tokio::test]
    async fn a_question_that_ends_unanswered_says_whether_it_ran_out_of_time() {
        let (_profile, ctx) = test_desktop();
        let outcome = |frame: Option<&Value>| entry(&ctx, frame, "").unwrap().outcome;
        hold(
            &ctx,
            &json!({"id":"q1","method":"input","title":"Name?"}),
            false,
            "",
        );
        assert_eq!(outcome(None), "canceled");
        assert_eq!(outcome(Some(&json!({"cancelled":true}))), "canceled");
        assert_eq!(
            outcome(Some(&json!({"cancelled":true,"timedOut":true}))),
            "expired"
        );
        hold(
            &ctx,
            &json!({"id":"q1","method":"input","title":"Name?","timeout":4_000}),
            false,
            "",
        );
        assert_eq!(outcome(None), "expired");
    }

    #[tokio::test]
    async fn only_what_the_owners_inbox_listed_here_is_kept() {
        let (_profile, ctx) = test_desktop();
        let ask = json!({"id":"q1","method":"input","title":"Name?"});
        hold(&ctx, &ask, false, "");
        assert!(entry(&ctx, None, "").is_some());
        // The bot that asked for the work holds it, not the owner.
        ctx.with(|pool| pool.routed.insert("q1".into(), Routed::Bot));
        assert!(entry(&ctx, None, "").is_none());
        // It handed the question up: the bot's own chat showed it.
        ctx.with(|pool| {
            pool.routed
                .insert("q1".into(), Routed::Escalated("held".into()))
        });
        assert!(
            entry(&ctx, None, "")
                .unwrap()
                .key
                .contains(ESCALATED_PREFIX)
        );
        ctx.with(|pool| pool.routed.remove("q1"));
        // A sign-in's own traffic, a link to open, and a paired computer's tab.
        ctx.with(|pool| pool.sign_in_requests.insert("q1".into()));
        assert!(entry(&ctx, None, "").is_none());
        ctx.with(|pool| pool.sign_in_requests.remove("q1"));
        hold(&ctx, &json!({"id":"q1","method":"open_url"}), false, "");
        assert!(entry(&ctx, None, "").is_none());
        hold(&ctx, &ask, false, "");
        ctx.with(|pool| pool.entry_mut("held").unwrap().device = Some("peer".into()));
        assert!(entry(&ctx, None, "").is_none());
    }

    #[tokio::test]
    async fn an_answer_and_a_closed_tab_reach_the_store_once_each() {
        use crate::agentctl::service;
        let _lock = crate::ipc::TEST_LOCK.lock().await;
        let (dir, ctx) = test_desktop();
        let (events, _tx, _rx) = crate::server::Events::capture();
        let control =
            super::super::selection::tests::bot_control(&events, 98_231, dir.path(), "/s/h.jsonl");
        service::test_register(super::super::desktop_control::PORT, control.clone());
        let rows = || {
            control
                .items()
                .question_history(None, |_| false, |_| true)
                .unwrap()
                .0
        };
        let settled = async |count: usize| {
            for _ in 0..400 {
                if rows().len() >= count {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
            rows()
        };
        hold(
            &ctx,
            &json!({"id":"q1","method":"input","title":"Name?"}),
            false,
            "",
        );
        let frame = json!({"id":"q1","value":"Momo"});
        assert!(ctx.take_answer(1, "q1", &frame, "owner"));
        assert!(!ctx.take_answer(1, "q1", &frame, "owner"));
        assert_eq!(settled(1).await[0].answer.as_deref(), Some("Momo"));

        hold(
            &ctx,
            &json!({"id":"q2","method":"input","title":"Still there?"}),
            false,
            "",
        );
        let saved = ctx.with(|pool| ctx.log_questions_of(pool, 1)).unwrap();
        saved.await.unwrap();
        let kept = rows();
        service::test_unregister(super::super::desktop_control::PORT);
        assert_eq!(kept.len(), 2);
        assert_eq!(kept[0].outcome, "canceled");
    }

    #[tokio::test]
    async fn a_closed_tabs_open_question_is_kept_under_its_session() {
        use crate::agentctl::service;
        let _lock = crate::ipc::TEST_LOCK.lock().await;
        let (dir, ctx) = test_desktop();
        let (events, _tx, _rx) = crate::server::Events::capture();
        let control =
            super::super::selection::tests::bot_control(&events, 98_232, dir.path(), "/s/h.jsonl");
        service::test_register(super::super::desktop_control::PORT, control.clone());
        ctx.register_session_file("held", "/s/closed.jsonl")
            .await
            .unwrap();
        hold(
            &ctx,
            &json!({"id":"q1","method":"input","title":"Name?"}),
            false,
            "",
        );
        // This test has no lane to stop; the tab is gone and its question over either way.
        let _ = ctx.release("held").await;
        let mut rows = Vec::new();
        for _ in 0..400 {
            rows = control
                .items()
                .question_history(None, |_| false, |_| true)
                .unwrap()
                .0;
            if !rows.is_empty() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        service::test_unregister(super::super::desktop_control::PORT);
        assert!(ctx.with(|pool| pool.request_owners.get(&"q1".to_owned()).is_none()));
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].outcome, "canceled");
        assert_eq!(rows[0].session.as_deref(), Some("/s/closed.jsonl"));
        assert_eq!(rows[0].key, "ask:/s/closed.jsonl:q1:1000");
    }
}
