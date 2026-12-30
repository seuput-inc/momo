//! `momo_bot workers` while a paired computer cannot say which of its sessions agents may see (#1314).

use super::*;

/// What a computer's `stored` answers: its rows, or a refusal with its code.
type Stored = Result<Value, (&'static str, Option<&'static str>)>;

const DESK: &str = "/s/desk-secret.jsonl";
const DESK_HIDDEN: &str = "/s/desk-hidden.jsonl";
const STUDIO: &str = "/s/studio-worker.jsonl";
const STUDIO_HIDDEN: &str = "/s/studio-hidden.jsonl";
const LOCAL: &str = "/s/local-closed.jsonl";
const RAW: &str = "raw-link-detail is offline";

fn row(path: &str, hidden: bool) -> Value {
    json!({ "id": path, "path": path, "hidden": hidden })
}

fn studio() -> Stored {
    Ok(json!([row(STUDIO, false), row(STUDIO_HIDDEN, true)]))
}

fn local() -> Stored {
    Ok(json!([row(LOCAL, false)]))
}

fn offline() -> Stored {
    Err((RAW, Some("remote_offline")))
}

/// Asks Ada's chat for its workers: `(device, session)` in the order of its record, each computer answering `stored`.
async fn workers(
    recorded: &[(Option<&str>, &str)],
    stored: impl Fn(Option<&str>) -> Stored + Send + 'static,
) -> (String, bool) {
    let root = Scratch::new();
    let folder = root.0.join("Ada").to_string_lossy().into_owned();
    let mut world = bot_world(&folder);
    // Paired computers as `momo_sessions` lists them. `ghost` is on a record and no longer paired.
    world["devices"] = json!([
        { "id": "desk", "name": "Desk", "state": "offline" },
        { "id": "studio", "name": "Studio", "state": "online" },
    ]);
    let (port, mut lines) = port_for(world);
    let main = port.clone();
    let others = bots_main(Mails::default(), |_, _| None);
    tokio::spawn(async move {
        while let Ok(Some(line)) = lines.next_line().await {
            let event: Value = serde_json::from_str(&line).unwrap();
            let data = &event["data"];
            let Some(ask) = data["ask"].as_u64() else {
                continue;
            };
            let method = data["method"].as_str().unwrap_or_default();
            let args = &data["args"];
            let said = if method == "stored" {
                assert_eq!(args["forAgents"], true, "{args}");
                stored(args["device"].as_str())
            } else {
                Ok(others(method, args).unwrap())
            };
            match said {
                Ok(value) => crate::ports::apply_answer(&main, ask, Ok(&value.to_string())),
                Err(refusal) => crate::ports::apply_answer(&main, ask, Err(refusal)),
            }
        }
    });
    let control = AgentControl::new(
        port,
        Caps::default(),
        &bot_files(&root),
        Tuning::default(),
        system_clock(),
    )
    .unwrap();
    let bot = control.create_bot("Ada", None, None).unwrap();
    control.observe_bots();
    for (device, session) in recorded {
        let mut tab = control.host.state().tabs[3].clone();
        tab.device = device.map(str::to_owned);
        tab.tab_id = format!("tab-of-{session}");
        tab.session_path = Some((*session).to_owned());
        let seen = super::super::bots::worker_seen(&tab, None, "", None);
        control
            .bots()
            .change(&bot.id, |record| record.workers.push(seen));
    }
    let answer = control
        .run("bot1", "momo_bot", json!({ "action": "workers" }), None)
        .await;
    (answer.text, answer.is_error)
}

fn sessions(rows: &Value) -> Vec<&str> {
    rows.as_array()
        .unwrap()
        .iter()
        .map(|row| row["session"].as_str().unwrap())
        .collect()
}

/// Nothing of a worker nobody could vouch for, nor the refusal's own words.
fn tells_nothing_unverified(text: &str) {
    for private in [DESK, DESK_HIDDEN, STUDIO_HIDDEN, "ghost", RAW, "raw-link"] {
        assert!(!text.contains(private), "{private}: {text}");
    }
}

#[tokio::test]
async fn an_unconfirmed_computer_leaves_the_confirmed_workers_in_a_partial_answer() {
    let (text, error) = workers(
        &[
            (Some("desk"), DESK),
            (Some("desk"), DESK_HIDDEN),
            (Some("studio"), STUDIO),
            (Some("studio"), STUDIO_HIDDEN),
            (None, LOCAL),
        ],
        |device| match device {
            Some("desk") => offline(),
            Some(_) => studio(),
            None => local(),
        },
    )
    .await;
    assert!(!error, "{text}");
    let answer: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(answer["partial"], true);
    assert_eq!(answer.as_object().unwrap().len(), 3, "{text}");
    assert_eq!(sessions(&answer["workers"]), [STUDIO, LOCAL]);
    let notices = answer["notices"].as_array().unwrap();
    assert_eq!(
        notices.len(),
        1,
        "one per computer, never per worker: {text}"
    );
    let notice = notices[0].as_str().unwrap();
    assert!(notice.contains("Desk"), "{notice}");
    assert!(
        notice.contains("Do not assign, reassign, close or clean up"),
        "{notice}"
    );
    // Off, refused and blocked all arrive as `remote_offline`: the answer claims none of them.
    assert!(!notice.contains("is offline"), "{notice}");
    tells_nothing_unverified(&text);
}

#[tokio::test]
async fn a_computer_this_one_does_not_list_is_not_named() {
    let (text, error) = workers(
        &[(Some("ghost"), DESK), (None, LOCAL)],
        |device| match device {
            Some(_) => offline(),
            None => local(),
        },
    )
    .await;
    assert!(!error, "{text}");
    let answer: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(answer["partial"], true);
    assert_eq!(sessions(&answer["workers"]), [LOCAL]);
    assert!(
        answer["notices"][0]
            .as_str()
            .unwrap()
            .contains("A paired computer")
    );
    tells_nothing_unverified(&text);
}

#[tokio::test]
async fn with_no_confirmed_worker_the_listing_still_fails() {
    // Alone, and beside a computer whose only worker is hidden: an empty list would read as "no workers".
    for recorded in [
        &[(Some("desk"), DESK)][..],
        &[(Some("desk"), DESK), (Some("studio"), STUDIO_HIDDEN)][..],
    ] {
        let (text, error) = workers(recorded, |device| match device {
            Some("desk") => offline(),
            _ => studio(),
        })
        .await;
        assert!(error, "{text}");
        assert_eq!(text, format!("momo_bot failed: {RAW}"));
    }
}

#[tokio::test]
async fn a_refusal_or_any_other_failure_still_fails_the_whole_listing() {
    for refusal in [
        ("refused", Some("not_allowed")),
        ("refused", Some("blocked")),
        ("no answer", Some("timeout")),
        ("not ready", Some("sessions_unavailable")),
        // Words are no code.
        ("Desk is offline", None),
        ("[remote_offline] Desk is offline", Some("port_error")),
    ] {
        let (text, error) =
            workers(
                &[(None, LOCAL), (Some("desk"), DESK)],
                move |device| match device {
                    Some(_) => Err(refusal),
                    None => local(),
                },
            )
            .await;
        assert!(error, "{refusal:?}: {text}");
        assert_eq!(text, format!("momo_bot failed: {}", refusal.0));
    }
    // This computer's own list has no link to be down.
    let (text, error) = workers(
        &[(Some("studio"), STUDIO), (None, LOCAL)],
        |device| match device {
            Some(_) => studio(),
            None => offline(),
        },
    )
    .await;
    assert!(error, "{text}");
    // A failure after an unconfirmed computer is not hidden behind the partial answer.
    let (text, error) = workers(
        &[(Some("desk"), DESK), (Some("studio"), STUDIO)],
        |device| match device {
            Some("desk") => offline(),
            _ => Err(("refused", Some("not_allowed"))),
        },
    )
    .await;
    assert!(error, "{text}");
    assert_eq!(text, "momo_bot failed: refused");
}

#[tokio::test]
async fn a_whole_listing_stays_the_plain_array() {
    let (text, error) = workers(
        &[
            (Some("studio"), STUDIO),
            (Some("studio"), STUDIO_HIDDEN),
            (None, LOCAL),
        ],
        |device| match device {
            Some(_) => studio(),
            None => local(),
        },
    )
    .await;
    assert!(!error, "{text}");
    assert_eq!(
        sessions(&serde_json::from_str(&text).unwrap()),
        [STUDIO, LOCAL]
    );
    let (text, error) = workers(&[(Some("studio"), STUDIO_HIDDEN)], |_| studio()).await;
    assert_eq!((text.as_str(), error), ("[]", false));
}
