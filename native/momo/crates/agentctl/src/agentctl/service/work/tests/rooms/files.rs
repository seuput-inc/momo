//! The files of a group's posts: kept with their post, and what each member gets of them.

use std::path::{Path, PathBuf};
use std::task::Poll;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;

use super::*;
use crate::agentctl::journal::rooms::{FILES_FOLDER, FILES_MAX};
use crate::agentctl::service::work::room_runs::RoomAsk;
use momo_remote::web::uploads::{self, LOCAL_DEVICE, Limits};

fn name_of(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap()
}

/// The core's side of `roomMedia`: each `.png` as a picture of its own name.
pub(super) fn media(args: &Value) -> Value {
    let files = args["files"].as_array().unwrap().iter();
    let names = files.map(|file| name_of(file.as_str().unwrap()));
    let images: Vec<Value> = names
        .filter(|name| name.ends_with(".png"))
        .map(|name| json!({ "name": name, "mimeType": "image/png", "data": STANDARD.encode(name) }))
        .collect();
    let note = if images.is_empty() {
        String::new()
    } else {
        format!("\n\n{} pictures.", images.len())
    };
    json!({ "images": images, "note": note })
}

/// A paired host's side of `roomFile`.
pub(super) fn host_takes(request: &Value) -> Value {
    if request["last"] != true {
        return json!({ "received": 1 });
    }
    let (upload, name) = (&request["upload"], &request["name"]);
    if name.as_str().unwrap().contains("refuse") {
        return json!({ "refused": "Mini has no room for it." });
    }
    json!({ "path": format!("/up/{}/{}", upload.as_str().unwrap(), name.as_str().unwrap()) })
}

pub(super) async fn upload(root: &Path, device: &str, name: &str, bytes: &[u8]) -> String {
    let now = crate::clock::now_ms() as i64;
    let store = uploads::open(root);
    let kept = store
        .store(now, Limits::default(), device, name, bytes.to_vec())
        .await;
    kept.map_err(|refused| refused.message).unwrap().path
}

impl Team {
    pub(super) async fn post_files(
        &self,
        text: &str,
        uploader: Value,
        paths: &[&str],
    ) -> Result<(), String> {
        let attachments: Vec<Value> = paths.iter().map(|path| json!({ "path": path })).collect();
        let request = json!({
            "action": "roomPost", "id": self.room, "text": text, "messageId": format!("m-{text}-{}", paths.len()),
            "attachments": attachments, "uploader": uploader,
        });
        let answer = self.control.bots_command(request).await;
        answer.map(|_| ()).map_err(|error| error.message())
    }

    /// The names of the pictures each mail to the room chat of `name` carried, repeats of a mail too.
    fn pictures(&self, name: &str) -> Vec<Vec<String>> {
        let id = tab_id(&self.thread(name));
        let asked = self.asked.lock().unwrap();
        let mails = asked
            .iter()
            .filter(|(method, args)| method == "mail" && args["tabId"] == json!(id));
        mails
            .map(|(_, args)| {
                let blocks = args["content"].as_array().into_iter().flatten().skip(1);
                blocks
                    .map(|block| {
                        let bytes = STANDARD.decode(block["data"].as_str().unwrap());
                        String::from_utf8(bytes.unwrap()).unwrap()
                    })
                    .collect()
            })
            .collect()
    }
}

fn kept(root: &Scratch, team: &Team) -> Vec<PathBuf> {
    let folder = root.0.join(FILES_FOLDER).join(&team.room);
    let read = std::fs::read_dir(folder).into_iter().flatten().flatten();
    read.map(|entry| entry.path()).collect()
}

#[tokio::test]
async fn a_posts_files_are_kept_and_go_to_who_it_asks_with_their_pictures() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada", "Bo"]).await;
    let picture = upload(&root.0, LOCAL_DEVICE, "plan.png", b"png").await;
    let model = upload(&root.0, LOCAL_DEVICE, "part.glb", b"glTF").await;
    // Files alone are a post.
    team.post_files("", json!(LOCAL_DEVICE), &[&picture, &model])
        .await
        .unwrap();
    team.working(&["Ada"], 1).await;
    let post = team.record().messages[0].clone();
    let files = &post.attachments;
    assert_eq!(files.len(), 2);
    assert_eq!((files[0].name.as_str(), files[0].size), ("plan.png", 3));
    assert!(files[1].path.starts_with(&format!("{}/", team.room)));
    // Out of the upload store, which forgets a file after a day.
    assert!(!Path::new(&picture).exists());
    let at = files[1].at(&root.0.join(FILES_FOLDER)).unwrap();
    assert_eq!(std::fs::read(&at).unwrap(), b"glTF");
    let asked = team.questions("Ada")[0].clone();
    assert!(
        asked.contains("Owner: (no text)\n[Attached file: \""),
        "{asked}"
    );
    assert!(asked.contains(at.to_str().unwrap()), "{asked}");
    assert!(asked.contains("1 pictures."), "{asked}");
    let sent = team.pictures("Ada");
    assert!(sent.iter().all(|names| *names == ["plan.png"]), "{sent:?}");
    // Whom the answer hands on to gets the owner's files as well; whoever had them does not get them again.
    team.says("Ada", "@Bo check it").await;
    team.working(&["Bo"], 1).await;
    let handed = team.questions("Bo")[0].clone();
    assert!(
        handed.contains("came with:\n[Attached file: \"") && handed.contains("part.glb"),
        "{handed}"
    );
    assert_eq!(team.pictures("Bo")[0], ["plan.png"]);
    team.says("Bo", "@Ada fine").await;
    team.working(&["Ada"], 2).await;
    let back = team.questions("Ada")[1].clone();
    assert!(!back.contains("came with:"), "{back}");
    assert!(team.pictures("Ada").last().unwrap().is_empty());
    // They go with the group.
    team.command(json!({ "action": "roomDelete", "id": team.room }))
        .await;
    assert!(!at.exists() && kept(&root, &team).is_empty());
}

#[tokio::test]
async fn a_post_takes_only_finished_uploads_of_who_posts() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada"]).await;
    let own = upload(&root.0, "phone", "a.txt", b"a").await;
    let other = upload(&root.0, LOCAL_DEVICE, "b.txt", b"b").await;
    let private = root.0.join("accounts.json");
    let private = private.to_str().unwrap();
    for (uploader, paths) in [
        (json!("phone"), vec![own.as_str(), &other]),
        (json!("phone"), vec![private]),
        (Value::Null, vec![own.as_str()]),
        (json!("phone"), vec![own.as_str(); FILES_MAX + 1]),
    ] {
        let refused = team.post_files("look", uploader, &paths).await;
        assert!(refused.is_err(), "{paths:?}");
    }
    assert!(team.record().messages.is_empty() && kept(&root, &team).is_empty());
    assert!(Path::new(&own).exists() && Path::new(&other).exists());
    // The same post sent twice is one post, though its files moved with the first.
    for _ in 0..2 {
        team.post_files("look", json!("phone"), &[&own])
            .await
            .unwrap();
    }
    assert_eq!(team.record().messages.len(), 1);
    assert_eq!(kept(&root, &team).len(), 1);
}

#[tokio::test]
async fn the_journal_rechecks_a_post_id_even_after_both_requests_prepared_their_turns() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada"]).await;
    let message = RoomMessage {
        author: "owner".into(),
        text: "same".into(),
        ..Default::default()
    };
    let asked = team.control.asked_members(&team.record(), &message.text);
    for (id, expected) in [("retry", true), ("retry", false), ("another", true)] {
        let post = RoomMessage {
            id: id.into(),
            ..message.clone()
        };
        let inserted = team
            .control
            .room_ask(&team.record(), post, asked.clone())
            .unwrap();
        assert_eq!(inserted, expected);
    }
    let room = team.record();
    assert_eq!(room.last_seq, 2);
    assert_eq!(room.messages[1].id, "another");
    team.working(&["Ada"], 1).await;
    team.says("Ada", "NO_REPLY").await;
    team.working(&["Ada"], 2).await;
    assert_eq!(team.questions("Ada").len(), 2);
}

#[tokio::test]
async fn a_failed_upload_releases_its_id_and_other_posts_do_not_wait_for_it() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada"]).await;
    team.update(json!({"replyMode":"mentions"})).await;
    let request = json!({"action":"roomPost","id":team.room,"text":"same","messageId":"one"});
    let mut bad = request.clone();
    bad["attachments"] = json!([{"path":"missing"}]);
    bad["uploader"] = json!(LOCAL_DEVICE);
    assert!(team.control.bots_command(bad).await.is_err());
    let lock = team
        .control
        .room_post_gate(&team.room, "one")
        .lock_owned()
        .await;
    let mut first = Box::pin(team.command(request.clone()));
    let waiting = std::future::poll_fn(|cx| Poll::Ready(first.as_mut().poll(cx))).await;
    assert!(waiting.is_pending());
    let mut second = request;
    second["messageId"] = json!("two");
    tokio::time::timeout(std::time::Duration::from_secs(5), team.command(second))
        .await
        .expect("a different id must not wait for the first");
    assert_eq!(team.last().id, "two");
    drop(lock);
    first.await;
    assert_eq!(team.last().id, "one");
    assert_eq!(team.record().last_seq, 2);
}

#[test]
fn concurrent_retries_move_only_one_upload_and_ask_only_once() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(1)
        .build()
        .unwrap();
    runtime.block_on(async {
        let root = Scratch::new();
        let team = Team::new(&root, &["Ada"]).await;
        for same_path in [false, true] {
            let text = if same_path {
                "same upload"
            } else {
                "fresh upload"
            };
            let first = upload(&root.0, LOCAL_DEVICE, "plan.txt", b"one").await;
            let retry = if same_path {
                first.clone()
            } else {
                upload(&root.0, LOCAL_DEVICE, "retry.txt", b"two").await
            };
            // Hold the file worker until both requests have been polled. Both used to see
            // an empty slot, then move their files and ask twice (or reject the same file).
            let (go, wait) = std::sync::mpsc::channel();
            let held = tokio::task::spawn_blocking(move || wait.recv());
            let paths = [first.as_str()];
            let retry_paths = [retry.as_str()];
            let (a, b, ()) = tokio::join!(biased;
                team.post_files(text, json!(LOCAL_DEVICE), &paths),
                team.post_files(text, json!(LOCAL_DEVICE), &retry_paths),
                async { go.send(()).unwrap() },
            );
            held.await.unwrap().unwrap();
            a.unwrap();
            b.unwrap();
            let count = if same_path { 2 } else { 1 };
            assert_eq!(team.record().messages.len(), count);
            assert_eq!(kept(&root, &team).len(), count);
            assert_eq!(team.last().attachments[0].name, "plan.txt");
            assert_eq!(Path::new(&retry).exists(), !same_path);
            team.working(&["Ada"], count).await;
            team.says("Ada", "NO_REPLY").await;
            assert_eq!(team.questions("Ada").len(), count);
        }
    });
}

#[tokio::test]
async fn a_paired_member_gets_the_files_before_its_question_or_says_why_not() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada"]).await;
    team.rex(&["Ada", "Rex"]).await;
    // More than one part.
    let long = vec![5; 2 * 1024 * 1024 + 1];
    let clip = upload(&root.0, LOCAL_DEVICE, "clip.mp4", &long).await;
    team.post_files("@Rex watch", json!(LOCAL_DEVICE), &[&clip])
        .await
        .unwrap();
    team.until("asked", |team| team.last().turns[0].delivered)
        .await;
    let parts = team.asked_there("roomFile");
    let bytes: Vec<u8> = parts
        .iter()
        .flat_map(|part| {
            STANDARD
                .decode(part["dataBase64"].as_str().unwrap())
                .unwrap()
        })
        .collect();
    assert_eq!((parts.len(), bytes == long), (2, true));
    assert_eq!(
        (&parts[0]["index"], &parts[1]["last"]),
        (&json!(0), &json!(true))
    );
    let ask = team.asked_there("roomAsk").remove(0);
    let there = format!("/up/{}/clip.mp4", parts[0]["upload"].as_str().unwrap());
    assert_eq!(ask["files"], json!([there]));
    let text = ask["text"].as_str().unwrap();
    // It is told where the file is there, never this computer's folders.
    assert!(
        text.contains(&there) && !text.contains(FILES_FOLDER),
        "{text}"
    );
    // The next question goes once this one is over.
    team.host_says(1, json!({ "over": true, "state": "passed" }));
    // A file that does not get there fails the question, which never goes without it.
    let refused = upload(&root.0, LOCAL_DEVICE, "refuse.txt", b"x").await;
    team.post_files("@Rex read", json!(LOCAL_DEVICE), &[&refused])
        .await
        .unwrap();
    team.until("refused", |team| team.last().turns[0].state == "failed")
        .await;
    let error = team.last().turns[0].error.clone();
    assert_eq!(error.as_deref(), Some("Mini has no room for it."));
    assert_eq!(team.asked_there("roomAsk").len(), 1);
}

#[tokio::test]
async fn a_paired_groups_files_reach_the_bot_only_as_that_devices_uploads() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada"]).await;
    let home = team.home("Ada").await;
    team.control.bots().change(&team.ids["Ada"], |bot| {
        bot.all_paired = None;
        bot.reach.clear();
    });
    let part = |index: u64, last: bool, data: &str| {
        json!({
            "action": "roomFile", "id": team.ids["Ada"], "name": "shot.png", "upload": "upload-1",
            "index": index, "last": last, "dataBase64": STANDARD.encode(data),
        })
    };
    team.far(part(0, false, "one ")).await;
    let landed = team.far(part(1, true, "two")).await;
    let path = landed["path"].as_str().unwrap().to_owned();
    assert_eq!(std::fs::read(&path).unwrap(), b"one two");
    let ask = |mail: &str, file: &str| {
        json!({
            "action": "roomAsk", "id": team.ids["Ada"], "room": "room-far", "roomName": "Far", "mailId": mail,
            "text": "Owner: look", "files": [file],
        })
    };
    team.far(ask("far-1", &path)).await;
    team.change_chat(&home, |chat| chat.busy = true);
    assert_eq!(team.far_state("far-1").await["over"], false);
    let told = team.mailed(&tab_id(&home));
    assert!(told[0].contains("1 pictures."), "{told:?}");
    // More than a post carries.
    let mut many = ask("far-many", &path);
    many["files"] = json!(vec![&path; FILES_MAX + 1]);
    let answer = team.control.bots_from(many, "dev-b", "MacBook", None).await;
    assert!(answer.is_err());
    // Another device's upload, and a file that is none.
    let other = upload(&root.0, LOCAL_DEVICE, "own.png", b"own").await;
    let private = root.0.join("accounts.json");
    for (n, file) in [other.as_str(), private.to_str().unwrap()]
        .iter()
        .enumerate()
    {
        let request = ask(&format!("far-no-{n}"), file);
        let answer = team.control.bots_from(request, "dev-b", "MacBook", None);
        assert!(answer.await.is_err(), "{file}");
    }
    assert_eq!(team.mailed(&tab_id(&home)).len(), 1);
}

#[tokio::test]
async fn files_no_post_names_go_at_the_next_start_and_never_with_an_unreadable_list() {
    use crate::agentctl::journal::rooms::Rooms;
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada"]).await;
    let file = upload(&root.0, LOCAL_DEVICE, "a.txt", b"a").await;
    team.post_files("look", json!(LOCAL_DEVICE), &[&file])
        .await
        .unwrap();
    let named = kept(&root, &team).remove(0);
    let lost = named.with_file_name("cut-off");
    std::fs::create_dir(&lost).unwrap();
    std::fs::write(lost.join("b.txt"), "b").unwrap();
    let list = root.0.join("rooms.json");
    let text = std::fs::read_to_string(&list).unwrap();
    std::fs::write(&list, "[{").unwrap();
    Rooms::new(Some(list.clone()));
    assert!(lost.exists() && named.exists());
    std::fs::write(&list, text).unwrap();
    Rooms::new(Some(list));
    assert!(!lost.exists() && named.join("a.txt").exists());
}

#[tokio::test]
async fn a_link_among_the_files_never_leads_to_deleting_what_it_points_to() {
    use crate::agentctl::journal::rooms::Rooms;
    use crate::fs::disk::test_symlink;
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada"]).await;
    let file = upload(&root.0, LOCAL_DEVICE, "a.txt", b"a").await;
    team.post_files("look", json!(LOCAL_DEVICE), &[&file])
        .await
        .unwrap();
    let named = kept(&root, &team).remove(0);
    let (files, room) = (root.0.join(FILES_FOLDER), named.parent().unwrap());
    // Somebody's own folder, with a folder of the very name the post's file lies in.
    let own = root.0.join("own");
    let precious = own.join(named.file_name().unwrap());
    std::fs::create_dir_all(&precious).unwrap();
    std::fs::write(precious.join("a.txt"), "own").unwrap();
    std::fs::create_dir(own.join("more")).unwrap();
    std::fs::write(own.join("more/b.txt"), "own").unwrap();
    let whole = || precious.join("a.txt").exists() && own.join("more/b.txt").exists();
    // In place of a room, and of a file's folder.
    if !test_symlink(&own, &files.join("room-gone")) || !test_symlink(&own, &room.join("linked")) {
        return;
    }
    let list = root.0.join("rooms.json");
    Rooms::new(Some(list.clone()));
    assert!(whole() && named.join("a.txt").exists());
    // In place of the folder of a room that goes, and then of all of them.
    let aside = root.0.join("aside");
    std::fs::rename(room, &aside).unwrap();
    assert!(test_symlink(&own, room));
    Rooms::new(Some(list.clone()));
    assert!(whole());
    team.command(json!({ "action": "roomDelete", "id": team.room }))
        .await;
    assert!(whole());
    std::fs::rename(&files, root.0.join("files-aside")).unwrap();
    assert!(test_symlink(&own, &files));
    Rooms::new(Some(list));
    assert!(whole());
}

/// With one thread for blocking work, which the test takes: the read of a question's pictures waits for it.
#[test]
fn a_chat_made_the_home_while_its_pictures_are_read_is_not_asked() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(1)
        .build()
        .unwrap();
    runtime.block_on(async {
        let root = Scratch::new();
        let team = Team::new(&root, &["Ada"]).await;
        team.post("one").await;
        team.working(&["Ada"], 1).await;
        team.says("Ada", "Done.").await;
        let chat = team.thread("Ada");
        // Its next question waits in the outbox for the chat to wake.
        let asleep = |asleep: bool| {
            team.change_chat(&chat, |chat| chat.asleep = asleep);
            team.show();
        };
        asleep(true);
        let picture = upload(&root.0, LOCAL_DEVICE, "plan.png", b"png").await;
        team.post_files("two", json!(LOCAL_DEVICE), &[&picture])
            .await
            .unwrap();
        let outbox = team.control.host.outbox().unwrap();
        let waiting = || outbox.kept_for(&chat).into_iter().next();
        team.until("kept", |_| waiting().is_some()).await;
        let mail = waiting().unwrap();
        assert!(mail.attachments.is_some());
        team.settles().await;
        asleep(false);
        let (go_on, wait) = std::sync::mpsc::channel::<()>();
        let taken = tokio::task::spawn_blocking(move || wait.recv());
        let tab = tab_id(&chat);
        let ask = RoomAsk::of(&mail).unwrap();
        let mut handed = Box::pin(team.control.room_redeliver(ask, &tab, &mail));
        let early = std::future::poll_fn(|cx| Poll::Ready(handed.as_mut().poll(cx))).await;
        assert!(early.is_pending(), "the picture is still being read");
        team.control.bots().change(&team.ids["Ada"], |bot| {
            bot.home = Some(chat.clone());
        });
        go_on.send(()).unwrap();
        assert!(handed.await.is_none());
        taken.await.unwrap().unwrap();
        assert_eq!(team.mailed(&tab).len(), 1, "the home chat hears nothing");
        // The room asks it anew in another chat, with its picture.
        team.until("another chat", |team| team.thread("Ada") != chat)
            .await;
        team.working(&["Ada"], 1).await;
        assert!(team.questions("Ada")[0].contains("Owner: two"));
        assert_eq!(team.pictures("Ada")[0], ["plan.png"]);
        assert_eq!(team.mailed(&tab).len(), 1);
    });
}

fn with_folder(path: &str, request: &str) -> crate::agentctl::service::work::room_runs::MemberPost {
    use crate::agentctl::journal::rooms::MemberFiles;
    use crate::agentctl::service::work::room_runs::MemberPost;
    MemberPost {
        id: Some("folder-post".into()),
        files: Some(MemberFiles {
            paths: vec![path.into()],
            sender: None,
            receipt: None,
            kept_sender: None,
            owner: None,
            omitted: Default::default(),
            request: request.into(),
            targets: BTreeMap::new(),
        }),
        ..Default::default()
    }
}

#[tokio::test]
async fn a_member_folder_goes_only_with_the_addressed_task_and_stays_private_on_retry() {
    use crate::agentctl::service::work::room_runs::Said;

    let root = Scratch::new();
    let team = Team::new(&root, &["Ada", "Bo", "Cy"]).await;
    let folder = PathBuf::from(team.control.bot_named("Ada").unwrap().folder)
        .canonicalize()
        .unwrap()
        .join("private-folder");
    std::fs::create_dir(&folder).unwrap();
    let path = folder.to_str().unwrap();
    team.post("@Ada check").await;
    team.working(&["Ada"], 1).await;
    let ada = team.control.room_members_of(&team.record()).remove(0);
    let post = |request| {
        team.control.member_post(
            &team.room,
            &ada,
            "Ready.\n\n@Bo take this",
            Said::Answer(1),
            with_folder(path, request),
        )
    };
    assert_eq!(post("same").unwrap().len(), 1);
    assert!(post("same").unwrap().is_empty());
    assert!(post("changed").is_err());
    team.working(&["Bo"], 1).await;
    let record = team.record();
    assert_eq!(record.messages.len(), 3);
    assert!(record.messages[1].member_files.is_none());
    assert_eq!(
        record.messages[2].member_files.as_ref().unwrap().paths,
        [path]
    );
    assert_eq!(
        record.messages[2].member_files.as_ref().unwrap().targets,
        BTreeMap::from([(team.ids["Bo"].clone(), None)])
    );
    assert_eq!(team.questions("Bo")[0].matches("private-folder").count(), 1);
    for view in [team.control.rooms_view(), team.control.bots_share()] {
        assert!(!view.to_string().contains("private-folder"));
        assert!(!view.to_string().contains("memberFiles"));
    }
    let saved: RoomRecord = serde_json::from_value(json!(record)).unwrap();
    assert_eq!(saved, record);
    team.says("Ada", "Posted.").await;
    team.says("Bo", "@Cy see previous").await;
    team.working(&["Cy"], 1).await;
    assert!(!team.questions("Cy")[0].contains("private-folder"));
    team.says("Cy", "NO_REPLY").await;
    assert!(
        team.control
            .rooms()
            .export_room(&team.room)
            .unwrap_err()
            .contains("attachments")
    );
    team.command(json!({"action":"roomDelete", "id":team.room}))
        .await;
    assert!(folder.is_dir());
}

#[tokio::test]
async fn a_stopped_member_cannot_attach_a_late_answer_or_trigger_a_report() {
    use crate::agentctl::service::work::room_runs::Said;

    let root = Scratch::new();
    let team = Team::new(&root, &["Ada", "Bo"]).await;
    team.post("@Bo check").await;
    team.working(&["Bo"], 1).await;
    let bo = team.control.room_members_of(&team.record()).remove(1);
    team.command(json!({"action":"roomStop","id":team.room}))
        .await;
    assert!(
        team.control
            .member_post(
                &team.room,
                &bo,
                "@Ada done",
                Said::Answer(1),
                with_folder(root.0.to_str().unwrap(), "late")
            )
            .is_err()
    );
    assert_eq!(team.record().messages.len(), 1);
    assert!(team.questions("Ada").is_empty());
}

#[tokio::test]
async fn a_member_folder_report_cannot_move_to_a_different_leader_before_the_turn_ends() {
    use crate::agentctl::service::work::room_runs::Said;

    let root = Scratch::new();
    let team = Team::new(&root, &["Ada", "Bo", "Cy"]).await;
    team.post("@Bo check").await;
    team.working(&["Bo"], 1).await;
    let bo = team.control.room_members_of(&team.record()).remove(1);
    team.control
        .member_post(
            &team.room,
            &bo,
            "Done.",
            Said::Answer(1),
            with_folder(&team.control.bot_named("Bo").unwrap().folder, "report"),
        )
        .unwrap();
    let files = team.last().member_files.unwrap();
    assert_eq!(
        files.targets,
        BTreeMap::from([(team.ids["Ada"].clone(), None)])
    );
    team.update(json!({"replyMode":format!("bot:{}",team.ids["Cy"])}))
        .await;
    team.says("Bo", "Posted.").await;
    team.until("changed leader", |team| {
        team.last()
            .turns
            .first()
            .is_some_and(|turn| turn.state == "failed")
    })
    .await;
    assert!(team.questions("Cy").is_empty());
    assert_eq!(team.last().member_files, Some(files));
}

#[tokio::test]
async fn a_queued_member_folder_is_checked_again_before_its_mail_is_handed_over() {
    use crate::agentctl::service::work::room_runs::Said;

    let root = Scratch::new();
    let team = Team::new(&root, &["Ada", "Bo"]).await;
    let work = PathBuf::from(team.control.bot_named("Ada").unwrap().folder);
    let folder = work.canonicalize().unwrap().join("queued-folder");
    std::fs::create_dir(&folder).unwrap();
    let ada = team.control.room_members_of(&team.record()).remove(0);
    let gate = team.control.room_gate(&team.room, &team.ids["Bo"]);
    let held = gate.lock().await;
    team.control
        .member_post(
            &team.room,
            &ada,
            "@Bo inspect",
            Said::Unasked,
            with_folder(folder.to_str().unwrap(), "queued"),
        )
        .unwrap();
    std::fs::rename(&folder, work.join("saved")).unwrap();
    std::fs::write(&folder, b"not a directory").unwrap();
    drop(held);
    team.until("folder changed", |team| {
        team.last().turns[0].state == "failed"
    })
    .await;
    assert!(team.questions("Bo").is_empty());
    let post = team.last();
    assert_eq!(post.text, "@Bo inspect");
    assert!(post.member_files.is_some());
    assert!(
        !post.turns[0]
            .error
            .as_deref()
            .unwrap()
            .contains("queued-folder")
    );
}

#[tokio::test]
async fn an_unconfirmed_folder_keeps_the_post_without_delivering_text_or_retrying() {
    use crate::agentctl::service::work::room_runs::Said;

    let root = Scratch::new();
    let team = Team::new(&root, &["Ada", "Bo"]).await;
    let work = PathBuf::from(team.control.bot_named("Ada").unwrap().folder);
    let folder = work.canonicalize().unwrap().join("unconfirmed");
    std::fs::create_dir(&folder).unwrap();
    let ada = team.control.room_members_of(&team.record()).remove(0);
    let post = || {
        team.control.member_post(
            &team.room,
            &ada,
            "@Bo inspect",
            Said::Unasked,
            with_folder(folder.to_str().unwrap(), "unconfirmed"),
        )
    };
    assert_eq!(post().unwrap().len(), 1);
    team.until("receipt missing", |team| {
        team.last().turns[0].state == "failed"
    })
    .await;
    assert!(post().unwrap().is_empty());
    team.settles().await;
    let saved = team.last();
    assert_eq!(team.record().messages.len(), 1);
    assert!(
        saved.turns[0]
            .error
            .as_deref()
            .unwrap()
            .contains("did not confirm")
    );
    assert_eq!(
        saved.member_files.unwrap().paths,
        [folder.to_str().unwrap()]
    );
    assert!(team.questions("Bo").is_empty());
    let asked = team.asked.lock().unwrap();
    let checks: Vec<_> = asked
        .iter()
        .filter(|(method, _)| method == "folderHeld")
        .collect();
    assert_eq!(checks.len(), 1);
    assert_eq!(checks[0].1["expected"]["sessionPath"], team.thread("Bo"));
    assert_eq!(checks[0].1["copied"], false);
    assert_eq!(checks[0].1["file"], false);
}

#[tokio::test]
async fn a_group_folder_tool_post_opens_only_the_named_members_first_room_chat() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada", "Bo", "Cy"]).await;
    let ada = team.home("Ada").await;
    let unrelated = team.home("Cy").await;
    let folder = PathBuf::from(team.control.bot_named("Ada").unwrap().folder).join("docs");
    std::fs::create_dir(&folder).unwrap();
    assert!(team.record().threads.is_empty());
    let post = json!({"action":"post","room":team.room,"text":"@Bo inspect","request_id":"first",
        "attachments":[{"path":"docs"}]});
    let parsed = crate::agentctl::service::desktop::args::parse(
        &json!({"tool":"momo_room","args":post,"loose":true}),
    );
    assert_eq!(parsed["ok"], true, "{parsed}");
    team.tool(&ada, parsed["args"].clone()).await;
    team.working(&["Bo"], 1).await;
    team.tool(&ada, post.clone()).await;
    assert_eq!(team.record().threads.len(), 1);
    assert!(team.mailed(&tab_id(&unrelated)).is_empty());
    assert!(team.mailed(&tab_id(&ada)).is_empty());
    assert_eq!(team.questions("Bo").len(), 1);
    let path = folder.canonicalize().unwrap();
    assert!(team.questions("Bo")[0].contains(&json!(path).to_string()));
    let mut invalid = post;
    invalid["attachments"] = json!([{"path":"../elsewhere"}]);
    team.room_error(&ada, invalid).await;
    assert_eq!(team.record().last_seq, 1);
    team.says("Bo", "NO_REPLY").await;
}

#[tokio::test]
async fn owner_group_folder_is_bound_to_the_picked_directory_draft_and_members() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada", "Bo", "Cy"]).await;
    let path = root.0.canonicalize().unwrap().join("owner-private");
    std::fs::create_dir(&path).unwrap();
    let draft = json!({"action":"roomFolderPlan","id":team.room,"text":"@Bo inspect","messageId":"owner-1"});
    let plan = team.control.bots_command(draft.clone()).await.unwrap();
    assert_eq!(plan["remote"], false);
    let pick = || {
        AgentControl::room_folder_selection(
            plan["plan"].as_str().unwrap(),
            path.clone(),
            crate::fs::disk::directory_identity(&path).unwrap(),
        )
    };
    let mut post = draft;
    post["action"] = json!("roomPost");
    post["folderPlan"] = plan["plan"].clone();
    post["folders"] = json!([{"selectionId":pick()}]);
    for (field, value) in [
        ("text", json!("@Cy inspect")),
        ("messageId", json!("other")),
        ("folders", json!([{"path":path}])),
        ("folders", json!([{"selectionId":"unknown"}])),
        ("folders", json!([])),
    ] {
        let mut other = post.clone();
        other[field] = value;
        assert!(team.control.bots_command(other).await.is_err(), "{field}");
    }
    std::fs::rename(&path, root.0.join("before")).unwrap();
    std::fs::create_dir(&path).unwrap();
    assert!(team.control.bots_command(post.clone()).await.is_err());
    assert_eq!(team.record().last_seq, 0);
    post["folders"] = json!([{"selectionId":pick()}]);
    post["uploader"] = json!(LOCAL_DEVICE);
    post["attachments"] = json!([{"path":upload(&root.0,LOCAL_DEVICE,"extra.png",b"png").await}]);
    let state = team.control.bots_command(post.clone()).await.unwrap();
    assert!(!state.to_string().contains("owner-private"));
    team.working(&["Bo"], 1).await;
    team.control.bots_command(post.clone()).await.unwrap();
    assert_eq!(team.record().last_seq, 1);
    assert!(team.questions("Ada").is_empty() && team.questions("Cy").is_empty());
    assert_eq!(team.questions("Bo").len(), 1);
    assert!(team.questions("Bo")[0].contains("owner-private"));
    assert_eq!(team.pictures("Bo")[0], ["extra.png"]);
    post["text"] = json!("@Cy inspect");
    assert!(team.control.bots_command(post).await.is_err());
    team.says("Bo", "NO_REPLY").await;
}
