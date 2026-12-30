use super::*;
use crate::pool::{desktop_control::test_invoke, peer, state::Entry};
use crate::remote::devices::routes::LoopbackNetwork;
use std::{fs, path::Path};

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

/// The host's tab `tab` as the paired device's `rtab` views it on the link it has now.
async fn view(net: &LoopbackNetwork, tab: &'static str, rtab: &'static str) -> u64 {
    let (peer, link) = (net.ids[1].clone(), net.host_link(1).unwrap());
    pool(move |ctx| {
        let id = peer::test_linked_view(tab, &peer, rtab, link);
        ctx.with(|p| p.entry_mut(tab).unwrap().device_views = vec![id]);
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

/// What a message names is delivered again only while it lies there itself: not once it moved away,
/// a link took its place or that of a folder above it, or it became another kind.
async fn only_in_place(to: &(&'static str, Value), path: &Path, copied: bool, file: bool) {
    let held = async || {
        let args = json!({"tabId":to.0,"expected":to.1,"path":path,"copied":copied,"file":file});
        test_invoke("folderHeld", args).await.unwrap()["held"] == true
    };
    assert!(held().await, "{path:?}");
    for place in [path, path.parent().unwrap()] {
        let aside = place.with_file_name("moved-aside");
        fs::rename(place, &aside).unwrap();
        assert!(!held().await, "moved: {place:?}");
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&aside, place).unwrap();
            assert!(!held().await, "a link: {place:?}");
            fs::remove_file(place).unwrap();
        }
        fs::rename(&aside, place).unwrap();
        assert!(held().await, "back again: {place:?}");
    }
    let aside = path.with_file_name("moved-aside");
    fs::rename(path, &aside).unwrap();
    if file {
        fs::create_dir(path).unwrap();
        assert!(!held().await, "a folder now: {path:?}");
        fs::remove_dir(path).unwrap();
    } else {
        fs::write(path, "a file").unwrap();
        assert!(!held().await, "a file now: {path:?}");
        fs::remove_file(path).unwrap();
    }
    fs::rename(&aside, path).unwrap();
    assert!(held().await);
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
    tab("second", None, &host, "/test/second.jsonl").await;
    let id = view(net, "hosted", "r1").await;
    view(net, "second", "r2").await;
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
    only_in_place(&other(), &work.join("docs"), false, false).await;
    only_in_place(&other(), &work.join("docs/note.md"), false, true).await;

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
    let held = |path: &Path| json!({"tabId":"r1","expected":r1().1,"path":path,"copied":true,"file":false});
    only_in_place(&r1(), &path, true, false).await;
    // The question is about finished copies only, never about another place on that computer.
    let elsewhere = test_invoke("folderHeld", held(&work)).await.unwrap();
    assert_eq!(elsewhere["held"], false);

    // What the working folder does not hold is refused before anything crosses.
    for wrong in ["../hostwork", "missing", "docs/.env"] {
        let refused = hand(args(sender(), r1(), &[wrong])).await.unwrap();
        assert_eq!(refused["ok"], false, "{wrong}: {refused}");
    }
    let mut moved = args(sender(), r1(), &["docs"]);
    moved["expected"]["sessionPath"] = json!("/test/before.jsonl");
    assert_eq!(hand(moved).await.unwrap_err().code, "target_changed");
    assert_eq!(slots(root).len(), 1);

    // A single file goes the same way and says that it is one.
    let one = hand(args(sender(), r1(), &["docs/note.md"])).await.unwrap();
    assert_eq!(one["folders"][0]["file"], true, "{one}");
    let path = PathBuf::from(one["folders"][0]["path"].as_str().unwrap());
    assert_eq!(fs::read_to_string(&path).unwrap(), "hello");
    only_in_place(&r1(), &path, true, true).await;
    let near = hand(args(sender(), other(), &["docs/note.md"]))
        .await
        .unwrap();
    assert_eq!(near["folders"][0]["file"], true, "{near}");

    // A file just over what one message carries goes in parts beside a folder, as one transfer.
    let large = crate::agentctl::journal::attachments::ATTACHMENT_MAX_BYTES as u64 + 1;
    let made = fs::File::create(work.join("large.bin")).unwrap();
    made.set_len(large).unwrap();
    drop(made);
    let before = slots(root).len();
    let both = args(sender(), r1(), &["docs", "large.bin"]);
    let mixed = hand(both.clone()).await.unwrap();
    assert_eq!(mixed["leftOut"], "1 possible secret", "{mixed}");
    assert_eq!(mixed["folders"][0]["file"], false, "{mixed}");
    assert_eq!(mixed["folders"][1]["file"], true, "{mixed}");
    assert_eq!(mixed["bytes"], large + 5, "the note and the file");
    let path = PathBuf::from(mixed["folders"][1]["path"].as_str().unwrap());
    assert_eq!(fs::metadata(&path).unwrap().len(), large);
    assert!(!path.with_file_name("docs").join(".env").exists());
    let again = hand(both).await.unwrap();
    assert_eq!(again["folders"], mixed["folders"]);
    assert_eq!(slots(root).len(), before + 1, "a repeat finds its copy");

    pull(net, root, id, r1(), r2(), sender()).await;
    kept_for_a_group(root, sender(), r1()).await;
    owner_sends(net, root, &device).await;
    lost_link(net, root, sender(), r1()).await;
    stopped(root, sender(), r1()).await;

    // An older host is told apart from one that is away, and nothing is sent to it another way.
    net.disconnect(1);
    net.attachments = false;
    net.connect(1).await;
    view(net, "hosted", "r1").await;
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
    only_in_place(&to, &path, true, false).await;
    let note = left_here(view, &attached).expect("the caller reads the names");
    assert!(note.contains("docs/.env"), "{note}");
    assert!(left_here(view, &attached).is_none(), "told once");
    // Two sessions of that computer: the path there, and nothing crosses.
    let near = hand(&beside, "docs").await.unwrap();
    assert_eq!(near["copied"], false, "{near}");
    let docs = root.join("hostwork/docs");
    assert_eq!(near["folders"][0]["path"], json!(docs));
    end.send(()).unwrap();
    waiting.await.unwrap().unwrap();
    // The message can go out again long after the call. That computer is asked, not assumed.
    only_in_place(&beside, &docs, false, false).await;
    let late = hand(&to, "docs").await.unwrap();
    assert_eq!(late["ok"], false, "the call ended: {late}");
}

/// A group's copy belongs to no session here. Its own record finds it again without the sender's tab.
async fn kept_for_a_group(root: &Path, from: (&'static str, Value), paired: (&'static str, Value)) {
    let keep = |from: &(&'static str, Value), place: &str| {
        let args = json!({"callerTabId":from.0,"callerExpected":from.1,"destination":place,"paths":["docs"]});
        test_invoke("folderKeep", args)
    };
    let before = slots(root).len();
    let kept = keep(&from, "room-1/post-1").await.unwrap();
    assert_eq!(kept["ok"], true, "{kept}");
    let text = |key: &str| kept[key].as_str().unwrap().to_owned();
    let store = Store::new(&root.join("a"));
    let found = store
        .delivered(&text("sender"), &text("destination"), &text("id"))
        .await
        .unwrap();
    assert_eq!(found.directory, PathBuf::from(text("directory")));
    assert_eq!(
        kept["omitted"],
        json!({"secrets":1,"regenerable":0,"links":0})
    );
    let only = |path: &str| {
        json!({"callerTabId":from.0,"callerExpected":from.1,"destination":"room-1/post-1",
            "paths":[path],"foldersOnly":true})
    };
    let file = test_invoke("folderKeep", only("docs/note.md")).await;
    assert_eq!(file.unwrap()["ok"], false);
    let folder = test_invoke("folderKeep", only("docs")).await.unwrap();
    assert_eq!(folder["id"], kept["id"]);
    let again = keep(&from, "room-1/post-1").await.unwrap();
    assert_eq!(again["id"], kept["id"]);
    assert_eq!(slots(root).len(), before + 1);
    let next = keep(&from, "room-1/post-2").await.unwrap();
    assert_ne!(next["id"], kept["id"], "another post has its own copy");
    assert!(keep(&from, "").await.is_err());
    let unnamed = keep(&paired, "room-1/post-1").await.unwrap();
    assert_eq!(unnamed["ok"], false, "no post of it names one: {unnamed}");
    // What was kept goes on to a member's computer without the sender.
    let relay = store
        .repack(&text("sender"), &text("destination"), &text("id"))
        .await
        .unwrap();
    assert_eq!(json!(relay.offer.omitted), kept["omitted"]);
}

/// A person's window sends to the tab it shows, and to nothing else.
async fn owner_sends(net: &LoopbackNetwork, root: &Path, device: &str) {
    // A window's own tab keeps another id here than the host knows it by.
    let book = &net.devices[1];
    let spawn = json!({"device":device,"tab":"r1","cwd":root.join("hostwork"),"kind":"agent"});
    let handle = book
        .open_paired_tab(DESKTOP, &spawn, &json!({}), "en")
        .unwrap();
    tab(
        "window-tab",
        Some(device.to_owned()),
        &root.join("hostwork"),
        "/test/hosted.jsonl",
    )
    .await;
    pool(move |ctx| {
        ctx.with(|p| {
            let entry = p.entry_mut("window-tab").unwrap();
            entry.remote_handle = Some(watch::channel(Some(handle)).0);
            assert_eq!(rtab(entry), "r1");
            for tab in ["r1", "other"] {
                p.entry_mut(tab).unwrap().bot_chat_id = Some("ada".into());
            }
        });
    })
    .await;
    let target = |win, tab: &str, bot: Option<&str>, device: Option<&str>| {
        owner_target(
            win,
            tab.into(),
            bot.map(str::to_owned),
            device.map(str::to_owned),
        )
    };
    for (win, tab, bot, on) in [
        (8, "r1", Some("ada"), Some(device)),
        (7, "r1", Some("rex"), Some(device)),
        (7, "r1", None, Some(device)),
        (7, "r1", Some("ada"), None),
        (7, "sender", Some("ada"), None),
        (8, "sender", None, None),
    ] {
        let refused = target(win, tab, bot, on).await.err();
        assert_eq!(refused, Some(Refusal::AccessDenied), "{win} {tab} {bot:?}");
    }
    let pack = async || {
        let folders = Folders::pack(root.join("work"), vec!["docs".into()]).await;
        folders.unwrap().packed
    };
    for (tab, bot, on) in [
        ("r1", Some("ada"), Some(device)),
        ("other", Some("ada"), None),
        ("window-tab", None, Some(device)),
        ("sender", None, None),
    ] {
        let to = target(7, tab, bot, on).await.unwrap();
        to.held().await.unwrap();
        let (path, left) = to.send(pack().await, "docs".into(), |_| {}).await.unwrap();
        let note = Path::new(&path).join("note.md");
        assert_eq!(fs::read_to_string(note).unwrap(), "hello");
        assert_eq!(left.secrets, 1);
    }
    // The window went on to another bot before the send.
    let to = target(7, "r1", Some("ada"), Some(device)).await.unwrap();
    pool(|ctx| {
        ctx.with(|p| p.entry_mut("r1").unwrap().bot_chat_id = Some("rex".into()));
    })
    .await;
    assert_eq!(to.held().await, Err(Refusal::AccessDenied));
    let sent = to.send(pack().await, "docs".into(), |_| {}).await;
    assert_eq!(sent.err(), Some(Refusal::AccessDenied));
    // A plain tab that became a bot's chat, then one that went on in another conversation.
    for change in [
        |e: &mut Entry| e.bot_chat_id = Some("ada".into()),
        |e: &mut Entry| {
            e.bot_chat_id = None;
            e.session_generation += 1;
        },
    ] {
        let to = target(7, "sender", None, None).await.unwrap();
        pool(move |ctx| ctx.with(|p| change(p.entry_mut("sender").unwrap()))).await;
        assert_eq!(to.held().await, Err(Refusal::AccessDenied));
        pool(|ctx| ctx.with(|p| p.entry_mut("sender").unwrap().bot_chat_id = None)).await;
    }
    crate::remote::devices::tabs::dispose_handle(handle, true);
    pool(|ctx| ctx.with(|p| p.entry_mut("window-tab").unwrap().remote_handle = None)).await;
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
    view(net, "hosted", "r1").await;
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
