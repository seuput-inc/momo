use super::*;
use crate::ipc::fs::peer::tests::{HostFn, slice};
use momo_base::relock::Relock;
use std::fs;
use std::future::ready;
use std::sync::Mutex;
use tempfile::tempdir;

fn cannot_choose(_: String) -> std::future::Ready<Result<Option<String>, Fault>> {
    panic!("the save dialog must not open");
}

fn missing(code: &str, size: u64) -> Value {
    let mut meta = slice(&[], size);
    meta["ok"] = false.into();
    meta["code"] = code.into();
    meta["error"] = "File vanished".into();
    meta
}

fn destination(dir: &Path) -> String {
    dir.join("copy.bin").to_string_lossy().into_owned()
}

#[tokio::test]
async fn desktop_probes_before_the_dialog_and_streams_to_an_exclusive_temporary_file() {
    let dir = tempdir().unwrap();
    let dest = destination(dir.path());
    fs::write(&dest, b"original").unwrap();
    let bystander = format!("{dest}.momo-download");
    fs::write(&bystander, b"unrelated").unwrap();
    let calls = Mutex::new(vec![]);
    let source = (0..PROBE + PART + 1234)
        .map(|i| (i % 251) as u8)
        .collect::<Vec<_>>();
    let host = HostFn(|method: String, p: Value, timeout: u64| {
        assert_eq!(method, "host.fs.readRange");
        assert_eq!(timeout, 60_000);
        let offset = p["offset"].as_u64().unwrap() as usize;
        let length = p["length"].as_u64().unwrap() as usize;
        calls.relock().push((offset, length));
        if offset > 0 {
            assert_eq!(fs::read(&dest).unwrap(), b"original");
            let files = fs::read_dir(dir.path())
                .unwrap()
                .flatten()
                .map(|e| e.file_name().into_string().unwrap())
                .collect::<Vec<_>>();
            assert_eq!(files.len(), 3);
            assert!(files.iter().any(|name| {
                name.strip_prefix("copy.bin.")
                    .and_then(|s| s.strip_suffix(".momo-download"))
                    .is_some_and(|id| id.len() == 8 && id.bytes().all(|b| b.is_ascii_hexdigit()))
            }));
        }
        ready(Ok(slice(
            &source[offset..(offset + length).min(source.len())],
            source.len() as u64,
        )))
    });
    let (value, tail) = save_with(&host, false, r"C:\folder\report.bin", |name| {
        assert_eq!(name, "report.bin");
        assert_eq!(*calls.relock(), [(0, PROBE)]);
        ready(Ok(Some(dest.clone())))
    })
    .await
    .unwrap();
    assert_eq!(value.unwrap(), json!({"ok":true,"savedTo":dest}));
    assert!(tail.is_none());
    assert_eq!(
        *calls.relock(),
        [(0, PROBE), (PROBE, PART), (PROBE + PART, 1234)]
    );
    assert_eq!(fs::read(&dest).unwrap(), source);
    assert_eq!(fs::read(&bystander).unwrap(), b"unrelated");
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
}

#[tokio::test]
async fn pages_request_full_parts_without_a_dialog_and_get_an_exact_binary_tail() {
    let source = vec![127; PART + 1];
    let calls = Mutex::new(vec![]);
    let host = HostFn(|_: String, p: Value, _| {
        let offset = p["offset"].as_u64().unwrap() as usize;
        let length = p["length"].as_u64().unwrap() as usize;
        calls.relock().push((offset, length));
        ready(Ok(slice(
            &source[offset..offset + length],
            source.len() as u64,
        )))
    });
    let (meta, bytes) = save_with(&host, true, "file", cannot_choose).await.unwrap();
    assert_eq!(*calls.relock(), [(0, PART), (PART, 1)]);
    assert_eq!(meta.unwrap()["data"], json!({"$binRef":[0,source.len()]}));
    assert_eq!(bytes.unwrap(), source);
}

#[tokio::test]
async fn failed_or_changed_parts_never_publish_a_partial_copy() {
    let dir = tempdir().unwrap();
    let dest = destination(dir.path());
    fs::write(&dest, b"original").unwrap();
    for next in [
        Err(json!({"code":"remote_offline","error":"The link dropped"})),
        Ok(missing("file_not_found", 10)),
        Ok(slice(&[2], 11)),
        Ok(slice(&[], 10)),
        Ok(slice(&[0; 10], 10)),
    ] {
        let host = HostFn(|_: String, p: Value, _| {
            ready(if p["offset"] == 0 {
                Ok(slice(&[1], 10))
            } else {
                next.clone()
            })
        });
        for page in [true, false] {
            let (meta, bytes) = save_with(&host, page, "file", |_| ready(Ok(Some(dest.clone()))))
                .await
                .unwrap();
            let meta = meta.unwrap();
            assert_eq!(meta["ok"], false);
            if let Some(code) = next.as_ref().unwrap_or_else(|e| e).get("code") {
                assert_eq!(&meta["code"], code);
            }
            assert_eq!(bytes, page.then(Vec::new));
            if page {
                assert_eq!(meta["size"], 10);
            }
        }
        assert_eq!(fs::read(&dest).unwrap(), b"original");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}

#[tokio::test]
async fn limits_refusals_and_cancellation_precede_any_write() {
    let dir = tempdir().unwrap();
    let dest = destination(dir.path());
    for page in [true, false] {
        let cap = if page {
            workspace::BINARY_MAX
        } else {
            DESKTOP_MAX
        };
        for (response, code) in [
            (slice(&[0], cap + 1), "file_too_large"),
            (missing("not_a_file", 0), "not_a_file"),
        ] {
            let host = HostFn(|_, _, _| ready(Ok(response.clone())));
            let (meta, _) = save_with(&host, page, "file", cannot_choose).await.unwrap();
            assert_eq!(meta.unwrap()["code"], code);
        }
    }
    let host = HostFn(|_, _, _| ready(Ok(slice(&[0], DESKTOP_MAX))));
    for (path, expected) in [
        ("/on/host/report.txt", "report.txt"),
        ("/here/dir/", "dir"),
        ("plain", "plain"),
    ] {
        let (meta, _) = save_with(&host, false, path, |name| {
            assert_eq!(name, expected);
            ready(Ok(None))
        })
        .await
        .unwrap();
        assert_eq!(meta.unwrap(), json!({"ok":false,"cancelled":true}));
    }
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    let empty = HostFn(|_, _, _| ready(Ok(slice(&[], 0))));
    let save = |to| save_with(&empty, false, "file", move |_| ready(Ok(Some(to))));
    assert_eq!(
        save(format!("{dest}/missing")).await.unwrap().0.unwrap()["ok"],
        false
    );
    assert_eq!(save(dest.clone()).await.unwrap().0.unwrap()["ok"], true);
    assert_eq!(fs::metadata(&dest).unwrap().len(), 0);
}

#[tokio::test]
async fn old_hosts_get_one_whole_read_or_an_update_message() {
    let dir = tempdir().unwrap();
    let dest = destination(dir.path());
    for page in [true, false] {
        for (whole, expected) in [
            (slice(b"data", 4), None),
            (missing("file_too_large", 500), Some("unsupported")),
            (missing("file_not_found", 0), Some("file_not_found")),
        ] {
            let calls = Mutex::new(vec![]);
            let host = HostFn(|method: String, _, _| {
                calls.relock().push(method.clone());
                ready(if method == "host.fs.readRange" {
                    Err(json!({"code":"unsupported"}))
                } else {
                    Ok(whole.clone())
                })
            });
            let (meta, bytes) = save_with(&host, page, "file", |_| {
                assert!(!page && expected.is_none());
                ready(Ok(Some(dest.clone())))
            })
            .await
            .unwrap();
            let meta = meta.unwrap();
            assert_eq!(*calls.relock(), ["host.fs.readRange", "host.fs.readBinary"]);
            assert_eq!(meta["code"].as_str(), expected);
            if expected == Some("unsupported") {
                assert!(meta["error"].as_str().unwrap().contains("Update Momo"));
            } else if expected.is_none() {
                assert_eq!(meta["ok"], true);
                assert_eq!(bytes.unwrap_or_else(|| fs::read(&dest).unwrap()), b"data");
            }
        }
    }
}
