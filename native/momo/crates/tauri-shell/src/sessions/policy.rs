use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use serde_json::Value;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Storage {
    App,
    Persistent(String),
    Memory,
    /// An opt-in persistent Preview profile (`preview-profile-<id>`): its own browser's on-disk default context.
    PreviewProfile(String),
}

impl Storage {
    /// A Preview partition, served by a Chromium BrowserContext rather than an app WebView.
    pub fn is_preview(&self) -> bool {
        matches!(self, Self::Memory | Self::PreviewProfile(_))
    }
}

pub use crate::network::session::canonical_partition as canonical;

pub fn storage(partition: &str) -> Result<Storage, String> {
    match canonical(partition) {
        "app" => Ok(Storage::App),
        name if name.starts_with("persist:") => {
            let name = name.strip_prefix("persist:").expect("matched prefix");
            if name.is_empty() {
                return Err("a persistent partition needs a name".into());
            }
            Ok(Storage::Persistent(name.to_string()))
        }
        name if name.starts_with(shell_preview::profiles::PARTITION_PREFIX) => {
            shell_preview::profiles::profile_of(name)
                .map(|id| Storage::PreviewProfile(id.to_string()))
                .ok_or_else(|| "a persistent Preview profile partition needs a valid id".into())
        }
        _ => Ok(Storage::Memory),
    }
}

/// The Accept-Language a Preview page sends for the system's languages, best first (`preferred`, the OS's list): each
/// tag followed by its bare language when that is not listed yet, then English, the way Chromium's own per-locale
/// defaults read (`de-DE,de,en-US,en`). Empty without a system language, which leaves the browser's default in place.
/// Main set it on each Preview session (`system-languages.ts`); the shell does at `session.create`.
pub fn accept_languages(preferred: &[String]) -> String {
    fn add(list: &mut Vec<String>, tag: &str) {
        if !tag.is_empty() && !list.iter().any(|entry| entry.eq_ignore_ascii_case(tag)) {
            list.push(tag.to_string());
        }
    }
    let mut list: Vec<String> = Vec::new();
    for raw in preferred {
        let tag = raw.trim().replace('_', "-");
        add(&mut list, &tag);
        add(&mut list, tag.split('-').next().unwrap_or(""));
    }
    if list.is_empty() {
        return String::new();
    }
    add(&mut list, "en-US");
    add(&mut list, "en");
    list.join(",")
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Policy {
    pub user_agent: Option<String>,
    pub accept_languages: Option<String>,
    pub deny_permissions: bool,
    pub deny_downloads: bool,
    pub preloads: Vec<(String, String)>,
    pub schemes: HashSet<String>,
    pub spell_languages: Option<Vec<String>>,
    pub proxy: Option<Value>,
}

impl Policy {
    pub fn preload(&mut self, id: String, source: String) {
        self.preloads.retain(|(existing, _)| *existing != id);
        self.preloads.push((id, source));
    }

    pub fn preload_source(&self) -> String {
        let mut source = String::new();
        for (_, script) in &self.preloads {
            source.push_str("(function(){");
            source.push_str(script);
            source.push_str("\n})();\n");
        }
        source
    }

    pub fn deny_network(&self) -> bool {
        self.proxy.as_ref().is_some_and(|proxy| {
            proxy["mode"] == "fixed_servers"
                && proxy["proxyRules"] == "http://127.0.0.1:1"
                && proxy["proxyBypassRules"] == "<-loopback>"
        })
    }
}

pub enum Command {
    Request(crate::node_host::Call, tokio::sync::oneshot::Receiver<()>),
    PageContext(tokio::sync::oneshot::Sender<Result<shell_preview::Partition, String>>),
}

pub struct Session {
    pub storage: Storage,
    pub policy: Policy,
    pub cache: bool,
    pub app_views: Vec<tauri::Webview>,
    pub native_stream: bool,
    pub snapshot: Option<super::native::Snapshot>,
    pub snapshot_error: Option<String>,
    pub context: Option<String>,
    pub context_exposed: bool,
    pub preview_transport: Option<crate::preview_protocol::PreviewTransport>,
    pub gateway_proxy_applied: bool,
    pub preview_pages: Vec<shell_preview::AttachedPage>,
    pub script_ids: HashMap<String, Vec<String>>,
    /// Per-page BrowserContexts of an `omp-visual` partition. Owned by this canonical Session until
    /// Chromium answers their disposal; the shared `context` stays the canonical one.
    pub page_contexts: HashSet<String>,
    pub cookie_arbiter: std::sync::Arc<tokio::sync::Mutex<()>>,
    pub ready: std::sync::Arc<tokio::sync::Notify>,
    pub queue: tokio::sync::mpsc::UnboundedSender<Command>,
    pub receiver: Option<tokio::sync::mpsc::UnboundedReceiver<Command>>,
}

impl Session {
    pub fn new(storage: Storage, cache: bool) -> Self {
        let (queue, receiver) = tokio::sync::mpsc::unbounded_channel();
        Self {
            storage,
            policy: Policy::default(),
            cache,
            app_views: Vec::new(),
            native_stream: false,
            snapshot: None,
            snapshot_error: None,
            context: None,
            context_exposed: false,
            preview_transport: None,
            gateway_proxy_applied: false,
            preview_pages: Vec::new(),
            script_ids: HashMap::new(),
            page_contexts: HashSet::new(),
            cookie_arbiter: std::sync::Arc::new(tokio::sync::Mutex::new(())),
            ready: std::sync::Arc::new(tokio::sync::Notify::new()),
            queue,
            receiver: Some(receiver),
        }
    }
}

pub struct Registry {
    pub user_data: PathBuf,
    pub partitions: HashMap<String, Session>,
}

impl Registry {
    pub fn ensure(&mut self, partition: &str, cache: bool) -> Result<&mut Session, String> {
        let storage = storage(partition)?;
        Ok(self
            .partitions
            .entry(canonical(partition).to_string())
            .or_insert_with(|| Session::new(storage, cache)))
    }

    pub fn get(&self, partition: &str) -> Result<&Session, String> {
        self.partitions
            .get(canonical(partition))
            .ok_or_else(|| format!("session {} does not exist", canonical(partition)))
    }

    pub fn get_mut(&mut self, partition: &str) -> Result<&mut Session, String> {
        self.partitions
            .get_mut(canonical(partition))
            .ok_or_else(|| format!("session {} does not exist", canonical(partition)))
    }
}

#[cfg(test)]
mod tests {
    use super::{Storage, accept_languages, storage};

    fn langs(tags: &[&str]) -> String {
        accept_languages(&tags.iter().map(|t| t.to_string()).collect::<Vec<_>>())
    }

    #[test]
    fn accept_languages_follow_the_system_then_english() {
        assert_eq!(langs(&["de-DE"]), "de-DE,de,en-US,en");
        assert_eq!(langs(&["ko-KR", "en-US"]), "ko-KR,ko,en-US,en");
        assert_eq!(langs(&["zh_Hant_TW"]), "zh-Hant-TW,zh,en-US,en");
        assert_eq!(langs(&["EN-us", "fr"]), "EN-us,EN,fr");
        assert_eq!(langs(&[" ", ""]), "");
        assert_eq!(langs(&[]), "");
    }

    #[test]
    fn partitions_keep_app_aliases_and_persistent_names_distinct() {
        assert_eq!(storage("").unwrap(), Storage::App);
        assert_eq!(storage("app").unwrap(), Storage::App);
        assert_eq!(storage("preview").unwrap(), Storage::Memory);
        assert_eq!(
            storage("persist:preview:one").unwrap(),
            Storage::Persistent("preview:one".into())
        );
        assert!(storage("persist:").is_err());
    }

    #[test]
    fn a_persistent_preview_profile_is_its_own_storage_and_never_the_ephemeral_default() {
        let id = "0123456789abcdef0123456789abcdef";
        assert_eq!(
            storage(&format!("preview-profile-{id}")).unwrap(),
            Storage::PreviewProfile(id.into())
        );
        assert!(Storage::PreviewProfile(id.into()).is_preview());
        // The ephemeral defaults stay in-memory contexts.
        assert_eq!(storage("preview-1").unwrap(), Storage::Memory);
        assert_eq!(storage("preview-visual-1").unwrap(), Storage::Memory);
        assert!(Storage::Memory.is_preview());
        assert!(!Storage::App.is_preview());
        // A malformed profile name is refused, never treated as an ephemeral context of that name.
        for bad in [
            "preview-profile-",
            "preview-profile-..",
            "preview-profile-../../x",
            "preview-profile-0123456789ABCDEF0123456789ABCDEF",
        ] {
            assert!(storage(bad).is_err(), "{bad}");
        }
    }
}
