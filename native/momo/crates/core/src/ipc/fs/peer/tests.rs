use super::*;
use base64::engine::general_purpose::STANDARD;

pub(super) struct HostFn<F>(pub(super) F);

impl<F, R> Host for HostFn<F>
where
    F: Fn(String, Value, u64) -> R,
    R: Future<Output = Result<Value, Value>>,
{
    async fn shown(&self) -> Result<(), Fault> {
        Ok(())
    }

    async fn request(&self, method: &str, params: Value, timeout: u64) -> Result<Value, Value> {
        (self.0)(method.into(), params, timeout).await
    }

    fn knows(&self, code: &str) -> bool {
        matches!(code, "file_too_large" | "file_not_found" | "not_a_file")
    }
}

pub(super) fn slice(bytes: &[u8], size: u64) -> Value {
    json!({"ok":true,"data":STANDARD.encode(bytes),"mime":"application/octet-stream","size":size,"truncated":false})
}

#[tokio::test]
async fn decode_validates_binary_replies_and_only_forwards_known_codes_and_fields() {
    let host = HostFn(|_, p, _| std::future::ready(Ok(p)));
    let good = slice(&[0, 1, 2], 3);
    let read = |v| read_bytes(&host, Read::Binary.method(), v);
    let (mut meta, bytes) = read(good.clone()).await.unwrap();
    assert_eq!(bytes, [0, 1, 2]);
    assert!(meta.get("data").is_none());
    meta["data"] = json!("AAEC");
    assert_eq!(meta, good);
    let mut dated = good.clone();
    dated["mtimeMs"] = json!(1_700_000_000_123.5);
    let (meta, _) = read(dated).await.unwrap();
    assert_eq!(meta["mtimeMs"], 1_700_000_000_123.5);
    let mut newer = good.clone();
    newer["code"] = json!("from_a_newer_host");
    newer["extra"] = json!("extra");
    let (meta, _) = read(newer).await.unwrap();
    assert!(meta.get("code").is_none());
    assert!(meta.get("extra").is_none());
    for (key, v) in [
        ("data", json!("AA=C")),
        ("data", json!("AAE")),
        ("data", json!({})),
        ("size", json!(-1)),
        ("size", json!(1.23)),
        ("size", json!(1u64 << 53)),
        ("mime", json!("x".repeat(256))),
        ("ok", Value::Null),
        ("code", json!(false)),
        ("error", json!(5)),
        ("mtimeMs", json!("yesterday")),
    ] {
        let mut bad = good.clone();
        bad[key] = v;
        assert_eq!(read(bad).await.unwrap_err(), protocol("host.fs.readBinary"));
    }
    assert_eq!(
        read(Value::Null).await.unwrap_err(),
        protocol("host.fs.readBinary")
    );
}

#[tokio::test]
async fn the_trusted_attachment_ignores_a_supplied_folder_and_respects_cancellation() {
    use crate::server::{Call, Events, Registry, Scope};
    let mut registry = Registry::default();
    register(&mut registry);
    let upload = registry.get("fs.uploadPeer").unwrap();
    for cancelled in [false, true] {
        let scope = Scope::detached();
        if cancelled {
            scope.cancel();
        }
        let reply = upload(Call {
            params: serde_json::value::to_raw_value(&json!({
                "device":"not-paired-for-files","tab":"other","cwd":"/project","name":"report.pdf"
            }))
            .unwrap(),
            bin: Some(vec![1, 2, 3]),
            scope,
            events: Events::capture().0,
        })
        .await
        .unwrap();
        let result: Value = serde_json::from_str(reply.result.get()).unwrap();
        assert_eq!(result["ok"], false);
        if cancelled {
            assert!(result.get("code").is_none());
        } else {
            assert_eq!(result["code"], "unknown_tab");
        }
    }
}

#[tokio::test]
async fn a_missing_tab_stops_requests_before_the_link_and_returns_an_empty_binary_tail() {
    let ctx = IpcContext {
        caller: serde_json::from_value(json!({"key":"w0"})).unwrap(),
        user_data: None,
    };
    let failure = Read::Binary.failure(Fault::new("unknown_tab", "Tab not found"));
    let (meta, bytes) = read(
        &ctx,
        "device",
        "tab",
        Read::Binary,
        json!({"path":"doc"}),
        failure.clone(),
    )
    .await
    .unwrap();
    assert_eq!(meta.unwrap(), failure);
    assert_eq!(bytes.unwrap(), Vec::<u8>::new());
    assert_eq!(
        save(&ctx, "device", "tab", "doc").await.unwrap().0.unwrap()["code"],
        "unknown_tab"
    );
    assert_eq!(
        upload(&ctx, "device", "tab", "doc", &File::Held(vec![1]))
            .await
            .unwrap()["code"],
        "unknown_tab"
    );
}
