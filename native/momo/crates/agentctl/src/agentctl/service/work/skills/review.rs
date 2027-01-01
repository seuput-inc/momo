//! One tool-free adviser per eligible completed turn. Only validated additions
//! enter the local revision journal. No transcript or model reply is logged.
mod idle;
mod model;
mod observe;
mod workflow;

use super::{hub::Target, *};
use crate::agentctl::{journal::attachments::sha256_hex, service::host::SessionPin};
use std::sync::{Arc, Weak};
use workflow::Workflow;

const COOLDOWN: u64 = 86_400_000;

// Like care's Recording, keep an inverse only after a successful change.
// The skill journal already owns the previous bytes, so don't copy them here.
struct Recording {
    turn: Weak<()>,
    session: SessionPin,
    key: String,
    id: String,
    digest: String,
    version: u32,
    added: String,
    name: String,
    reason: String,
}

#[derive(Default)]
pub(super) struct Background {
    receipts: Vec<Recording>,
    scheduled: bool,
    watchers: std::collections::HashMap<String, observe::Watch>,
}

impl AgentControl {
    fn review_target(&self, tab: &ControlTab) -> R<Target> {
        if let Some(bot) = self.skill_bot(tab) {
            Target::new(Path::new(&tab.cwd), Scope::Bot, Some(&bot))
        } else if tab.bot_chat_id.is_none() && !self.project_is_home(&tab.cwd) {
            Target::new(Path::new(&tab.cwd), Scope::Project, None)
        } else {
            fail("No writable skill scope.")
        }
    }

    fn may_review(&self, tab: &ControlTab) -> bool {
        self.host.state().full_enabled
            && !tab.agent_worker
            && !tab.hidden
            && !self.private_opener(tab)
            && tab.opened_by_session.is_none()
            && tab.worktree.is_none()
            && self.turn_scope_of(tab).is_none()
            && self.current_skill_session(tab)
    }

    fn prepare_review(
        &self,
        session: &SessionPin,
        turn: &Weak<()>,
        now: u64,
    ) -> Option<model::Review> {
        let _lifecycle = self.bot_moves.blocking_read();
        let state = self.host.state();
        let tab = state.tabs.iter().find(|t| session.held_by(t))?;
        if turn.strong_count() == 0 || !self.may_review(tab) {
            return None;
        }
        let target = self.review_target(tab).ok()?;
        bot_files::check_skill_destination(&target.folder).ok()?;
        model::Review::prepare(&mut self.skills.relock(), &target, now)
            .ok()
            .flatten()
    }

    fn record_skill(
        &self,
        session: SessionPin,
        turn: Weak<()>,
        review: model::Review,
        proposal: model::Proposal,
        now: u64,
    ) -> R<()> {
        let _lifecycle = self.bot_moves.blocking_read();
        let state = self.host.state();
        let Some(tab) = state.tabs.iter().find(|t| session.held_by(t)) else {
            return Ok(());
        };
        if turn.strong_count() == 0 || !self.may_review(tab) {
            return Ok(());
        }
        let target = self.review_target(tab)?;
        let mut store = self.skills.relock();
        let model::Proposal {
            name,
            description,
            lesson,
            reason,
        } = proposal;
        if target.key("") != review.scope {
            return Ok(());
        }
        let key = target.key(&name);
        let rel = target.scope.file(&name);
        let existing = store.owner_skill(&target, &name)?;
        let (mut history, old, action, added) = match (existing, description) {
            (Some(skill), None) => {
                if !skill.enabled
                    || !skill.history.reviewable()
                    || !review.candidates.iter().any(|c| {
                        c.name == name
                            && c.digest == skill.history.digest()
                            && c.version == skill.history.version()
                    })
                    || skill.history.modified() != Some(modified(&target.folder, &rel)?)
                    || skill.history.changed_at().is_none()
                {
                    return Ok(());
                }
                (
                    skill.history,
                    Some(skill.content),
                    "patch",
                    format!("- {lesson}\n"),
                )
            }
            (None, Some(description)) => (
                History::default(),
                None,
                "create",
                skill_markdown(&name, &description, &format!("- {lesson}")),
            ),
            _ => return Ok(()),
        };
        let next = format!("{}{added}", old.as_deref().unwrap_or_default());
        if next.len() > model::MAX_SKILL
            || !model::safe(&next)
            || scan::scan(&next).risk != scan::Risk::Pass
            || !model::Review::can_record(&mut store, &target, now, old.is_none(), &lesson)?
        {
            return Ok(());
        }
        let guard = || {
            turn.strong_count() > 0
                && self.may_review(tab)
                && self.review_target(tab).is_ok_and(|t| t.key(&name) == key)
                && matches!(
                    bot_files::read_text(&target.folder, &target.scope.disabled(&name)),
                    Ok(None)
                )
        };
        store.replace_checked(
            &Change {
                key: &key,
                folder: &target.folder,
                rel: &rel,
                old: old.as_deref(),
                action,
                now,
                reason: Some(reason.clone()),
            },
            &mut history,
            &next,
            Some((self, &guard)),
        )?;
        let receipts = &mut store.background.receipts;
        receipts.retain(|r| r.turn.strong_count() > 0 && r.key != key);
        receipts.push(Recording {
            session,
            turn,
            id: sha256_hex(format!("{key}:{now}:{}", history.digest()).as_bytes()),
            key,
            version: history.version(),
            digest: history.digest().into(),
            added,
            name,
            reason,
        });
        Ok(())
    }

    pub(super) fn review_receipt(
        &self,
        tab_id: &str,
        path: Option<&str>,
        undo: Option<&str>,
    ) -> R<Value> {
        let state = self.host.state();
        let mut store = self.skills.relock();
        let found = store.background.receipts.iter().find_map(|r| {
            let tab = state.tabs.iter().find(|t| {
                r.session.held_by(t)
                    && path.map_or(t.tab_id == tab_id, |p| t.session_path.as_deref() == Some(p))
            })?;
            (r.turn.strong_count() > 0 && self.may_review(tab)).then_some((r, tab))
        });
        let Some((receipt, tab)) = found else {
            return if undo.is_some() {
                fail("This review is no longer current.")
            } else if state.tabs.iter().any(|tab| {
                path.map_or(tab.tab_id == tab_id, |p| {
                    tab.session_path.as_deref() == Some(p)
                }) && self.may_review(tab)
                    && tab
                        .lane_tab
                        .as_ref()
                        .and_then(|lane| store.background.watchers.get(lane))
                        .is_some_and(|watch| !watch.pending.is_finished())
            }) {
                Ok(json!({"pending":true}))
            } else {
                Ok(Value::Null)
            };
        };
        let action = if receipt.version == 1 {
            "create"
        } else {
            "patch"
        };
        let target = self.review_target(tab)?;
        let name = receipt.name.clone();
        let key = target.key(&name);
        if receipt.key != key || undo.is_some_and(|id| id != receipt.id) {
            return fail("This review is no longer current.");
        }
        let Some(id) = undo else {
            let mut row = json!({"id":receipt.id,"name":name,"reason":receipt.reason,"action":action,"added":receipt.added,
                "scope":target.scope.label(),"bot":target.bot,"cwd":tab.cwd,"digest":receipt.digest});
            let digest = receipt.digest.clone();
            let skill = store.checked_skill(&target, &name, &digest)?;
            if !skill.enabled {
                return Ok(Value::Null);
            }
            row["pinned"] = json!(skill.history.curation.pinned);
            return Ok(row);
        };
        let (version, digest, turn) = (
            receipt.version,
            receipt.digest.clone(),
            receipt.turn.clone(),
        );
        let mut skill = store.checked_skill(&target, &name, &digest)?;
        if !skill.enabled
            || skill.history.protected()
            || skill.history.version() != version
            || skill.history.modified() != Some(modified(&target.folder, &skill.rel)?)
            || turn.strong_count() == 0
        {
            return fail("Skill changed after review.");
        }
        if version == 1 {
            // Keep the entry recoverable and prevent the next turn recreating it.
            store.set_enabled(&target, &name, &skill, false)?;
        } else {
            let previous = store.restore(&key, &skill.history, version - 1)?;
            if !model::safe(&previous) || scan::scan(&previous).risk != scan::Risk::Pass {
                return fail("Invalid previous revision.");
            }
            store.replace_checked(
                &Change {
                    folder: &target.folder,
                    rel: &skill.rel,
                    key: &key,
                    old: Some(&skill.content),
                    action: "rollback",
                    now: self.now() as u64,
                    reason: None,
                },
                &mut skill.history,
                &previous,
                Some((self, &|| turn.strong_count() > 0 && self.may_review(tab))),
            )?;
        }
        store.background.receipts.retain(|r| r.id != id);
        Ok(Value::Null)
    }
}

#[cfg(test)]
mod tests;
