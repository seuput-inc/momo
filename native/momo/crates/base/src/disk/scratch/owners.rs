//! The tag's directory and session history share one synchronous owner. A spawn gets the
//! directory only after it exists and the sidebar and disk care can see its sessions.
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use serde_json::{Value, json};

use crate::disk::{deferred, tree};
use crate::fs::path::{host_join, resolve};
use crate::hub::{Kind, Outcome, params};

#[derive(Serialize, Deserialize)]
struct Record {
    tag: String,
    since: f64,
    sessions: Vec<String>,
}

#[derive(Default)]
struct Ledger {
    scratch: IndexMap<String, Record>,
    pending: Option<tokio::sync::oneshot::Sender<()>>,
}

fn key(path: &str) -> String {
    let normal = host_join(&[path]);
    if cfg!(windows) {
        normal.to_lowercase()
    } else {
        normal
    }
}

fn add_session(sessions: &mut Vec<String>, file: &str) -> bool {
    let wanted = key(file);
    if sessions.iter().any(|known| key(known) == wanted) {
        return false;
    }
    sessions.push(file.to_owned());
    true
}

impl Ledger {
    fn load(file: &Path) -> Self {
        let data = std::fs::read(file).ok();
        Self::decode(data.as_deref().unwrap_or_default())
    }

    fn decode(bytes: &[u8]) -> Self {
        let mut store = Self::default();
        let doc = serde_json::from_slice::<Value>(bytes).ok();
        if let Some(rows) = doc.as_ref().and_then(|v| v["scratch"].as_array()) {
            for row in rows {
                if let Ok(record) = Record::deserialize(row)
                    && super::is_tag(&record.tag)
                {
                    store.scratch.insert(record.tag.clone(), record);
                }
            }
        }
        store
    }

    fn delete_session(&mut self, file: &str, moved: &[String]) -> (Vec<&str>, bool) {
        let wanted = key(file);
        let mut emptied = Vec::new();
        let mut changed = false;
        for record in self.scratch.values_mut() {
            let before = record.sessions.len();
            record.sessions.retain(|known| key(known) != wanted);
            if record.sessions.len() != before {
                changed = true;
                for copy in moved {
                    add_session(&mut record.sessions, copy);
                }
                if record.sessions.is_empty() {
                    emptied.push(record.tag.as_str());
                }
            }
        }
        (emptied, changed)
    }

    fn records(&self) -> Vec<&Record> {
        self.scratch.values().collect()
    }

    fn save(&mut self, file: &Path) -> Value {
        let mut text = json!({ "scratch": self.records() }).to_string();
        text.push('\n');
        self.pending.take();
        let write = deferred::Write {
            file: file.into(),
            text: text.clone(),
            mode: Some(0o600),
            dir_mode: None,
        };
        match deferred::defer(write, |result| {
            if let Err(fault) = result {
                eprintln!(
                    "[session-scratch] scratch records not saved: {}",
                    fault.message
                );
            }
        }) {
            Ok(None) => Value::Null,
            Ok(cancel) => {
                self.pending = cancel;
                json!({ "text": text })
            }
            Err(fault) => json!({ "error": fault.message, "text": text }),
        }
    }
}

#[derive(Deserialize)]
struct Request {
    file: PathBuf,
    root: String,
    recover: Option<String>,
    #[serde(flatten)]
    action: Action,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "camelCase")]
enum Action {
    Open {
        tag: String,
        session: Option<String>,
        now: f64,
    },
    Session {
        tag: String,
        session: String,
    },
    Records,
    SessionsOf {
        folder: String,
        cwd: String,
    },
    SessionDeleted {
        session: String,
        moved: Vec<String>,
    },
    Forget {
        tag: String,
    },
}

fn folder_tag(root: &str, folder: &str, cwd: &str) -> Option<String> {
    let root = resolve(cfg!(windows), root, cwd);
    let folder = resolve(cfg!(windows), folder, cwd);
    // Windows compares the root without case, but the tag itself must be lowercase.
    let mut parts = Path::new(&folder).components();
    for base in Path::new(&root).components() {
        let part = parts.next()?;
        if cfg!(windows) {
            if part.as_os_str().to_str()?.to_lowercase()
                != base.as_os_str().to_str()?.to_lowercase()
            {
                return None;
            }
        } else if part != base {
            return None;
        }
    }
    let name = parts.next()?.as_os_str().to_str()?.split('\\').next()?;
    super::is_tag(name).then(|| name.to_owned())
}

impl Request {
    fn run(self, store: &mut Ledger, recovering: bool) -> Value {
        let mut folder_error = None;
        let (result, changed) = match self.action {
            Action::Open { tag, session, now } if super::is_tag(&tag) => {
                let dir = host_join(&[&self.root, &tag]);
                let mut changed = false;
                let record = store.scratch.entry(tag.clone()).or_insert_with(|| {
                    changed = true;
                    Record {
                        tag,
                        since: now,
                        sessions: vec![],
                    }
                });
                match tree::make_dirs(Path::new(&dir), 0o700) {
                    Ok(()) => {
                        if let Some(session) = session {
                            changed |= add_session(&mut record.sessions, &session);
                        }
                        (Value::String(dir), changed)
                    }
                    Err(fault) => {
                        folder_error = Some(fault.message);
                        (Value::Null, changed)
                    }
                }
            }
            Action::Open { .. } => (Value::Null, false),
            Action::Session { tag, session } => (
                Value::Null,
                store
                    .scratch
                    .get_mut(&tag)
                    .is_some_and(|record| add_session(&mut record.sessions, &session)),
            ),
            Action::Records => (json!(store.records()), false),
            Action::SessionsOf { folder, cwd } => {
                let sessions = folder_tag(&self.root, &folder, &cwd).map(|tag| {
                    store
                        .scratch
                        .get(&tag)
                        .map_or(&[][..], |record| record.sessions.as_slice())
                });
                (json!(sessions), false)
            }
            Action::SessionDeleted { session, moved } => {
                let (emptied, changed) = store.delete_session(&session, &moved);
                (json!(emptied), changed)
            }
            Action::Forget { tag } => (Value::Null, store.scratch.shift_remove(&tag).is_some()),
        };
        let mut reply = json!({ "result": result, "folderError": folder_error });
        if changed || recovering {
            reply["save"] = store.save(&self.file);
        }
        reply
    }
}

thread_local! {
    static FILES: RefCell<HashMap<PathBuf, Ledger>> = RefCell::default();
}

pub const KIND: Kind = Kind {
    name: "sessionScratch",
    open: |_, _, _| Ok(()),
    close: |_| {},
    call: |_, method, raw: &RawValue| match method {
        "newTag" => Outcome::Now(crate::disk::random_token().map(Value::String)),
        "ownership" => Outcome::Now(params::<Request>(raw).map(|request| {
            FILES.with_borrow_mut(|files| {
                let mut recovering = false;
                let store = files.entry(request.file.clone()).or_insert_with(|| {
                    if let Some(text) = &request.recover {
                        recovering = true;
                        Ledger::decode(text.as_bytes())
                    } else {
                        Ledger::load(&request.file)
                    }
                });
                request.run(store, recovering)
            })
        })),
        _ => Outcome::fault("no_method", format!("sessionScratch has no {method}")),
    },
};

#[cfg(test)]
mod tests {
    use super::*;

    const TAG: &str = "0123456789abcdef0123456789abcdef";
    const OTHER: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    #[test]
    fn legacy_records_keep_order_skip_bad_rows_and_link_to_the_latest_sessions() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("session-scratch.json");
        std::fs::write(
            &file,
            json!({"scratch": [
                {"tag": TAG, "since": 1, "sessions": ["old"]},
                {"tag": OTHER, "since": 2, "sessions": ["other"]},
                {"tag": "../unsafe", "since": 3, "sessions": []},
                {"tag": OTHER, "since": "bad", "sessions": []},
                {"tag": TAG, "since": 4.25, "sessions": ["one", "dir/../two"]}
            ]})
            .to_string(),
        )
        .unwrap();
        let mut ledger = Ledger::load(&file);
        assert_eq!(ledger.scratch.keys().collect::<Vec<_>>(), [TAG, OTHER]);
        let (emptied, changed) = ledger.delete_session("two", &["one".into(), "moved".into()]);
        assert!(changed && emptied.is_empty());
        assert!(ledger.save(&file).is_null());
        let saved = Ledger::load(&file);
        assert_eq!(saved.scratch[TAG].since, 4.25);
        assert_eq!(saved.scratch[TAG].sessions, ["one", "moved"]);
        assert_eq!(saved.scratch[OTHER].sessions, ["other"]);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        }
    }

    #[test]
    fn only_a_folder_under_a_tag_can_have_owners() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().to_str().unwrap();
        assert_eq!(
            folder_tag("scratch", &format!("scratch/x/../{TAG}/nested"), cwd).as_deref(),
            Some(TAG)
        );
        for folder in [
            "scratch".into(),
            format!("scratch2/{TAG}"),
            format!("scratch/../{TAG}"),
            format!("scratch/{}", TAG.to_uppercase()),
        ] {
            assert_eq!(folder_tag("scratch", &folder, cwd), None);
        }
    }

    #[test]
    fn an_unsaved_journal_is_retried_on_a_new_core_before_owners_are_read() {
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().join("blocked");
        let file = parent.join("journal");
        let root = dir.path().join("scratch");
        std::fs::write(&parent, "").unwrap();
        let call = |op: Value| {
            let mut input = json!({ "file": file, "root": root });
            input
                .as_object_mut()
                .unwrap()
                .extend(op.as_object().unwrap().clone());
            let raw = serde_json::value::to_raw_value(&input).unwrap();
            match (KIND.call)(1, "ownership", &raw) {
                Outcome::Now(result) => result.unwrap(),
                Outcome::Later(_) => panic!("ownership must be synchronous"),
            }
        };
        let opened = call(json!({"op":"open", "tag":TAG, "now":1, "session":"first"}));
        assert!(opened["save"]["error"].is_string());
        let update = call(json!({"op":"session", "tag":TAG, "session":"second"}));
        assert!(update["save"]["error"].is_string());
        FILES.with_borrow_mut(|files| files.remove(&file));
        std::fs::remove_file(&parent).unwrap();
        let answer = call(
            json!({"op":"sessionsOf", "folder":root.join(TAG), "cwd":dir.path(),
            "recover":update["save"]["text"]}),
        );
        assert_eq!(answer["result"], json!(["first", "second"]));
        assert_eq!(answer.get("save"), Some(&Value::Null));
        assert_eq!(
            Ledger::load(&file).scratch[TAG].sessions,
            ["first", "second"]
        );
    }

    #[test]
    fn failed_mkdir_keeps_the_record_without_claiming_the_session() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("blocked");
        let file = dir.path().join("journal");
        std::fs::write(&root, "").unwrap();
        let mut store = Ledger::default();
        let open = |tag: &str| Request {
            file: file.clone(),
            root: root.to_str().unwrap().into(),
            recover: None,
            action: Action::Open {
                tag: tag.into(),
                now: 1.,
                session: Some("file".into()),
            },
        };
        let reply = open("../outside").run(&mut store, false);
        assert!(reply["result"].is_null() && !file.exists());
        let reply = open(TAG).run(&mut store, false);
        assert!(reply["result"].is_null() && reply["folderError"].is_string());
        assert!(Ledger::load(&file).scratch[TAG].sessions.is_empty());
        std::fs::remove_file(&root).unwrap();
        let reply = open(TAG).run(&mut store, false);
        assert_eq!(reply["result"], root.join(TAG).to_str().unwrap());
        assert_eq!(Ledger::load(&file).scratch[TAG].sessions, ["file"]);
    }
}
