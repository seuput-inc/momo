//! A folder in a message or a report: the pool hands it over first, and only a folder that is whole there is named.
use super::super::AgentControl;
use super::super::host::Caps;
use super::super::tests::{Asked, asked_with, message_state as state, message_tab as tab};
use super::tests::{commands, files_in, omp, rig, temp};
use crate::agentctl::journal::system_clock;
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

const COPY: &str = "/there/received-attachments/k/payload/docs";
const NOTE: &str = "Left out of the folder:\n- docs/.env (may hold a secret)";

fn copied() -> Value {
    json!({"ok":true,"copied":true,"id":"t1","bytes":12,"leftOut":"1 possible secret","note":NOTE,
        "folders":[{"name":"docs","path":COPY,"sha256":"d".repeat(64)}]})
}

/// The caller's omp says that `docs` is no file. `folders` is the pool's answer.
fn main(folders: impl Fn() -> Value + Send + 'static) -> impl Fn(&str, &Value) -> Reply {
    move |method, args| match method {
        "command"
            if args["command"]["type"] == "agent_control_attachment"
                && args["command"]["path"] == "docs" =>
        {
            Ok(json!({"success":false,"error":"/w/docs is not a file"}))
        }
        "folderCheck" => Ok(json!({"ok":true})),
        "folders" => Ok(folders()),
        _ => omp(method, args),
    }
}

type Reply = Result<Value, String>;

fn open(
    id: u64,
    dir: &std::path::Path,
    reply: impl Fn(&str, &Value) -> Reply + Send + 'static,
) -> (AgentControl, Asked) {
    let caps = Caps {
        sent_marks: true,
        ..Caps::default()
    };
    let tabs = state(vec![tab("a"), tab("b")]);
    rig(id, tabs, caps, &files_in(dir), reply)
}

fn send(message: &str) -> Value {
    json!({"session":"b","message":message,"attachments":[{"path":"docs"},{"image":1}]})
}

#[tokio::test]
async fn a_message_names_the_receivers_copy_and_only_the_sender_reads_what_stayed() {
    let dir = temp("folder-send");
    let journaled = Arc::new(AtomicBool::new(false));
    let arrived = journaled.clone();
    let reply = main(copied);
    let (control, asked) = open(9_460, dir.path(), move |method, args| {
        if method == "sentMarks" && arrived.load(Ordering::Relaxed) {
            return Ok(json!({"instance":"omp-1","journaled":args["marks"]}));
        }
        reply(method, args)
    });
    let sent = control
        .run("a", "momo_session_send", send("look"), None)
        .await;
    assert!(!sent.is_error, "{}", sent.text);
    let summary = format!("attached: 2 (1 image inline, 1 folder at {COPY}).\n{NOTE}");
    assert!(sent.text.ends_with(&summary), "{}", sent.text);
    let asks = asked_with(&asked, "folders");
    assert_eq!(asks.len(), 1);
    assert_eq!(asks[0]["callerTabId"], "a");
    assert_eq!(asks[0]["callerExpected"]["sessionPath"], "/s/a_1.jsonl");
    assert_eq!(asks[0]["tabId"], "b");
    assert_eq!(asks[0]["expected"]["sessionPath"], "/s/b_1.jsonl");
    assert_eq!(asks[0]["paths"], json!(["docs"]));
    let prompts = commands(&asked, "prompt");
    assert_eq!(prompts.len(), 1);
    let text = prompts[0]["message"].as_str().unwrap();
    let lines = format!("look\n\nAttached: {COPY}\nLeft out by the sender: 1 possible secret");
    assert!(text.contains(&lines), "{text}");
    assert!(!text.contains(".env"), "{text}");
    assert_eq!(prompts[0]["images"].as_array().unwrap().len(), 1);
    let kept = std::fs::read_to_string(dir.path().join("send-outbox.json")).unwrap();
    assert!(!kept.contains(".env"), "{kept}");
    let kept: Value = serde_json::from_str(&kept).unwrap();
    let file = &kept[0]["attachments"]["files"][0];
    assert_eq!(file["path"], COPY);
    assert_eq!(
        file["folder"],
        json!({"copied":true,"leftOut":"1 possible secret"})
    );

    // The caller lost the answer and calls again: first while the message is on its way, then after it arrived.
    for there in [false, true] {
        journaled.store(there, Ordering::Relaxed);
        if there {
            control.redeliver_sends().await.unwrap();
        }
        let again = control
            .run("a", "momo_session_send", send("look"), None)
            .await;
        assert!(!again.is_error, "{}", again.text);
        assert!(again.text.contains("nothing sent again"), "{}", again.text);
        assert_eq!(commands(&asked, "prompt").len(), 1);
    }
    assert!(asked_with(&asked, "land").is_empty());
    control.host.port().close();
}

#[tokio::test]
async fn a_folder_that_was_not_handed_over_sends_nothing() {
    let refused = || json!({"ok":false,"error":"it is too large","note":"- docs/a.bin"});
    for (id, tool, args) in [
        (9_462, "momo_session_send", send("look")),
        (
            9_463,
            "momo_report",
            json!({"kind":"done","text":"done","attachments":[{"path":"docs"}]}),
        ),
    ] {
        let dir = temp("folder-refused");
        let (control, asked) = open(id, dir.path(), main(refused));
        let caller = if tool == "momo_report" { "b" } else { "a" };
        let sent = control.run(caller, tool, args, None).await;
        assert!(sent.is_error);
        assert!(
            sent.text
                .contains("it is too large. Nothing was delivered.\n- docs/a.bin"),
            "{}",
            sent.text
        );
        assert!(commands(&asked, "prompt").is_empty());
        assert!(asked_with(&asked, "mail").is_empty());
        assert!(!dir.path().join("send-outbox.json").exists());
        control.host.port().close();
    }
}

#[tokio::test]
async fn a_folder_the_session_may_not_hand_over_is_refused_before_anything_moves() {
    let dir = temp("folder-outside");
    let reply = main(|| panic!("nothing may be handed over"));
    let (control, asked) = open(9_464, dir.path(), move |method, args| {
        if method == "folderCheck" {
            assert_eq!(args["path"], "docs");
            return Ok(json!({"ok":false,"error":"a folder must be inside the working folder"}));
        }
        reply(method, args)
    });
    let sent = control
        .run("a", "momo_session_send", send("look"), None)
        .await;
    assert!(sent.is_error);
    assert!(
        sent.text
            .contains("attachment 1 (docs) could not be read: a folder must be inside"),
        "{}",
        sent.text
    );
    assert!(commands(&asked, "prompt").is_empty());
    control.host.port().close();
}

#[tokio::test]
async fn a_report_carries_the_folder_and_the_same_report_is_delivered_once() {
    let dir = temp("folder-report");
    let (control, asked) = open(9_465, dir.path(), main(copied));
    let args = json!({"kind":"done","text":"finished","attachments":[{"path":"docs"}]});
    let done = control.run("b", "momo_report", args.clone(), None).await;
    assert!(!done.is_error, "{}", done.text);
    assert!(done.text.contains(NOTE), "{}", done.text);
    let mails = asked_with(&asked, "mail");
    assert_eq!(mails.len(), 1);
    let text = mails[0]["content"].as_str().unwrap();
    let lines = format!("Attached: {COPY}\nLeft out by the sender: 1 possible secret");
    assert!(text.contains(&lines), "{text}");
    assert!(!mails[0].to_string().contains(".env"));
    assert_eq!(mails[0]["details"]["attachments"][0]["path"], COPY);
    assert_eq!(asked_with(&asked, "folders")[0]["tabId"], "a");
    let again = control.run("b", "momo_report", args, None).await;
    assert!(again.text.contains("already delivered"), "{}", again.text);
    assert_eq!(asked_with(&asked, "mail").len(), 1);
    control.host.port().close();
}

#[tokio::test]
async fn a_message_delivered_again_needs_the_copy_and_never_the_source() {
    for (id, held, copied, mime) in [
        (9_466, true, true, "inode/directory"),
        (9_467, false, true, "inode/directory"),
        (9_481, true, false, "application/octet-stream"),
        (9_482, false, false, "inode/directory"),
    ] {
        let dir = temp("folder-again");
        let entry = json!([{
            "mark":"[momo dispatch d1:","dispatch":1,"sessionPath":"/s/b_1.jsonl",
            "from":"/s/a_1.jsonl","body":"look",
            "message":format!("[momo dispatch d1: x] look\n\nAttached: {COPY}"),
            "attachments":{"images":[],"files":[{"sha256":"d".repeat(64),"name":"docs",
                "mimeType":mime,"size":12,"path":COPY,
                "landedAt":system_clock()() - 40.0 * 3_600_000.0,"folder":{"copied":copied}}]},
            "streamingBehavior":"steer","at":system_clock()() - 40.0 * 3_600_000.0,
        }]);
        std::fs::write(dir.path().join("send-outbox.json"), entry.to_string()).unwrap();
        let reply = main(|| panic!("the source is never read again"));
        let (control, asked) = open(id, dir.path(), move |method, args| {
            if method == "folderHeld" {
                assert_eq!(args["path"], COPY);
                assert_eq!(args["copied"], copied);
                assert_eq!(args["file"], mime != "inode/directory");
                return Ok(json!({"held":held}));
            }
            reply(method, args)
        });
        control.redeliver_sends().await.unwrap();
        control.redeliver_sends().await.unwrap();
        let notes = asked_with(&asked, "mail");
        if held {
            assert_eq!(commands(&asked, "prompt").len(), 1);
            assert!(notes.is_empty());
        } else {
            assert!(commands(&asked, "prompt").is_empty());
            assert_eq!(notes.len(), 1, "told once");
            let note = notes[0]["content"].as_str().unwrap();
            assert!(note.contains("docs is no longer"), "{note}");
            assert_eq!(control.send_outbox.as_ref().unwrap().pending().len(), 1);
        }
        assert!(asked_with(&asked, "land").is_empty());
        control.host.port().close();
    }
}

#[tokio::test]
async fn a_paired_bot_is_confirmed_before_its_folder_leaves() {
    let dir = temp("folder-bot");
    let mut bot = tab("b");
    bot["device"] = json!("desk");
    let mut world = state(vec![tab("a"), bot]);
    world["devices"] = json!([{"id":"desk","name":"Desk","state":"online"}]);
    let asks = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let reply = main(|| panic!("the bot's home was not confirmed"));
    let (control, asked) = rig(
        9_468,
        world,
        Caps::default(),
        &files_in(dir.path()),
        move |method, args| {
            if method == "botHome" {
                // Found by name first, then no longer allowed.
                return if asks.fetch_add(1, Ordering::Relaxed) == 0 {
                    Ok(json!({"path":"/s/b_1.jsonl"}))
                } else {
                    Err("host refused".into())
                };
            }
            reply(method, args)
        },
    );
    let mut args = send("look");
    args["session"] = json!("bot:Ada@Desk");
    let sent = control.run("a", "momo_session_send", args, None).await;
    assert!(sent.is_error, "{}", sent.text);
    assert!(sent.text.contains("host refused"), "{}", sent.text);
    assert!(asked_with(&asked, "folders").is_empty());
    assert!(commands(&asked, "prompt").is_empty());
    control.host.port().close();
}

#[tokio::test]
async fn a_file_over_the_cap_goes_the_folders_way_beside_a_small_one() {
    const LARGE: &str = "/there/received-attachments/k/payload/data.bin";
    // What the stock bridge and a native session each say of such a file.
    for (id, refusal) in [
        (
            9_469,
            "it is 10485761 bytes; an attachment is at most 10485760 bytes (10 MiB)",
        ),
        (9_470, "An attachment is at most 10 MiB"),
    ] {
        let dir = temp("large-file");
        let (control, asked) = open(id, dir.path(), move |method, args| match method {
            "command"
                if args["command"]["type"] == "agent_control_attachment"
                    && args["command"]["path"] == "data.bin" =>
            {
                Ok(json!({"success":false,"error":refusal}))
            }
            "folderCheck" => Ok(json!({"ok":true})),
            "folders" => Ok(json!({"ok":true,"copied":true,"bytes":10_485_761,
                "folders":[{"name":"data.bin","path":LARGE,"sha256":"e".repeat(64),"file":true}]})),
            _ => omp(method, args),
        });
        let args = json!({"session":"b","message":"look",
            "attachments":[{"path":"data.bin"},{"image":1}]});
        let sent = control.run("a", "momo_session_send", args, None).await;
        assert!(!sent.is_error, "{}", sent.text);
        let summary = format!("attached: 2 (1 image inline, 1 file at {LARGE}).");
        assert!(sent.text.ends_with(&summary), "{}", sent.text);
        assert_eq!(
            asked_with(&asked, "folders")[0]["paths"],
            json!(["data.bin"])
        );
        assert!(asked_with(&asked, "land").is_empty());
        let prompts = commands(&asked, "prompt");
        let text = prompts[0]["message"].as_str().unwrap();
        assert!(text.contains(&format!("Attached: {LARGE}")), "{text}");
        control.host.port().close();
    }
}

#[tokio::test]
async fn a_folder_a_large_and_a_small_file_go_in_one_message_and_a_repeat_sends_nothing() {
    const LARGE: &str = "/there/received-attachments/k/payload/data.bin";
    let dir = temp("mixed");
    let (control, asked) = open(9_483, dir.path(), move |method, args| match method {
        "command"
            if args["command"]["type"] == "agent_control_attachment"
                && args["command"]["path"] == "docs" =>
        {
            Ok(json!({"success":false,"error":"/w/docs is not a file"}))
        }
        "command"
            if args["command"]["type"] == "agent_control_attachment"
                && args["command"]["path"] == "data.bin" =>
        {
            Ok(json!({"success":false,"error":"An attachment is at most 10 MiB"}))
        }
        "folderCheck" => Ok(json!({"ok":true})),
        "folders" => Ok(json!({"ok":true,"copied":true,"bytes":10_485_773,
            "leftOut":"1 possible secret","note":NOTE,"folders":[
                {"name":"docs","path":COPY,"sha256":"d".repeat(64)},
                {"name":"data.bin","path":LARGE,"sha256":"e".repeat(64),"file":true}]})),
        _ => omp(method, args),
    });
    let args = json!({"session":"b","message":"look","attachments":[
        {"path":"docs"},{"path":"/w/doc.pdf"},{"path":"data.bin"},{"image":1}]});
    let sent = control
        .run("a", "momo_session_send", args.clone(), None)
        .await;
    assert!(!sent.is_error, "{}", sent.text);
    // One transfer holds both, so its limits count them together. The small file keeps its own way.
    let asks = asked_with(&asked, "folders");
    assert_eq!(asks.len(), 1);
    assert_eq!(asks[0]["paths"], json!(["docs", "data.bin"]));
    let landed = asked_with(&asked, "land");
    assert_eq!(landed.len(), 1);
    assert_eq!(landed[0]["name"], "doc.pdf");
    let prompts = commands(&asked, "prompt");
    assert_eq!(prompts[0]["images"].as_array().unwrap().len(), 1);
    let text = prompts[0]["message"].as_str().unwrap();
    for path in ["/up/doc.pdf", COPY, LARGE] {
        let line = format!("Attached: {path}");
        assert_eq!(text.matches(&line).count(), 1, "{text}");
    }
    assert!(!text.contains(".env"), "{text}");
    let again = control.run("a", "momo_session_send", args, None).await;
    assert!(again.text.contains("nothing sent again"), "{}", again.text);
    assert_eq!(commands(&asked, "prompt").len(), 1);
    control.host.port().close();
}
