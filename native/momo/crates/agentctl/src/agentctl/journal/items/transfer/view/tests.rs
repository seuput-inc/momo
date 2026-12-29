use super::super::{Archive, moved, moved_with_roles, owner_history};
use super::transcript;
use crate::agentctl::journal::bots::BotRecord;
use crate::agentctl::journal::items::transfer::{Binding, Snapshot};
use crate::agentctl::journal::items::{ItemQuestion, ItemRecord, Items};
use crate::agentctl::journal::rooms::RoomRecord;
use serde_json::json;
use std::collections::BTreeMap;
use tempfile::tempdir;

fn room() -> RoomRecord {
    RoomRecord {
        id: "group".into(),
        members: ["local", "already-there", "remote-only"]
            .map(String::from)
            .into(),
        ..Default::default()
    }
}

fn mapping() -> BTreeMap<String, String> {
    BTreeMap::from([
        ("local".into(), "replacement".into()),
        ("already-there".into(), "already-there".into()),
        ("remote-only".into(), "remote-only".into()),
    ])
}

#[test]
fn retained_members_on_both_hosts_need_no_copy_or_connection() {
    let room = room();
    let mut mapping = mapping();
    let expected = BTreeMap::from([("local".into(), "replacement".into())]);
    assert_eq!(moved(&room, &mapping).unwrap(), expected);
    mapping.insert("local".into(), "local".into());
    assert!(moved(&room, &mapping).unwrap().is_empty());
    mapping.insert("local".into(), "already-there".into());
    assert!(moved(&room, &mapping).is_err());
    mapping.insert("local".into(), "local".into());
    mapping.remove("remote-only");
    assert!(moved(&room, &mapping).is_err());
    mapping.insert("unlisted".into(), "unlisted".into());
    assert!(moved(&room, &mapping).is_err());
    let mut duplicate = room;
    duplicate.members[2] = "local".into();
    assert!(moved(&duplicate, &mapping).is_err());
}

#[test]
fn only_inert_history_reaches_the_owner_and_rollback_hides_it() {
    let directory = tempdir().unwrap();
    let mut destination = Items::new(None).unwrap();
    let target = BotRecord {
        id: "replacement".into(),
        paused: true,
        ..Default::default()
    };
    let mut item = ItemRecord {
        bot: "local".into(),
        id: "prior".into(),
        number: 1,
        title: "Original".into(),
        session: "private-path".into(),
        status: "needs_you".into(),
        question: Some(ItemQuestion {
            text: "Choose".into(),
            id: 5,
            ..Default::default()
        }),
        ..Default::default()
    };
    let event = item.event("then", "bot", "asked", Some("Choose"));
    event.id = 5;
    event.request = Some("private-request".into());
    let messages = transcript(vec![
        json!({"role":"user","content":"hello"}),
        json!({"role":"assistant","content":[{"type":"text","text":"reply"},{"type":"toolCall","id":"private-call","arguments":{"cmd":"private-command"}}]}),
        json!({"role":"toolResult","content":"private-result"}),
        json!({"role":"custom","customType":"momo.mail","content":"report","details":{"dispatch":"private-dispatch"}}),
        json!({"role":"custom","customType":"momo.mail","display":false,"content":"private-silent"}),
    ]);
    let snapshot: Snapshot = serde_json::from_value(json!({
        "owner":"source-store","boards":{
            "local":{"paused":true, "itemsSeen":2,"lastIssued":1,
                "items":[{"item":item,"assignment":null,"deliveries":{}}],
                "changes":[], "home":"private-path", "roomChats":[], "superseded":{},
                "workers":[], "chats":{"private-path":messages}
            }
        },"requests":{},"notices":[],"questions":[{
            "key":"private-approval", "source":"approval", "session":"private-path",
            "title":"Action", "question":{"text":"Allow?"}, "confirmed":true, "outcome":"answered","at":10
        }]
    })).unwrap();
    let targets = [target];
    let selection = moved(&room(), &mapping()).unwrap();
    let binding =
        Binding::checked("operation", &destination, &targets, &snapshot, &selection).unwrap();
    Archive::stage(
        directory.path(),
        &mut destination,
        &targets,
        &binding,
        snapshot,
    )
    .unwrap();
    let recovered = Archive::recover(directory.path(), &destination, &binding).unwrap();
    let view = owner_history(&recovered).unwrap();
    assert_eq!(view["boards"].as_array().unwrap().len(), 1);
    let board = &view["boards"][0];
    assert_eq!(board["targetBot"], "replacement");
    assert_eq!(board["paused"], true);
    assert_eq!(board["items"][0]["handoff"], "paused");
    assert_eq!(board["items"][0]["question"], "Choose");
    let chat = &board["chats"][0];
    assert_eq!(chat["kind"], "home");
    assert_eq!(chat["messages"].as_array().unwrap().len(), 3);
    assert_eq!(chat["messages"][1]["text"], "reply");
    assert_eq!(view["questions"][0]["confirmed"], true);
    assert!(!view.to_string().contains("private-"));
    assert!(destination.get("prior").is_none());
    Archive::rollback(directory.path(), &mut destination, &binding).unwrap();
    let recovered = Archive::recover(directory.path(), &destination, &binding).unwrap();
    assert!(owner_history(&recovered).is_err());
}

#[test]
fn transcript_omits_private_content_before_transport() {
    let rows = transcript(vec![
        json!({"role":"assistant","content":"Enter a password"}),
        json!({"role":"custom","customType":"momo.mail","content":"update"}),
        json!({"role":"user","content":"private-reply"}),
        json!({"role":"user","hidden":true,"content":"private-line"}),
        json!({"role":"user","attribution":"continuation","content":"private-context"}),
        json!({"role":"assistant","content":"password=private-value"}),
        json!({"role":"toolResult","content":"private-tool"}),
    ]);
    assert_eq!(rows.len(), 4);
    assert_eq!(rows[2].text, crate::redact::REDACTED_SECRET);
    assert!(!json!(rows).to_string().contains("private-"));
}

#[test]
fn roles_require_two_distinct_retained_members_and_one_source_per_target() {
    let room = room();
    let identity = room
        .members
        .iter()
        .map(|id| (id.clone(), id.clone()))
        .collect();
    let role = BTreeMap::from([("local".to_owned(), "already-there".to_owned())]);
    assert_eq!(moved_with_roles(&room, &identity, &role).unwrap(), role);
    assert!(moved_with_roles(&room, &mapping(), &role).is_err());
    assert_eq!(
        moved_with_roles(&room, &mapping(), &BTreeMap::new()).unwrap(),
        moved(&room, &mapping()).unwrap()
    );
    for (source, target) in [
        ("local", "local"),
        ("local", "unknown"),
        ("unknown", "local"),
        ("remote-only", "already-there"),
        ("already-there", "remote-only"),
        ("already-there", "local"),
    ] {
        let mut invalid = role.clone();
        invalid.insert(source.into(), target.into());
        assert!(moved_with_roles(&room, &identity, &invalid).is_err());
    }
}
