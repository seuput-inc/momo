//! `<userData>/ai-memory/sync.json`: per host, the cursors and agreement pairs a device keeps. Older Momos read and
//! write the same file, so it is read as zod's `SyncFile` read it (anything else starts the file over) and written as
//! `JSON.stringify` wrote the parsed object: the schema's key order, the agreement pairs in the order they were made.

use std::collections::HashSet;

use serde::Serialize;
use serde_json::{Map, Number, Value};

use super::wire::{ConclusionCursor, Cursor};

/// Current schema version for ambiguous-project recovery tracking in `sync.json`. Legacy files written before
/// `skippedProjects` tracking omit the field (parsed as `0`) and perform one safe rescan on upgrade.
pub const AMBIGUOUS_RECOVERY_VERSION: u32 = 1;

fn is_zero_u32(value: &u32) -> bool {
    *value == 0
}

/// Projects whose pages or conclusions were skipped while ambiguous, persisted in `sync.json` across restarts so
/// resolving a collision triggers catch-up replay of historical items (whose `updated_at`/`seq` do not change on
/// rename).
#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AmbiguousRecovery {
    /// Host-side ambiguous projects skipped during `pull`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub host_pull_projects: Vec<String>,
    /// Device-side ambiguous projects whose incoming pulled pages were refused during `pull`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub local_pull_projects: Vec<String>,
    /// Device-side ambiguous projects omitted from `Index::read` during `push`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub local_push_projects: Vec<String>,
    /// Host-side ambiguous projects withheld during `conclusions.pull`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub host_conclusion_projects: Vec<String>,
    /// Device-side ambiguous projects whose incoming pulled conclusions were refused during `conclusions.pull`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub local_conclusion_pull_projects: Vec<String>,
    /// Device-side ambiguous projects withheld before sending in `conclusions.push`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub local_conclusion_push_projects: Vec<String>,
    /// Host-side ambiguous projects refused/skipped by the host during `conclusions.push`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub host_conclusion_push_projects: Vec<String>,
}

fn add_unique(list: &mut Vec<String>, key: String) {
    if let Err(pos) = list.binary_search(&key) {
        list.insert(pos, key);
    }
}

fn reconcile_list(list: &mut Vec<String>, still_ambiguous: &HashSet<String>) -> bool {
    let before = list.len();
    list.retain(|key| still_ambiguous.contains(key));
    list.len() < before
}

fn parse_string_list(object: &Map<String, Value>, field: &str) -> Option<Vec<String>> {
    let Some(value) = object.get(field) else {
        return Some(Vec::new());
    };
    let mut out = Vec::new();
    for item in value.as_array()? {
        add_unique(&mut out, item.as_str()?.to_owned());
    }
    Some(out)
}

impl AmbiguousRecovery {
    pub fn is_empty(&self) -> bool {
        self.host_pull_projects.is_empty()
            && self.local_pull_projects.is_empty()
            && self.local_push_projects.is_empty()
            && self.host_conclusion_projects.is_empty()
            && self.local_conclusion_pull_projects.is_empty()
            && self.local_conclusion_push_projects.is_empty()
            && self.host_conclusion_push_projects.is_empty()
    }

    pub fn record_host_pull(&mut self, keys: impl IntoIterator<Item = String>) {
        for key in keys {
            add_unique(&mut self.host_pull_projects, key);
        }
    }

    pub fn reconcile_host_pull(&mut self, still_ambiguous: &HashSet<String>) -> bool {
        reconcile_list(&mut self.host_pull_projects, still_ambiguous)
    }

    pub fn record_local_pull(&mut self, key: String) {
        add_unique(&mut self.local_pull_projects, key);
    }

    pub fn reconcile_local_pull(&mut self, still_ambiguous: &HashSet<String>) -> bool {
        reconcile_list(&mut self.local_pull_projects, still_ambiguous)
    }

    pub fn record_local_push(&mut self, keys: impl IntoIterator<Item = String>) {
        for key in keys {
            add_unique(&mut self.local_push_projects, key);
        }
    }

    pub fn reconcile_local_push(&mut self, still_ambiguous: &HashSet<String>) -> bool {
        reconcile_list(&mut self.local_push_projects, still_ambiguous)
    }

    pub fn record_host_conclusions(&mut self, keys: impl IntoIterator<Item = String>) {
        for key in keys {
            add_unique(&mut self.host_conclusion_projects, key);
        }
    }

    pub fn reconcile_host_conclusions(&mut self, still_ambiguous: &HashSet<String>) -> bool {
        reconcile_list(&mut self.host_conclusion_projects, still_ambiguous)
    }

    pub fn record_local_conclusion_pull(&mut self, key: String) {
        add_unique(&mut self.local_conclusion_pull_projects, key);
    }

    pub fn reconcile_local_conclusion_pull(&mut self, still_ambiguous: &HashSet<String>) -> bool {
        reconcile_list(&mut self.local_conclusion_pull_projects, still_ambiguous)
    }

    pub fn record_local_conclusion_push(&mut self, key: String) {
        add_unique(&mut self.local_conclusion_push_projects, key);
    }

    pub fn reconcile_local_conclusion_push(&mut self, still_ambiguous: &HashSet<String>) -> bool {
        reconcile_list(&mut self.local_conclusion_push_projects, still_ambiguous)
    }

    pub fn record_host_conclusion_push(&mut self, keys: impl IntoIterator<Item = String>) {
        for key in keys {
            add_unique(&mut self.host_conclusion_push_projects, key);
        }
    }

    pub fn reconcile_host_conclusion_push(&mut self, still_ambiguous: &HashSet<String>) -> bool {
        reconcile_list(&mut self.host_conclusion_push_projects, still_ambiguous)
    }

    fn parse(value: &Value) -> Option<AmbiguousRecovery> {
        let object = value.as_object()?;
        Some(AmbiguousRecovery {
            host_pull_projects: parse_string_list(object, "hostPullProjects")?,
            local_pull_projects: parse_string_list(object, "localPullProjects")?,
            local_push_projects: parse_string_list(object, "localPushProjects")?,
            host_conclusion_projects: parse_string_list(object, "hostConclusionProjects")?,
            local_conclusion_pull_projects: parse_string_list(
                object,
                "localConclusionPullProjects",
            )?,
            local_conclusion_push_projects: parse_string_list(
                object,
                "localConclusionPushProjects",
            )?,
            host_conclusion_push_projects: parse_string_list(object, "hostConclusionPushProjects")?,
        })
    }
}

/// One host's state.
#[derive(Debug, Clone, Default, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct HostState {
    /// Where the next pull of this host's pages goes on.
    pub pull: Option<Cursor>,
    /// This computer's newest `updated_at` already offered to the host.
    pub push: String,
    /// Key → [this computer's hash, the host's hash] when the two last agreed, oldest first.
    pub base: Map<String, Value>,
    /// Key → the host's hash as last seen.
    pub remote: Map<String, Value>,
    /// Keys to offer again whatever their time: a push that failed or lost a conflict it then won.
    pub pending: Vec<String>,
    /// Where the next pull of this host's conclusions goes on, per stream, and the host's database they belong to.
    pub conclusions: ConclusionCursor,
    /// The last row of each of this computer's streams the host has answered for, and this computer's database.
    pub conclusions_sent: ConclusionCursor,
    /// One whole pass over both computers' memory once repository identities cross.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub identity_pass: Option<IdentityPass>,
    /// Projects skipped while ambiguous, so resolving a collision replays historical pages & conclusions.
    #[serde(default, skip_serializing_if = "AmbiguousRecovery::is_empty")]
    pub ambiguous_recovery: AmbiguousRecovery,
    /// Schema marker for ambiguous-project recovery (`0` when absent in legacy `sync.json`; bumped to
    /// [`AMBIGUOUS_RECOVERY_VERSION`] when the one-time post-upgrade rescan begins).
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub ambiguous_recovery_version: u32,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct IdentityPass {
    /// When it started, ms since 1970 as main's clock said.
    pub at: Number,
    pub done: bool,
    pub running: bool,
    pub seen: bool,
    pub pages: bool,
    pub conclusions: bool,
}

impl HostState {
    /// The agreement pair kept for `key`: (this computer's hash, the host's).
    pub fn base(&self, key: &str) -> Option<(&str, &str)> {
        let pair = self.base.get(key)?.as_array()?;
        Some((pair.first()?.as_str()?, pair.get(1)?.as_str()?))
    }

    pub fn agree(&mut self, key: &str, mine: &str, theirs: &str) {
        self.base
            .insert(key.to_owned(), Value::from(vec![mine, theirs]));
    }

    pub fn remote(&self, key: &str) -> Option<&str> {
        self.remote.get(key)?.as_str()
    }

    pub fn saw(&mut self, key: &str, hash: &str) {
        self.remote.insert(key.to_owned(), Value::from(hash));
    }

    pub fn pend(&mut self, key: &str) {
        if !self.pending.iter().any(|pending| pending == key) {
            self.pending.push(key.to_owned());
        }
    }

    pub fn unpend(&mut self, key: &str) {
        if let Some(at) = self.pending.iter().position(|pending| pending == key) {
            self.pending.remove(at);
        }
    }

    /// Keep the newest `limit` agreement pairs only (insertion order is the order they were made in).
    pub fn trim(&mut self, limit: usize) {
        let drop = self.base.len().saturating_sub(limit);
        if drop == 0 {
            return;
        }
        let dropped: Vec<String> = self.base.keys().take(drop).cloned().collect();
        self.base = std::mem::take(&mut self.base)
            .into_iter()
            .skip(drop)
            .collect();
        let remote = std::mem::take(&mut self.remote);
        self.remote = remote
            .into_iter()
            .filter(|(key, _)| !dropped.contains(key))
            .collect();
    }

    fn parse(value: &Value) -> Option<HostState> {
        let object = value.as_object()?;
        let cursor = |name: &str| match object.get(name) {
            None => Some(ConclusionCursor::default()),
            Some(value) => ConclusionCursor::parse(value).ok(),
        };
        let base = object.get("base")?.as_object()?;
        let pairs = base.values().all(|pair| {
            pair.as_array()
                .is_some_and(|pair| pair.len() == 2 && pair.iter().all(Value::is_string))
        });
        let remote = object.get("remote")?.as_object()?;
        let pending = object.get("pending")?.as_array()?;
        Some(HostState {
            pull: Cursor::parse(object.get("pull")?).ok()?,
            push: object.get("push")?.as_str()?.to_owned(),
            base: pairs.then(|| base.clone())?,
            remote: remote
                .values()
                .all(Value::is_string)
                .then(|| remote.clone())?,
            pending: pending
                .iter()
                .map(|key| key.as_str().map(str::to_owned))
                .collect::<Option<_>>()?,
            conclusions: cursor("conclusions")?,
            conclusions_sent: cursor("conclusionsSent")?,
            identity_pass: match object.get("identityPass") {
                None => None,
                Some(pass) => Some(IdentityPass::parse(pass)?),
            },
            ambiguous_recovery: match object.get("ambiguousRecovery") {
                None => AmbiguousRecovery::default(),
                Some(recovery) => AmbiguousRecovery::parse(recovery)?,
            },
            ambiguous_recovery_version: match object.get("ambiguousRecoveryVersion") {
                None => 0,
                Some(version) => u32::try_from(version.as_u64()?).ok()?,
            },
        })
    }
}

impl IdentityPass {
    fn parse(value: &Value) -> Option<IdentityPass> {
        let object = value.as_object()?;
        let flag = |name: &str| object.get(name)?.as_bool();
        Some(IdentityPass {
            at: object.get("at")?.as_number()?.clone(),
            done: flag("done")?,
            running: flag("running")?,
            seen: flag("seen")?,
            pages: flag("pages")?,
            conclusions: flag("conclusions")?,
        })
    }
}

/// The whole file: `{v: 1, hosts}`, hosts in the order first synced with.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SyncFile {
    pub hosts: Vec<(String, HostState)>,
}

impl Serialize for SyncFile {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        struct Hosts<'a>(&'a [(String, HostState)]);
        impl Serialize for Hosts<'_> {
            fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                let mut map = serializer.serialize_map(Some(self.0.len()))?;
                for (host, state) in self.0 {
                    map.serialize_entry(host, state)?;
                }
                map.end()
            }
        }
        let mut map = serializer.serialize_map(Some(2))?;
        map.serialize_entry("v", &1)?;
        map.serialize_entry("hosts", &Hosts(&self.hosts))?;
        map.end()
    }
}

impl SyncFile {
    /// The file as `SyncFile.parse(JSON.parse(text))` read it; none when it does not hold one.
    pub fn parse(text: &str) -> Option<SyncFile> {
        let value: Value = serde_json::from_str(&crate::json::whole_surrogates(text)).ok()?;
        let object = value.as_object()?;
        if object.get("v")?.as_f64()? != 1.0 {
            return None;
        }
        let hosts = object
            .get("hosts")?
            .as_object()?
            .iter()
            .map(|(host, state)| Some((host.clone(), HostState::parse(state)?)))
            .collect::<Option<_>>()?;
        Some(SyncFile { hosts })
    }

    /// The host's state, made fresh the first time.
    pub fn host(&mut self, host: &str) -> &mut HostState {
        let at = match self.hosts.iter().position(|(name, _)| name == host) {
            Some(at) => at,
            None => {
                self.hosts.push((host.to_owned(), HostState::default()));
                self.hosts.len() - 1
            }
        };
        &mut self.hosts[at].1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_the_typescript_wrote_reads_and_writes_back_byte_for_byte() {
        let written = concat!(
            r#"{"v":1,"hosts":{"win":{"pull":{"at":"2026-10-19T00:00:03.000Z","key":"default\u0000app\u0000decisions/a.md"},"#,
            r#""push":"2026-10-19T00:00:04.000Z","base":{"z\u0000k":["a","b"],"a\u0000k":["c","d"]},"#,
            r#""remote":{"z\u0000k":"b","a\u0000k":"d"},"pending":["a\u0000k"],"#,
            r#""conclusions":{"native":3,"synced":1,"store":"db-1"},"conclusionsSent":{"native":2,"synced":0},"#,
            r#""identityPass":{"at":1760918400000,"done":true,"running":false,"seen":true,"pages":true,"conclusions":true}},"#,
            r#""tab":{"pull":null,"push":"","base":{},"remote":{},"pending":[],"conclusions":{"native":0,"synced":0},"#,
            r#""conclusionsSent":{"native":0,"synced":0}}}}"#
        );
        let file = SyncFile::parse(written).unwrap();
        assert_eq!(serde_json::to_string(&file).unwrap(), written);
    }

    #[test]
    fn a_file_written_before_conclusions_gets_both_cursors_at_zero() {
        let old =
            r#"{"v":1,"hosts":{"win":{"pull":null,"push":"","base":{},"remote":{},"pending":[]}}}"#;
        let file = SyncFile::parse(old).unwrap();
        assert_eq!(
            serde_json::to_string(&file).unwrap(),
            r#"{"v":1,"hosts":{"win":{"pull":null,"push":"","base":{},"remote":{},"pending":[],"conclusions":{"native":0,"synced":0},"conclusionsSent":{"native":0,"synced":0}}}}"#
        );
    }

    #[test]
    fn a_file_zod_refused_starts_over() {
        for text in [
            "",
            "{not json",
            r#"{"v":2,"hosts":{}}"#,
            r#"{"v":1,"hosts":{"win":{"pull":null,"push":"","base":{"k":["a"]},"remote":{},"pending":[]}}}"#,
            r#"{"v":1,"hosts":{"win":{"pull":null,"push":"","base":{},"remote":{},"pending":[],"conclusions":null}}}"#,
            r#"{"v":1,"hosts":{"win":{"push":"","base":{},"remote":{},"pending":[]}}}"#,
        ] {
            assert!(SyncFile::parse(text).is_none(), "{text}");
        }
    }

    #[test]
    fn trimming_keeps_the_newest_pairs() {
        let mut state = HostState::default();
        for key in ["a", "b", "c"] {
            state.agree(key, "m", "t");
            state.saw(key, "t");
        }
        state.agree("a", "m2", "t2");
        state.trim(2);
        assert_eq!(state.base.keys().collect::<Vec<_>>(), ["b", "c"]);
        assert_eq!(state.remote.keys().collect::<Vec<_>>(), ["b", "c"]);
    }

    #[test]
    fn ambiguous_recovery_persists_and_reconciles_across_restarts() {
        let mut file = SyncFile::default();
        let host = file.host("win");
        host.ambiguous_recovery
            .record_host_pull(["default\u{0}legacy-proj".to_owned()]);
        host.ambiguous_recovery.record_local_push([
            "default\u{0}alpha".to_owned(),
            "default\u{0}beta".to_owned(),
        ]);
        host.ambiguous_recovery
            .record_host_conclusion_push(["default\u{0}legacy-proj".to_owned()]);
        let serialized = serde_json::to_string(&file).unwrap();
        assert!(serialized.contains("ambiguousRecovery"));
        let reloaded = SyncFile::parse(&serialized).unwrap();
        assert_eq!(reloaded, file);

        let mut recovered = reloaded.hosts[0].1.ambiguous_recovery.clone();
        let still: HashSet<String> = ["default\u{0}beta".to_owned()].into_iter().collect();
        assert!(recovered.reconcile_local_push(&still));
        assert_eq!(recovered.local_push_projects, ["default\u{0}beta"]);
        assert!(!recovered.reconcile_local_push(&still));
        assert!(recovered.reconcile_local_push(&HashSet::new()));
        assert!(recovered.local_push_projects.is_empty());
    }
}
