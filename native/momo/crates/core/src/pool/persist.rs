//! The layout a window's tabs are saved as (`tabLayoutForWindow`); restoring one is `restoreLayout` (`api.rs`).

use std::collections::HashSet;

use serde_json::{Map, Value, json};

use super::split::{SplitNode, as_split_layout, map_split_leaves, read_remembered_splits};
use super::state::{Ctx, Entry, R};

impl Entry {
    /// The interrupted-turn marker may be newer than the layout. Both retain
    /// the same worker identity, without transferring checkout ownership.
    pub(super) fn save_bindings(&self, descriptor: &mut Map<String, Value>, max_former: usize) {
        if let Some(worktree) = super::layout::parse_worktree(self.worktree.as_ref()) {
            // Ownership is this launch's only: a restored tab is an ordinary worktree tab.
            descriptor.insert("worktree".into(), worktree);
        }
        if let Some(opener) = self
            .opened_by_session
            .as_ref()
            .filter(|opener| !opener.is_empty())
        {
            descriptor.insert("openedBy".into(), Value::from(opener.clone()));
            if let Some(device) = &self.opened_by_device {
                descriptor.insert("openedByDevice".into(), Value::from(device.clone()));
            }
        }
        // This launch's id joins the ones before it: an agent given any of them still reaches the session.
        if self
            .session_file
            .as_ref()
            .is_some_and(|file| !file.is_empty())
        {
            // Core recovery reuses the live id, which can already be in the saved history.
            let prior = self
                .former
                .as_ref()
                .filter(|(file, _)| Some(file) == self.session_file.as_ref())
                .into_iter()
                .flat_map(|(_, ids)| ids);
            let mut seen = HashSet::new();
            let ids: Vec<_> = std::iter::once(&self.tab_id)
                .chain(prior)
                .filter(|id| seen.insert(*id))
                .take(max_former)
                .collect();
            descriptor.insert("formerIds".into(), json!(ids));
        }
    }
}

impl Ctx {
    /// The shell's ordered list omits a closing window before its pool close runs. Only registered desktop windows
    /// from that list can contribute to the saved session. During quit we need no tab or window facts from main.
    pub(super) async fn desktop_layouts_to_save(&self, params: Value) -> R<Value> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            windows: Vec<i64>,
            quit_approved: bool,
            stored: Value,
        }
        let p: Params =
            serde_json::from_value(params).map_err(crate::server::Fault::invalid_params)?;
        if p.quit_approved {
            return Ok(Value::Null);
        }
        let mut live = Vec::new();
        for win in p.windows {
            if self.with(|pool| pool.windows.get(&win).is_some_and(|w| w.cwd.is_some())) {
                let layout = self.tab_layout(win, false, false).await?;
                if !layout.is_null() {
                    live.push(layout);
                }
            }
        }
        Ok(super::layout::layouts_to_save(live, &p.stored).map_or(Value::Null, Value::Array))
    }

    /// The serializable layout for the window, excluding transient run/status data. A paired device's window also
    /// names the stored sessions it views (another window owns them): after a relaunch it views them again.
    pub(super) async fn tab_layout_for_window(&self, win: i64) -> R<Value> {
        let (_, web) = self.window_facts(win).await?;
        self.tab_layout(win, web, false).await
    }

    /// Only the shell's in-memory snapshot can keep the ids of a still mounted page.
    pub(super) async fn recovery_layout(&self, win: i64) -> R<Value> {
        self.tab_layout(win, false, true).await
    }

    async fn tab_layout(&self, win: i64, web: bool, recovering: bool) -> R<Value> {
        let tabs: Vec<String> = self.with(|pool| {
            pool.entries
                .iter()
                .filter(|entry| {
                    (entry.win_id == win && !entry.hosted_view && !entry.preparing)
                        || (web && entry.session_file.is_some() && entry.shown_in(win))
                })
                .map(|entry| entry.tab_id.clone())
                .collect()
        });
        if tabs.is_empty() {
            return Ok(Value::Null);
        }
        let facts = self.facts(&tabs).await?;
        let mut refreshed: Vec<String> = Vec::new();
        let layout = self.with(|pool| {
            // A tab closed while its facts were read (`tab:close` runs on the hub between the two) is gone from the
            // pool: it is not saved, and every index below (active tab, splits) counts only the tabs that are.
            let tabs: Vec<String> = tabs
                .iter()
                .filter(|tab| pool.entry(tab).is_some())
                .cloned()
                .collect();
            if tabs.is_empty() {
                return Value::Null;
            }
            let active = pool.active_by_window.get(&win).cloned();
            let active_index = tabs
                .iter()
                .position(|tab| Some(tab) == active.as_ref())
                .unwrap_or(0);
            let split = pool.split_by_window.get(&win).cloned();
            let remembered = Value::Array(
                pool.remembered_by_window
                    .get(&win)
                    .map(|splits| splits.iter().map(|split| split.to_value()).collect())
                    .unwrap_or_default(),
            );
            let index_of = |tab: &str| tabs.iter().position(|candidate| candidate == tab);
            let splits = read_remembered_splits(
                &remembered,
                &mut |tab| index_of(tab).map(|index| index.to_string()),
                &mut HashSet::new(),
            );
            let max_former = pool.max_former_tab_ids;
            let mut descriptors = Vec::new();
            for tab in &tabs {
                // The opener's session file, not its tab id: a relaunch gives every tab a new id.
                let opener_file = pool
                    .entry(tab)
                    .and_then(|entry| entry.opened_by.as_ref())
                    .and_then(|opener| pool.entry(opener))
                    .and_then(|opener| opener.session_file.clone())
                    .filter(|file| !file.is_empty());
                let Some(entry) = pool.entry_mut(tab) else {
                    continue;
                };
                if let Some(file) = opener_file
                    && entry.opened_by_session.as_ref() != Some(&file)
                {
                    entry.opened_by_session = Some(file);
                    refreshed.push(tab.clone());
                }
                let mut descriptor = Map::new();
                descriptor.insert("cwd".into(), facts[tab.as_str()]["cwd"].clone());
                if let Some(id) = facts[tab.as_str()]["botChatId"].as_str() {
                    descriptor.insert("botChatId".into(), Value::from(id));
                }
                descriptor.insert("kind".into(), Value::from(entry.kind.clone()));
                if let Some(file) = entry.session_file.as_ref().filter(|file| !file.is_empty()) {
                    descriptor.insert("sessionPath".into(), Value::from(file.clone()));
                } else if !web
                    && entry.device.is_none()
                    && let Some(tag) = facts[tab.as_str()]["wslTabTag"].as_str()
                {
                    descriptor.insert("wslTabTag".into(), Value::from(tag));
                }
                if let Some(backend) = entry
                    .backend
                    .filter(|backend| *backend != crate::agent::BackendId::Omp)
                    && let Ok(value) = serde_json::to_value(backend)
                {
                    descriptor.insert("backend".into(), value);
                }
                if let Some(account_id) = entry.account_id.as_ref().filter(|id| !id.is_empty()) {
                    descriptor.insert("accountId".into(), Value::from(account_id.clone()));
                }
                if let Some(model_id) = entry.model_id.as_ref().filter(|id| !id.is_empty()) {
                    descriptor.insert("modelId".into(), Value::from(model_id.clone()));
                }
                if let Some(sub_provider) = entry.sub_provider.as_ref().filter(|id| !id.is_empty())
                {
                    descriptor.insert("subProvider".into(), Value::from(sub_provider.clone()));
                }
                if let Some(handle) = &entry.resume_handle
                    && let Ok(value) = serde_json::to_value(handle)
                {
                    descriptor.insert("resumeHandle".into(), value);
                }
                if entry.placeholder {
                    descriptor.insert("placeholder".into(), Value::from(true));
                }
                if let Some(device) = entry.device.as_ref().filter(|device| !device.is_empty()) {
                    descriptor.insert("device".into(), Value::from(device.clone()));
                }
                // Written even when the live title is null, so a cleared title cannot survive as a stale one until
                // the tab is spawned again.
                if let Some(Some(title)) = &entry.title {
                    descriptor.insert("title".into(), Value::from(title.clone()));
                    // A tab of another backend's title and who set it: a name typed before its session had a handle
                    // comes back with the tab and is never named over.
                    if let Some(source) = &entry.title_source {
                        descriptor.insert("titleSource".into(), Value::from(source.clone()));
                    }
                }
                // A relaunch brings it back off the strip as it was: an agent's tab is not the person's by restarting.
                if entry.agent_opened {
                    descriptor.insert("agentOpened".into(), Value::Bool(true));
                }
                if entry.background {
                    descriptor.insert("background".into(), Value::Bool(true));
                }
                entry.save_bindings(&mut descriptor, max_former);
                if recovering && entry.device.is_none() {
                    descriptor.insert("liveId".into(), json!(entry.tab_id));
                    descriptor.insert("liveOpener".into(), json!(entry.opened_by));
                    descriptor.insert("started".into(), json!(entry.status != "asleep"));
                }
                descriptors.push(Value::Object(descriptor));
            }
            let mut layout = Map::new();
            layout.insert("version".into(), Value::from(pool.layout_version));
            layout.insert("activeIndex".into(), Value::from(active_index));
            layout.insert("tabs".into(), Value::Array(descriptors));
            if let Some(split) = split {
                let mapped = map_split_leaves(&SplitNode::Split(Box::new(split)), &mut |tab| {
                    index_of(tab).map(|index| index.to_string())
                });
                if let Some(split) = as_split_layout(mapped) {
                    layout.insert("split".into(), split.to_value());
                }
            }
            if !splits.is_empty() {
                layout.insert(
                    "splits".into(),
                    Value::Array(splits.iter().map(|split| split.to_value()).collect()),
                );
            }
            Value::Object(layout)
        });
        for tab in &refreshed {
            self.push_opener(tab);
        }
        Ok(layout)
    }
}

#[tokio::test]
async fn repeated_core_recovery_keeps_eight_distinct_ids_in_order() {
    let (_profile, ctx) = super::desktop_resume::test_desktop_without_omp();
    let path = "/work/synthetic.jsonl";
    ctx.register_session_file("held", path).await.unwrap();
    let mut prior = vec!["held", "b", "c", "b", "d", "e", "f", "g", "h", "i"]
        .into_iter()
        .map(str::to_owned)
        .collect();
    for _ in 0..3 {
        ctx.with(|p| p.entries[0].former = Some((path.into(), prior)));
        let layout = ctx.recovery_layout(6).await.unwrap();
        let tab = &layout["tabs"][0];
        assert_eq!(tab["liveId"], "held");
        assert_eq!(
            tab["formerIds"],
            json!(["held", "b", "c", "d", "e", "f", "g", "h"])
        );
        prior = serde_json::from_value(tab["formerIds"].clone()).unwrap();
    }
}

#[tokio::test]
async fn desktop_recovery_keeps_a_mounted_id_and_one_owner_across_windows() {
    let (_profile, ctx) = super::desktop_resume::test_desktop_without_omp();
    let path = "/work/synthetic.jsonl";
    ctx.register_session_file("held", path).await.unwrap();
    ctx.with(|p| p.entries[0].opened_by = Some("parent".into()));
    let transient = ctx.recovery_layout(6).await.unwrap();
    let stored = ctx.tab_layout(6, false, false).await.unwrap();
    assert_eq!(transient["tabs"][0]["liveId"], "held");
    assert_eq!(transient["tabs"][0]["liveOpener"], "parent");
    assert_eq!(transient["tabs"][0]["started"], true);
    assert_eq!(stored["tabs"][0]["sessionPath"], path);
    for key in ["liveId", "liveOpener", "started"] {
        assert!(stored["tabs"][0].get(key).is_none());
    }
    assert_eq!(ctx.restore_tabs(7, &transient, true).await.unwrap(), 0);
    assert_eq!(ctx.with(|p| p.entries.len()), 1);
}
