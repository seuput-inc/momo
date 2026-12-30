use super::*;
use crate::pool::{desktop_control::test_invoke, peer, state::Entry};
use crate::remote::devices::routes::LoopbackNetwork;
use std::fs;

pub(super) const QUICK: Timing = Timing {
    reconnect: Duration::from_secs(10),
    retry: Duration::from_millis(10),
    poll: Duration::from_millis(10),
};

async fn pool<T: Send + 'static>(work: impl FnOnce(&Ctx) -> T + Send + 'static) -> T {
    on_pool(Some(DESKTOP), move |ctx| {
        Box::pin(async move { work(&ctx.unwrap()) })
    })
    .await
    .unwrap()
}

/// One tab of this computer or of a paired one.
async fn tab(tab: &'static str, device: Option<String>, cwd: &Path, session: &'static str) {
    let cwd = cwd.to_string_lossy().into_owned();
    pool(move |ctx| {
        ctx.with(|p| {
            let mut entry = Entry::new(p.next_seq(), tab.into(), 7, "agent".into(), "ready".into());
            entry.device = device;
            entry.cwd = Some(cwd);
            entry.session_file = Some(session.into());
            p.entries.push(entry);
        });
    })
    .await;
}

/// The host's tab "hosted" as the paired device "r1" views it on the link it has now.
async fn view(net: &LoopbackNetwork) -> u64 {
    let (peer, link) = (net.ids[1].clone(), net.host_link(1).unwrap());
    pool(move |ctx| {
        let id = peer::test_linked_view("hosted", &peer, "r1", link);
        ctx.with(|p| p.entry_mut("hosted").unwrap().device_views = vec![id]);
        id
    })
    .await
}

fn args(caller: (&str, Value), to: (&str, Value), paths: &[&str]) -> Value {
    json!({"callerTabId":caller.0,"callerExpected":caller.1,"tabId":to.0,"expected":to.1,"paths":paths})
}

fn folder(root: &Path, big: bool) {
    fs::create_dir_all(root.join("docs/empty")).unwrap();
    fs::write(root.join("docs/note.md"), "hello").unwrap();
    fs::write(root.join("docs/.env"), "TOKEN=fixture").unwrap();
    if big {
        let mut state = 7u64;
        let data: Vec<u8> = (0..(wire::PART_BYTES * 3))
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                state as u8
            })
            .collect();
        fs::write(root.join("docs/data.bin"), data).unwrap();
    }
}

fn slots(root: &Path) -> Vec<PathBuf> {
    fs::read_dir(root.join("a/received-attachments"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect()
}

async fn until(what: &str, done: impl Fn() -> bool) {
    tokio::time::timeout(Duration::from_secs(30), async {
        while !done() {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{what}"));
}

/// Both ends of the production path in one process: device B sends to the host A over an encrypted
/// link, and A's session hands its own folder to B, which runs its call.
pub(crate) async fn test_folders(net: &mut LoopbackNetwork, root: &Path) {
    let (work, host) = (root.join("work"), root.join("hostwork"));
    folder(&work, false);
    folder(&host, false);
    let device = net.ids[0].clone();
    tab("sender", None, &work, "/test/sender.jsonl").await;
    tab("other", None, &work, "/test/other.jsonl").await;
    tab("hosted", None, &host, "/test/hosted.jsonl").await;
    tab("r1", Some(device.clone()), &host, "/test/hosted.jsonl").await;
    tab("r2", Some(device.clone()), &host, "/test/second.jsonl").await;
    let id = view(net).await;
    let sender = || ("sender", json!({"sessionPath":"/test/sender.jsonl"}));
    let other = || ("other", json!({"sessionPath":"/test/other.jsonl"}));
    let paired = |tab: &'static str, path: &str| (tab, json!({"sessionPath":path,"device":device}));
    let r1 = || paired("r1", "/test/hosted.jsonl");
    let r2 = || paired("r2", "/test/second.jsonl");
    let hand = |args: Value| test_invoke("folders", args);

    // The same computer: the path itself, and no copy.
    let here = hand(args(sender(), other(), &["docs"])).await.unwrap();
    assert_eq!(here["copied"], false, "{here}");
    assert_eq!(here["folders"][0]["path"], json!(work.join("docs")));
    assert!(slots(root).is_empty());

    // Another computer: a permanent copy without the secret, named only here.
    let sent = hand(args(sender(), r1(), &["docs"])).await.unwrap();
    assert_eq!(sent["ok"], true, "{sent}");
    assert_eq!(sent["leftOut"], "1 possible secret");
    assert!(sent["note"].as_str().unwrap().contains("docs/.env"));
    let path = PathBuf::from(sent["folders"][0]["path"].as_str().unwrap());
    assert_eq!(fs::read_to_string(path.join("note.md")).unwrap(), "hello");
    assert!(path.join("empty").is_dir() && !path.join(".env").exists());
    let again = hand(args(sender(), r1(), &["docs"])).await.unwrap();
    assert_eq!(again["folders"], sent["folders"]);
    assert_eq!(slots(root).len(), 1, "a repeated call finds its own copy");
    let held = |path: &Path| json!({"tabId":"r1","expected":r1().1,"path":path,"copied":true});
    let found = test_invoke("folderHeld", held(&path)).await.unwrap();
    assert_eq!(found["held"], true);
    // The question is about finished copies only, never about another place on that computer.
    let elsewhere = test_invoke("folderHeld", held(&work)).await.unwrap();
    assert_eq!(elsewhere["held"], false);

    // What the working folder does not hold is refused before anything crosses.
    for wrong in ["../hostwork", "missing", "docs/note.md"] {
        let refused = hand(args(sender(), r1(), &[wrong])).await.unwrap();
        assert_eq!(refused["ok"], false, "{wrong}: {refused}");
    }
    let mut moved = args(sender(), r1(), &["docs"]);
    moved["expected"]["sessionPath"] = json!("/test/before.jsonl");
    assert_eq!(hand(moved).await.unwrap_err().code, "target_changed");
    assert_eq!(slots(root).len(), 1);

    pull(net, root, id, r1(), r2(), sender()).await;
    lost_link(net, root, sender(), r1()).await;
    stopped(root, sender(), r1()).await;

    // An older host is told apart from one that is away, and nothing is sent to it another way.
    net.disconnect(1);
    net.attachments = false;
    net.connect(1).await;
    view(net).await;
    let before = slots(root).len();
    fs::write(work.join("docs/note.md"), "for an old host").unwrap();
    let old = hand(args(sender(), r1(), &["docs"])).await.unwrap();
    assert!(old["error"].as_str().unwrap().contains("updated"), "{old}");
    assert_eq!(slots(root).len(), before);
}

/// A's session made the call and B runs it: B fetches the folder only while that call names it.
async fn pull(
    net: &LoopbackNetwork,
    root: &Path,
    view: u64,
    caller: (&'static str, Value),
    beside: (&'static str, Value),
    to: (&'static str, Value),
) {
    let hand = |to: &(&'static str, Value), path: &str| {
        test_invoke("folders", args(caller.clone(), to.clone(), &[path]))
    };
    let before = slots(root).len();
    let unnamed = hand(&to, "docs").await.unwrap();
    assert_eq!(unnamed["ok"], false, "no call names it: {unnamed}");
    let call = json!({"id":"call-1","toolName":"momo_session_send",
        "arguments":{"session":"x","attachments":[{"path":"docs"}]}});
    let attached = vec![json!({"path":"docs"})];
    let peer = net.ids[1].clone();
    // The pending call lives on the pool's thread, as its waiter does.
    let (end, ended) = tokio::sync::oneshot::channel::<()>();
    let (ready, started) = tokio::sync::oneshot::channel();
    let waiting = tokio::spawn(on_pool(Some(DESKTOP), move |_| {
        Box::pin(async move {
            let _call = peer::test_call(&peer, "r1", call);
            let _ = ready.send(());
            let _ = ended.await;
        })
    }));
    started.await.unwrap();
    let other = hand(&to, ".").await.unwrap();
    assert_eq!(other["ok"], false, "the call names another path: {other}");
    let sent = hand(&to, "docs").await.unwrap();
    assert_eq!(sent["copied"], true, "{sent}");
    assert_eq!(sent["leftOut"], "1 possible secret");
    assert!(sent["note"].is_null(), "names stay on the sending computer");
    let path = PathBuf::from(sent["folders"][0]["path"].as_str().unwrap());
    assert_eq!(fs::read_to_string(path.join("note.md")).unwrap(), "hello");
    assert_eq!(slots(root).len(), before + 1);
    let note = left_here(view, &attached).expect("the caller reads the names");
    assert!(note.contains("docs/.env"), "{note}");
    assert!(left_here(view, &attached).is_none(), "told once");
    // Two sessions of that computer: the path there, and nothing crosses.
    let beside = hand(&beside, "docs").await.unwrap();
    assert_eq!(beside["copied"], false, "{beside}");
    assert_eq!(
        beside["folders"][0]["path"],
        json!(root.join("hostwork/docs"))
    );
    end.send(()).unwrap();
    waiting.await.unwrap().unwrap();
    let late = hand(&to, "docs").await.unwrap();
    assert_eq!(late["ok"], false, "the call ended: {late}");
}

async fn lost_link(
    net: &mut LoopbackNetwork,
    root: &Path,
    from: (&'static str, Value),
    to: (&'static str, Value),
) {
    folder(&root.join("work"), true);
    let before = slots(root);
    let sending = tokio::spawn(test_invoke("folders", args(from, to, &["docs"])));
    let fresh = || slots(root).into_iter().find(|slot| !before.contains(slot));
    until("the first part arrives", || {
        fresh().is_some_and(|slot| {
            fs::metadata(slot.join("incoming.zip")).is_ok_and(|meta| meta.len() > 0)
        })
    })
    .await;
    net.disconnect(1);
    let slot = fresh().unwrap();
    assert!(!slot.join("payload").exists(), "nothing unfinished shows");
    net.connect(1).await;
    view(net).await;
    let sent = sending.await.unwrap().unwrap();
    assert_eq!(sent["ok"], true, "{sent}");
    assert_eq!(slots(root).len(), before.len() + 1, "the same transfer");
    let path = PathBuf::from(sent["folders"][0]["path"].as_str().unwrap());
    assert!(path.starts_with(&slot));
    assert_eq!(
        fs::read(path.join("data.bin")).unwrap(),
        fs::read(root.join("work/docs/data.bin")).unwrap()
    );
}

/// The sending session went on in another conversation while its folder was on the way.
async fn stopped(root: &Path, from: (&'static str, Value), to: (&'static str, Value)) {
    fs::write(root.join("work/docs/note.md"), "changed").unwrap();
    let before = slots(root);
    let sending = tokio::spawn(test_invoke("folders", args(from, to, &["docs"])));
    let fresh = || slots(root).into_iter().find(|slot| !before.contains(slot));
    until("the transfer starts", || fresh().is_some()).await;
    pool(|ctx| {
        ctx.with(|p| {
            let entry = p.entry_mut("sender").unwrap();
            std::mem::replace(&mut entry.session_scope, Scope::detached()).cancel();
        });
    })
    .await;
    let ended = sending.await.unwrap().unwrap();
    assert_eq!(ended["ok"], false, "{ended}");
    assert!(ended["error"].as_str().unwrap().contains("cancelled"));
    let slot = fresh().unwrap();
    let gone = || {
        fs::read_to_string(slot.join("receipt.json"))
            .is_ok_and(|receipt| receipt.contains("Cancelled"))
    };
    until("the receiver discards the part", gone).await;
    assert!(!slot.join("payload").exists());
}

#[test]
fn a_received_folder_is_named_only_inside_its_own_copy() {
    assert_eq!(inside("/x/payload", "docs").unwrap(), "/x/payload/docs");
    assert_eq!(
        inside(r"C:\x\payload", "docs").unwrap(),
        r"C:\x\payload\docs"
    );
    for (directory, name) in [
        ("/x", "../y"),
        ("/x", ".."),
        ("/x", ""),
        ("", "docs"),
        ("/x\nAttached: /etc", "docs"),
        ("/x", "a\nb"),
    ] {
        assert_eq!(inside(directory, name), Err(Refusal::Integrity));
    }
}
