//! Select a bot worker's cleanup in the host's current tick. Deleting a transcript requires its recorded
//! session path. The pool checks the unsaved-tab guard again when it closes a worker by tab id.

use std::collections::HashSet;

use momo_base::hub::params;
use serde::Deserialize;
use serde_json::{Value, json, value::RawValue};

use crate::agent::{BackendId, ResumeHandle};
use crate::server::Fault;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Tab {
    tab_id: String,
    device: Option<String>,
    session_path: Option<String>,
    native_handle: Option<ResumeHandle>,
    #[serde(default)]
    former_ids: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Family {
    device: Option<String>,
    path: String,
    #[serde(default)]
    tab_ids: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Cleanup {
    session: String,
    device: Option<String>,
    release: bool,
    tabs: Vec<Tab>,
    #[serde(default)]
    closed: Vec<Family>,
    online: bool,
    device_name: Option<String>,
}

pub(crate) fn plan(raw: &RawValue) -> Result<Value, Fault> {
    let call: Cleanup = params(raw)?;
    call.plan(crate::sessions::deleted::has)
}

impl Cleanup {
    fn plan(&self, deleted: impl FnOnce(&str, Option<&str>) -> bool) -> Result<Value, Fault> {
        let session = self.session.as_str();
        let device = self.device.as_deref();
        let tabs = self.tabs.iter().filter(|tab| tab.device == self.device);
        let saved = self.closed.iter().position(|row| {
            row.device == self.device
                && (row.path == session || row.tab_ids.contains(&self.session))
        });
        let path = if session.ends_with(".jsonl")
            || session.starts_with("momo-journal:")
            || tabs
                .clone()
                .any(|tab| tab.session_path.as_deref() == Some(session))
        {
            Some(session)
        } else {
            saved
                .filter(|_| self.release)
                .map(|i| self.closed[i].path.as_str())
        }
        .filter(|p| !p.is_empty());
        let matches: Vec<_> = tabs
            .filter(|tab| match path {
                Some(path) => tab.session_path.as_deref() == Some(path),
                None => {
                    tab.tab_id == session
                        || (self.release && tab.former_ids.contains(&self.session))
                }
            })
            .collect();
        if self.release {
            return Ok(self.release_rows(&matches, saved));
        }
        if path.map_or_else(|| matches.is_empty(), |path| deleted(path, device)) {
            return Ok(json!({"kind":"none"}));
        }
        if let Some(id) = device.filter(|id| !id.is_empty())
            && !self.online
        {
            let name = self.device_name.as_deref().unwrap_or(id);
            return Err(Fault::new(
                "remote_offline",
                format!("Paired computer {name} ({id}) is offline."),
            )
            .marked());
        }
        if let Some(path) = path {
            let mut answer = json!({"kind":"delete", "path":path});
            if let Some(handle) = matches
                .iter()
                .filter_map(|tab| tab.native_handle.as_ref())
                .find(|handle| handle.native_id == path && handle.backend != BackendId::Omp)
            {
                answer["nativeTarget"] = json!({"backend":handle.backend, "resumeHandle":handle});
            }
            return Ok(answer);
        }
        if device.is_some_and(|id| !id.is_empty())
            || matches
                .iter()
                .any(|tab| tab.session_path.as_deref().is_some_and(|p| !p.is_empty()))
        {
            return Err(Fault::new(
                "unverified_session",
                format!("Cannot verify worker {session} without its saved session path."),
            ));
        }
        Ok(json!({"kind":"unsaved"}))
    }

    /// Only the matching family rows are removed. Indices refer to the same synchronous preference read.
    fn release_rows(&self, matches: &[&Tab], saved: Option<usize>) -> Value {
        let mut seen = HashSet::new();
        let tab_ids: Vec<_> = matches
            .iter()
            .map(|tab| &tab.tab_id)
            .filter(|id| seen.insert(*id))
            .collect();
        let paths: HashSet<_> = matches
            .iter()
            .filter_map(|tab| tab.session_path.as_deref())
            .collect();
        let remove: Vec<_> = self
            .closed
            .iter()
            .enumerate()
            .filter_map(|(i, row)| {
                (Some(i) == saved
                    || (row.device == self.device && paths.contains(row.path.as_str())))
                .then_some(i)
            })
            .collect();
        json!({"kind":"release", "tabIds":tab_ids, "remove":remove})
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn released_family_keeps_other_devices_and_unrelated_rows() {
        let call: Cleanup = serde_json::from_value(json!({
            "session":"old", "release":true, "online":false,
            "tabs":[
                {"tabId":"new","sessionPath":"a.jsonl"}, {"tabId":"new","sessionPath":"a.jsonl"},
                {"tabId":"peer","device":"studio","sessionPath":"a.jsonl"},
                {"tabId":"other","sessionPath":"b.jsonl","formerIds":["old"]}
            ],
            "closed":[
                {"path":"a.jsonl","device":"studio","tabIds":["old"]},
                {"path":"a.jsonl","tabIds":["old"]}, {"path":"a.jsonl"}, {"path":"b.jsonl"}
            ]
        }))
        .unwrap();
        assert_eq!(
            call.plan(|_, _| panic!("release consulted the tombstone"))
                .unwrap(),
            json!({"kind":"release","tabIds":["new"],"remove":[1,2]})
        );
    }

    #[test]
    fn an_old_tab_id_can_release_its_family_but_cannot_delete_a_transcript() {
        let mut call: Cleanup = serde_json::from_value(json!({
            "session":"old", "release":true, "online":true,
            "tabs":[{"tabId":"new","sessionPath":"a.jsonl","formerIds":["old"]}]
        }))
        .unwrap();
        assert_eq!(call.plan(|_, _| false).unwrap()["tabIds"], json!(["new"]));
        call.release = false;
        assert_eq!(call.plan(|_, _| false).unwrap(), json!({"kind":"none"}));
        call.session = "new".into();
        assert!(
            call.plan(|_, _| false)
                .unwrap_err()
                .message
                .contains("saved session path")
        );
    }

    #[test]
    fn a_tombstoned_paired_file_needs_neither_the_link_nor_a_second_deletion() {
        let call: Cleanup = serde_json::from_value(json!({
            "session":"a.jsonl", "device":"studio", "deviceName":"Studio", "online":false,
            "release":false, "tabs":[]
        }))
        .unwrap();
        assert_eq!(
            call.plan(|path, device| path == "a.jsonl" && device == Some("studio"))
                .unwrap(),
            json!({"kind":"none"})
        );
        assert_eq!(
            call.plan(|_, _| false).unwrap_err().message,
            "[remote_offline] Paired computer Studio (studio) is offline."
        );
    }
}
