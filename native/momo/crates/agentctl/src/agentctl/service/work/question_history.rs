//! The question inbox's history on this computer: what ends a question outside the items hands it over here, and a
//! window or a paired computer reads it as protocol 2's `questionHistory`, which answers for this computer alone. The
//! reader puts the computers together.
//!
//! The owner's own windows and pages see every row. What goes to a paired computer leaves out each question of a chat
//! hidden from agents (`sidebar.agentHidden`), and one whose chat cannot be told. A deleted session's rows are dropped.

use std::path::Path;

use serde_json::{Value, json};

use super::super::AgentControl;
use super::super::fail::{Fail, R};
use super::super::types::Schedule;
use super::items::item_store_error;
use super::items_feed::is_bot_schedule;
use crate::agent::{BackendId, ResumeHandle};
use crate::agentctl::journal::items::{
    HistoryCursor, ItemQuestion, QuestionEntry, lists_conversation,
};
use crate::agentctl::service::host::canonical_local_path_key;

/// Which chats a paired computer may not hear about.
struct HiddenChats {
    paths: Vec<String>,
    keys: Vec<String>,
    /// Chats a tab holds now that the host counts as hidden, by whatever name hid them.
    open: Vec<String>,
    profile: Option<std::path::PathBuf>,
}

impl HiddenChats {
    fn has(&self, session: &str, backend: Option<BackendId>) -> bool {
        if self.open.iter().any(|path| path == session) {
            return true;
        }
        if self.paths.is_empty() {
            return false;
        }
        let key = canonical_local_path_key(session);
        self.keys.contains(&key)
            || self
                .paths
                .iter()
                .any(|path| lists_conversation(path, session))
            || backend
                .filter(|backend| *backend != BackendId::Omp)
                .zip(self.profile.as_deref())
                .is_some_and(|(backend, profile)| {
                    crate::sessions::agent_journal_hidden(
                        profile,
                        &self.paths,
                        &ResumeHandle::new(backend, session),
                    )
                })
    }

    /// An item always names its bot's chat, a session's question its session once that is saved.
    fn covers(&self, entry: &QuestionEntry) -> bool {
        match entry.session.as_deref() {
            Some(session) => self.has(session, entry.backend),
            None => matches!(entry.source.as_str(), "ask" | "approval"),
        }
    }
}

impl AgentControl {
    /// A question the owner's inbox listed ended outside the items: a session's, a tool approval or an access request.
    pub fn record_question(&self, entry: QuestionEntry) {
        self.items().record_question(entry);
        self.items_v2_changed(false, false);
    }

    /// The owner let `asker` (a row of `SchedulesState.asking`) use a bot's connector, or did not.
    pub(crate) fn record_access(&self, schedule: &Value, asker: &Value, allow: bool, at: i64) {
        let Ok(schedule) = serde_json::from_value::<Schedule>(schedule.clone()) else {
            return;
        };
        let word = |key: &str| asker[key].as_str().unwrap_or_default().to_owned();
        let Some((bot, session)) = self
            .bots()
            .all()
            .iter()
            .find(|bot| is_bot_schedule(bot, &schedule))
            .map(|bot| (bot.id.clone(), bot.home.clone()))
        else {
            return;
        };
        let event = serde_json::to_value(&schedule.draft.frequency).unwrap_or_default();
        let asked_at = crate::agentctl::journal::items::parse_iso(&word("at"));
        self.record_question(QuestionEntry {
            key: format!("access:{}:{}:{at}", schedule.id, word("person")),
            source: "access".to_owned(),
            bot: Some(bot),
            session,
            title: word("name"),
            service: event["event"]["source"].as_str().map(str::to_owned),
            question: ItemQuestion::default(),
            outcome: "answered".to_owned(),
            confirmed: Some(allow),
            asked_at: asked_at.map(|at| at.round() as i64),
            at,
            ..Default::default()
        });
    }

    /// A paired computer never learns of a hidden chat; when what is hidden cannot be read, it gets no answer at all.
    fn hidden_chats(&self) -> R<HiddenChats> {
        let state = self.host.state();
        let paths = match state.prefs_file.as_deref() {
            Some(file) => crate::sessions::ipc::peer::hidden_paths(file)
                .map_err(|fault| Fail::other(fault.message))?,
            None => Vec::new(),
        };
        Ok(HiddenChats {
            keys: paths
                .iter()
                .map(|path| canonical_local_path_key(path))
                .collect(),
            open: state
                .tabs
                .iter()
                .filter(|tab| tab.hidden && tab.device.is_none())
                .filter_map(|tab| tab.session_path.clone())
                .collect(),
            profile: state
                .prefs_file
                .as_deref()
                .and_then(|file| Path::new(file).parent())
                .map(Path::to_owned),
            paths,
        })
    }

    pub(super) fn question_history(&self, before: Option<HistoryCursor>, peer: bool) -> R<Value> {
        let hidden = if peer {
            Some(self.hidden_chats()?)
        } else {
            None
        };
        let gone = |entry: &QuestionEntry| {
            matches!(entry.source.as_str(), "ask" | "approval")
                && entry.session.as_deref().is_some_and(|session| {
                    crate::sessions::deleted::has_of(session, None, entry.backend)
                })
        };
        let shows =
            |entry: &QuestionEntry| hidden.as_ref().is_none_or(|hidden| !hidden.covers(entry));
        let (owner, rows, next) = {
            let mut items = self.items();
            let owner = items.question_owner().map_err(item_store_error)?;
            let (rows, next) = items
                .question_history(before, gone, shows)
                .map_err(item_store_error)?;
            (owner, rows, next)
        };
        let bots = self.bots();
        let history: Vec<Value> = rows
            .into_iter()
            .map(|entry| {
                let mut row = json!(entry);
                row["key"] = json!(format!("{owner}/{}", entry.key));
                if let Some(bot) = &entry.bot
                    && let Some(bot) = bots.all().iter().find(|known| known.id == *bot)
                {
                    row["botName"] = json!(bot.name);
                }
                // The deciding bot goes out by name, and to a paired computer only while its own chat is not hidden.
                let decider = entry
                    .decided_by
                    .as_ref()
                    .or(entry
                        .bot
                        .as_ref()
                        .filter(|_| entry.outcome == "self_decided"))
                    .and_then(|bot| bots.all().iter().find(|known| known.id == *bot))
                    .filter(|bot| {
                        let home = bot.home.as_deref();
                        hidden
                            .as_ref()
                            .is_none_or(|hidden| home.is_some_and(|home| !hidden.has(home, None)))
                    });
                if let Some(fields) = row.as_object_mut() {
                    fields.remove("backend");
                    fields.remove("decidedBy");
                    if let Some(bot) = decider {
                        fields.insert("decidedBy".into(), json!(bot.name));
                    }
                }
                row
            })
            .collect();
        Ok(json!({
            "protocol": 2,
            "history": history,
            "next": next.map(|(at, number)| json!({"at": at, "number": number})),
        }))
    }
}
