//! `web/store.rs`' methods over the core's own server loop (`server::serve`): what main sends on the wire and what the
//! file says after, the input's end flushing what was pushed. The store's own tests are `momo-remote`'s
//! (`web/store_tests.rs`); these need this crate's server.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, ReadHalf, WriteHalf};

use crate::server::Registry;
use crate::web::devices::{Device, Devices, NewDevice};
use crate::web::store::{BLOCKS_FILE, DEVICES_FILE, FileDevices, SECRET_FILE, register};

fn scratch(name: &str) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "momo-web-store-{name}-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// The rows captured from the TypeScript stores (`momo-remote`'s `web/testdata/web-stores-typescript.json`).
fn captured() -> Value {
    serde_json::from_str(include_str!(
        "../../remote/src/web/testdata/web-stores-typescript.json"
    ))
    .unwrap()
}

fn text(value: &Value, key: &str) -> String {
    value[key].as_str().unwrap().to_owned()
}

fn parse(text: &str) -> Value {
    serde_json::from_str(text).unwrap()
}

fn phone(name: &str) -> NewDevice {
    NewDevice {
        name: name.into(),
        user_agent: "Mozilla/5.0 (iPhone)".into(),
        tailscale_login: Some("me@example.com".into()),
        node_id: Some("nPHONE1".into()),
        public_key: None,
        grants: crate::web::devices::DEFAULT_GRANTS
            .iter()
            .map(|g| (*g).to_owned())
            .collect(),
    }
}

fn on_disk(dir: &Path, file: &str) -> Value {
    parse(&std::fs::read_to_string(dir.join(file)).unwrap())
}

struct Session {
    lines: BufReader<ReadHalf<DuplexStream>>,
    input: WriteHalf<DuplexStream>,
    server: tokio::task::JoinHandle<std::io::Result<()>>,
}

async fn start() -> Session {
    let mut registry = Registry::default();
    register(&mut registry);
    let (client, server_io) = tokio::io::duplex(1 << 20);
    let (server_read, server_write) = tokio::io::split(server_io);
    let server = tokio::spawn(crate::server::serve(server_read, server_write, registry));
    let (client_read, input) = tokio::io::split(client);
    let mut lines = BufReader::new(client_read);
    let mut ready = String::new();
    lines.read_line(&mut ready).await.unwrap();
    assert!(ready.contains("\"event\":\"ready\""), "{ready}");
    Session {
        lines,
        input,
        server,
    }
}

impl Session {
    async fn send(&mut self, line: Value) {
        self.input
            .write_all(format!("{line}\n").as_bytes())
            .await
            .unwrap();
    }

    /// The next frame, past the disk-full list every main connection hears first.
    async fn next(&mut self) -> Value {
        loop {
            let mut line = String::new();
            self.lines.read_line(&mut line).await.unwrap();
            let frame = parse(&line);
            if !crate::disk::full::is_state(&frame) {
                return frame;
            }
        }
    }

    async fn finish(mut self) {
        self.input.shutdown().await.unwrap();
        drop(self.input);
        self.server.await.unwrap().unwrap();
    }
}

#[tokio::test]
async fn open_gives_the_snapshot_pushes_are_answered_with_events_and_flush_waits_for_the_disk() {
    let dir = scratch("wire");
    let ud = dir.to_string_lossy().into_owned();
    let fixture = captured();
    std::fs::write(dir.join(DEVICES_FILE), text(&fixture, "devices")).unwrap();
    std::fs::write(dir.join(BLOCKS_FILE), text(&fixture, "blocks")).unwrap();
    let mut session = start().await;
    session
        .send(json!({"id": 1, "method": "web.devices.open", "params": {"userData": ud}}))
        .await;
    let opened = session.next().await;
    assert_eq!(opened["id"], 1);
    let result = &opened["result"];
    assert_eq!(result["devices"]["list"].as_array().unwrap().len(), 3);
    assert_eq!(result["blocks"]["list"].as_array().unwrap().len(), 3);
    assert_eq!(
        (
            result["devices"]["ack"].clone(),
            result["blocks"]["ack"].clone()
        ),
        (json!(0), json!(0))
    );
    let a = text(&fixture["ids"], "a");
    // Pushes: no answer frame, one event each, in the order sent.
    for (seq, name) in [(1, "One"), (2, "Two")] {
        session.send(json!({"push": "web.devices.rename", "params": {"userData": ud, "seq": seq, "deviceId": a, "name": name}})).await;
    }
    session.send(json!({"push": "web.blocks.add", "params": {"userData": ud, "seq": 1, "scope": "login", "key": "Kim@Example.com", "name": "Kim", "tailscaleLogin": null, "now": 77}})).await;
    session.send(json!({"push": "web.devices.setUiPrefs", "params": {"userData": ud, "seq": 3, "deviceId": a, "uiPrefs": {"theme": "light"}}})).await;
    session
        .send(json!({"push": "web.devices.nonsense", "params": {}}))
        .await;
    session
        .send(json!({"push": "web.devices.rename", "params": {"seq": "x"}}))
        .await;
    session
        .send(json!({"id": 2, "method": "web.devices.flush", "params": {"userData": ud}}))
        .await;
    let mut told = vec![];
    let flushed = loop {
        let frame = session.next().await;
        if frame["id"] == 2 {
            break frame;
        }
        told.push(frame);
    };
    assert_eq!(flushed["ok"], true);
    assert_eq!(
        told.iter()
            .map(|f| f["event"].as_str().unwrap())
            .collect::<Vec<_>>(),
        [
            "web.devices.changed",
            "web.devices.changed",
            "web.blocks.changed",
            "web.devices.changed"
        ]
    );
    let acks: Vec<_> = told
        .iter()
        .map(|f| f["data"]["ack"].as_u64().unwrap())
        .collect();
    assert_eq!(acks, [1, 2, 1, 3]);
    assert!(told.iter().all(|f| f["data"]["userData"] == ud.as_str()));
    // The flush answered after the last write: the file already says so.
    let on_disk_now = on_disk(&dir, DEVICES_FILE);
    assert_eq!(on_disk_now["devices"][0]["name"], "Two");
    assert_eq!(
        on_disk_now["devices"][2]["uiPrefs"],
        json!({}),
        "only the named device changed"
    );
    assert_eq!(
        on_disk_now["devices"][0]["uiPrefs"],
        json!({"theme": "light"})
    );
    let blocked = on_disk(&dir, BLOCKS_FILE);
    assert_eq!(blocked["blocked"][3]["id"], "login:kim@example.com");
    assert_eq!(blocked["blocked"][3]["blockedAt"], 77);
    session.finish().await;
}

#[tokio::test]
async fn the_input_ending_flushes_what_was_pushed_but_not_yet_written() {
    let dir = scratch("wire-eof");
    let ud = dir.to_string_lossy().into_owned();
    let fixture = captured();
    std::fs::write(dir.join(DEVICES_FILE), text(&fixture, "devices")).unwrap();
    let mut session = start().await;
    let id = text(&fixture["ids"], "b");
    for seq in 1..=50 {
        session.send(json!({"push": "web.devices.rename", "params": {"userData": ud, "seq": seq, "deviceId": id, "name": format!("n{seq}")}})).await;
    }
    session.finish().await;
    assert_eq!(on_disk(&dir, DEVICES_FILE)["devices"][1]["name"], "n50");
}

#[tokio::test]
async fn the_secret_request_answers_the_secret_the_file_holds() {
    let dir = scratch("wire-secret");
    let ud = dir.to_string_lossy().into_owned();
    let mut session = start().await;
    session
        .send(json!({"id": 1, "method": "web.secret", "params": {"userData": ud}}))
        .await;
    let answer = session.next().await;
    let secret = text(&answer["result"], "secret");
    assert_eq!(
        on_disk(&dir, SECRET_FILE),
        json!({"v": 1, "secret": secret})
    );
    session
        .send(json!({"id": 2, "method": "web.secret", "params": {"userData": ud}}))
        .await;
    assert_eq!(session.next().await["result"]["secret"], secret.as_str());
    session
        .send(json!({"id": 3, "method": "web.secret", "params": {}}))
        .await;
    assert_eq!(session.next().await["error"]["code"], "invalid_params");
    session.finish().await;
}

#[tokio::test]
async fn the_edge_and_main_change_one_list() {
    let dir = scratch("wire-shared");
    let ud = dir.to_string_lossy().into_owned();
    let mut session = start().await;
    session
        .send(json!({"id": 1, "method": "web.devices.open", "params": {"userData": ud}}))
        .await;
    session.next().await;
    // The edge's side, through the same objects `web.start` would hand it.
    let edge: Arc<dyn Devices> = FileDevices::open(&dir);
    let (device, _cookie): (Device, String) = edge.create(phone("Paired by the edge"), 5);
    let created = session.next().await;
    assert_eq!(created["event"], "web.devices.changed");
    assert_eq!(created["data"]["notify"], true);
    assert_eq!(
        created["data"]["devices"][0]["deviceId"],
        device.device_id.as_str()
    );
    session.send(json!({"push": "web.devices.revoke", "params": {"userData": ud, "seq": 1, "deviceId": device.device_id}})).await;
    assert_eq!(session.next().await["event"], "web.devices.revoked");
    let changed = session.next().await;
    assert_eq!(
        (
            changed["data"]["ack"].clone(),
            changed["data"]["notify"].clone()
        ),
        (json!(1), json!(false))
    );
    assert!(FileDevices::open(&dir).get(&device.device_id).is_none());
    session.finish().await;
    assert!(
        on_disk(&dir, DEVICES_FILE)["devices"]
            .as_array()
            .unwrap()
            .is_empty()
    );
}
