//! One low-frequency sweep per control service, even with several open tabs.
//! Wait for quiet, and release the skill lock between folders.
use super::*;
use std::time::Duration;

impl AgentControl {
    pub(in crate::agentctl::service::work::skills) fn schedule_curation(&self) {
        let mut store = self.skills.relock();
        if store.background.scheduled {
            return;
        }
        store.background.scheduled = true;
        let owner = Arc::downgrade(&self.0);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(300)).await;
                let Some(control) = owner.upgrade().map(AgentControl) else {
                    break;
                };
                if control.host.port().is_closed() {
                    break;
                }
                if !control.idle_for_skills() {
                    continue;
                }
                if let Ok(true) = tokio::task::spawn_blocking(move || control.sweep_skills()).await
                {
                    tokio::time::sleep(Duration::from_millis(COOLDOWN)).await;
                }
            }
        });
    }

    fn idle_for_skills(&self) -> bool {
        let state = self.host.state();
        state.enabled
            && state.full_enabled
            && state.tabs.iter().all(|t| !t.busy && t.asks.is_empty())
    }

    fn sweep_skills(&self) -> bool {
        let _lifecycle = self.bot_moves.blocking_read();
        let mut targets = vec![(self.momo_home.clone(), Scope::Global, None)];
        let mut projects = std::collections::HashSet::new();
        for tab in &self.host.state().tabs {
            if self.may_review(tab)
                && self.skill_bot(tab).is_none()
                && tab.bot_chat_id.is_none()
                && !self.project_is_home(&tab.cwd)
                && projects.insert(tab.cwd.clone())
            {
                targets.push((tab.cwd.clone().into(), Scope::Project, None));
            }
        }
        for bot in self.bots().all() {
            if bot.moving.is_none() {
                targets.push((bot.folder.clone().into(), Scope::Bot, Some(bot.id.clone())));
            }
        }
        for (folder, scope, bot) in targets {
            if !self.idle_for_skills() {
                return false;
            }
            if self
                .skills
                .relock()
                .curate_idle(&folder, scope, bot.as_deref(), self.now() as u64)
                .is_err()
            {
                eprintln!("[skills] skipped an unavailable folder during idle curation");
            }
        }
        true
    }
}
