//! The owner's recall of a paired worker's result through the whole service: the item store fences the dispatch,
//! the test transport stands in for the execution host's `host.item.artifact` (its core's export of the
//! worktree), and the owner's `BOTS_COMMAND` artifact actions list, share and revoke.

use base64::Engine;
use sha2::{Digest, Sha256};

use super::*;
use crate::remotebytes::artifact::{blob_path, export, incoming_dir};

const HOST: &str = "host-B";
const PEER: &str = "peer-C";

fn key(c: char) -> String {
    c.to_string().repeat(32)
}

fn sha(bytes: &[u8]) -> String {
    crate::hex(&Sha256::digest(bytes))
}

/// What the execution host's receipt holds: the item, generation and effect key it answers for.
type Holder = Arc<Mutex<(String, u64, String)>>;
/// Run on the owner while the host answers the part at this offset (the owner reopening the item meanwhile).
type During = Arc<Mutex<Option<(u64, Box<dyn Fn() + Send>)>>>;

fn host_answer(
    tree: std::path::PathBuf,
    holder: Holder,
    during: During,
) -> impl Fn(&str, &Value) -> Option<Value> + Send + 'static {
    move |method, args| {
        if method != "peerRequestOverride" || args["method"] != "host.item.artifact" {
            return None;
        }
        assert_eq!(args["device"], HOST);
        assert_eq!(args["timeoutMs"], 60_000);
        let args = &args["params"];
        assert!(args["itemTab"].as_str().unwrap().starts_with("item-"));
        let offset = args["offset"].as_u64().unwrap();
        if let Some((at, run)) = during.lock().unwrap().as_ref()
            && *at == offset
        {
            run();
        }
        let (item, generation, effect_key) = holder.lock().unwrap().clone();
        // Small parts, so a transfer takes several requests.
        let read = export(&tree, args["path"].as_str().unwrap(), offset, 8).ok()?;
        Some(json!({
            "item": item, "generation": generation, "effectKey": effect_key,
            "size": read.size, "sha256": read.sha256, "offset": read.offset,
            "dataBase64": base64::engine::general_purpose::STANDARD.encode(read.bytes),
        }))
    }
}

fn hold(ctl: &AgentControl, item: &str, generation: u64, effect: &str, released: bool) {
    let work = serde_json::from_value(json!({"generation":generation,"requestedBy":"/s/bot.jsonl",
        "effectKey":effect,"acceptedTab":format!("item-{effect}"),"session":"/h/work.jsonl",
        "device":HOST,"released":released}))
    .unwrap();
    ctl.items().commit_work(item, work).unwrap();
}

async fn command(ctl: &AgentControl, request: Value) -> Result<Value, String> {
    ctl.bots_command(request).await.map_err(|error| {
        let code = match &error {
            crate::agentctl::service::fail::Fail::Other {
                code: Some(code), ..
            } => code.clone(),
            _ => "tool".into(),
        };
        format!("{code}: {}", error.message())
    })
}

#[tokio::test]
async fn a_recalled_result_matches_the_host_hash_is_fenced_by_the_item_and_a_revoke_refuses_the_peer()
 {
    let root = Scratch::new();
    let files = bot_files(&root);
    let tree = root.0.join("host-tree");
    std::fs::create_dir_all(tree.join("out")).unwrap();
    let body = b"worker result across machines\n".repeat(4);
    std::fs::write(tree.join("out/result.md"), &body).unwrap();
    std::fs::write(root.0.join("host-secret"), b"secret").unwrap();
    let holder: Holder = Arc::new(Mutex::new((String::new(), 1, key('a'))));
    let during: During = Arc::new(Mutex::new(None));
    let (ctl, _, board) = ada_in(
        &root,
        &files,
        Mails::default(),
        host_answer(tree.clone(), holder.clone(), during.clone()),
    )
    .await;
    let mut world = bot_world(&ctl.bot_named("Ada").unwrap().folder);
    world["devices"] = json!([
        {"id":HOST,"name":"B","state":"online"},
        {"id":PEER,"name":"C","state":"online"},
    ]);
    crate::ports::apply_state(ctl.host.port(), 1, &world.to_string()).unwrap();
    let added = ctl
        .run(
            "bot1",
            "momo_item",
            json!({"action":"add", "title":"Report"}),
            None,
        )
        .await;
    assert!(!added.is_error, "{}", added.text);
    let item = ctl.items().find(&board, "#1").unwrap().unwrap().id.clone();
    holder.lock().unwrap().0 = item.clone();
    let store = root.0.join("paired-artifacts");
    let recall = |path: &str| json!({"action":"artifactRecall","id":item,"path":path});

    // No worker yet.
    let refused = command(&ctl, recall("out/result.md")).await.unwrap_err();
    assert!(refused.starts_with("artifact_stale"), "{refused}");

    hold(&ctl, &item, 1, &key('a'), false);
    let kept = command(&ctl, recall("out/result.md")).await.unwrap();
    let artifact = &kept["artifact"];
    let on_host = export(&tree, "out/result.md", 0, 1)
        .unwrap()
        .sha256
        .unwrap();
    assert_eq!(artifact["sha256"], on_host);
    assert_eq!(artifact["sha256"], sha(&body));
    assert_eq!(artifact["size"], body.len());
    assert_eq!(
        (
            &artifact["device"],
            &artifact["generation"],
            &artifact["dispatch"]
        ),
        (&json!(HOST), &json!(1), &json!(key('a')))
    );
    let id = artifact["id"].as_str().unwrap().to_owned();
    assert_eq!(std::fs::read(blob_path(&store, &on_host)).unwrap(), body);

    // A path outside the worker's worktree never leaves the host.
    for path in ["../host-secret", "/etc/passwd", "out/../../host-secret"] {
        let refused = command(&ctl, recall(path)).await.unwrap_err();
        assert!(refused.starts_with("artifact_denied"), "{refused}");
    }

    // The owner's listing, preview and share; the peer reads the same hash.
    let listed = command(&ctl, json!({"action":"artifacts","id":item}))
        .await
        .unwrap();
    assert_eq!(listed["artifacts"][0]["dispatchState"], "active");
    let preview = command(&ctl, json!({"action":"artifactPreview","artifact":id}))
        .await
        .unwrap();
    assert_eq!(preview["text"], String::from_utf8(body.clone()).unwrap());
    assert!(
        command(
            &ctl,
            json!({"action":"artifactShare","artifact":id,"device":"nobody"})
        )
        .await
        .is_err()
    );
    command(
        &ctl,
        json!({"action":"artifactShare","artifact":id,"device":PEER}),
    )
    .await
    .unwrap();
    let read = ctl.read_shared_artifact(PEER, &id).unwrap();
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(read["dataBase64"].as_str().unwrap())
        .unwrap();
    assert_eq!(sha(&bytes), on_host);
    assert!(ctl.read_shared_artifact(HOST, &id).is_err());

    // Recall: the peer is refused at once.
    let revoked = command(&ctl, json!({"action":"artifactRevoke","artifact":id}))
        .await
        .unwrap();
    assert!(revoked["artifact"]["revoked"].is_number());
    let error = ctl.read_shared_artifact(PEER, &id).unwrap_err();
    assert!(error.message().contains("revoked"), "{}", error.message());
    assert!(!blob_path(&store, &on_host).exists());

    // The owner reopens the item while the old result's parts are still coming: the late result is refused.
    std::fs::write(
        tree.join("out/late.md"),
        b"a late result that must never land",
    )
    .unwrap();
    let (owner, reopen_item) = (Arc::downgrade(&ctl.0), item.clone());
    *during.lock().unwrap() = Some((
        8,
        Box::new(move || {
            let ctl = AgentControl(owner.upgrade().unwrap());
            hold(&ctl, &reopen_item, 2, &key('b'), false);
        }),
    ));
    let refused = command(&ctl, recall("out/late.md")).await.unwrap_err();
    assert!(refused.starts_with("artifact_stale"), "{refused}");
    assert!(refused.contains("superseded by generation 2"), "{refused}");
    *during.lock().unwrap() = None;
    let listed = command(&ctl, json!({"action":"artifacts","id":item}))
        .await
        .unwrap();
    assert_eq!(listed["artifacts"].as_array().unwrap().len(), 1, "{listed}");
    assert_eq!(listed["artifacts"][0]["dispatchState"]["superseded"], 2);

    // A host still answering for the old generation is refused too.
    let refused = command(&ctl, recall("out/late.md")).await.unwrap_err();
    assert!(refused.starts_with("artifact_stale"), "{refused}");
    // Once the host holds generation 2, its result lands.
    *holder.lock().unwrap() = (item.clone(), 2, key('b'));
    let fresh = command(&ctl, recall("out/late.md")).await.unwrap();
    assert_eq!(fresh["artifact"]["generation"], 2);

    // Released (cancelled): nothing more comes in.
    hold(&ctl, &item, 2, &key('b'), true);
    let refused = command(&ctl, recall("out/result.md")).await.unwrap_err();
    assert!(refused.starts_with("artifact_stale"), "{refused}");
    assert_eq!(std::fs::read_dir(incoming_dir(&store)).unwrap().count(), 0);
    ctl.host.port().close();
}
