//! Curation shares the private revision journal and the owner's reversible
//! disable/enable path. Never rename a manual, installed, or untracked skill.
use super::{hub::Target, learning::Skill, *};
use serde::Serialize;

const DAY: u64 = 86_400_000;

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub(super) struct Curation {
    pub pinned: bool,
    pub archived: bool,
    pub stale_since: Option<u64>,
    last_used: Option<u64>,
}

impl Curation {
    pub(super) fn annotate(
        &self,
        seen: &mut std::collections::HashMap<String, String>,
        name: &str,
        enabled: bool,
        body: &str,
        row: &mut Value,
    ) {
        row["pinned"] = json!(self.pinned);
        row["stale"] = json!(enabled && self.stale_since.is_some());
        row["archived"] = json!(!enabled && self.archived);
        // Compare instructions within this folder only. Retain no source text,
        // and never merge or disable a procedure based on a match.
        if enabled && !body.is_empty() {
            let digest = crate::agentctl::journal::attachments::sha256_hex(body.as_bytes());
            let first = seen.entry(digest).or_insert_with(|| name.to_owned());
            if first != name {
                row["duplicateOf"] = json!(first);
            }
        }
    }

    pub(super) fn touch(&mut self, now: u64) -> bool {
        let changed = self.last_used.is_none_or(|last| now > last);
        if changed {
            self.last_used = Some(now);
        }
        self.stale_since.take().is_some() || changed
    }
}

impl Store {
    pub(super) fn set_pinned(
        &mut self,
        target: &Target,
        name: &str,
        skill: &mut Skill,
        pinned: bool,
    ) -> R<()> {
        let state = &mut skill.history.curation;
        state.pinned = pinned;
        state.stale_since = None;
        self.save(&target.key(name), &skill.history)
    }

    pub(super) fn curate_idle(
        &mut self,
        folder: &Path,
        scope: Scope,
        bot: Option<&str>,
        now: u64,
    ) -> R<()> {
        let target = Target::new(folder, scope, bot)?;
        bot_files::check_skill_destination(folder)?;
        for name in names(folder, scope)? {
            let Ok(Some(mut skill)) = self.owner_skill(&target, &name) else {
                continue;
            };
            if !skill.enabled
                || !skill.history.reviewable()
                || skill.history.modified().is_none()
                || skill.history.modified() != modified(folder, &skill.rel).ok()
            {
                continue;
            }
            let key = target.key(&name);
            let state = &mut skill.history.curation;
            let Some(last) = state.last_used else {
                // A pre-upgrade journal can't date its last use.
                state.touch(now);
                self.save(&key, &skill.history)?;
                continue;
            };
            let age = now.saturating_sub(last);
            if age < 30 * DAY {
                continue;
            }
            match state.stale_since {
                None => {
                    state.stale_since = Some(now);
                    self.save(&key, &skill.history)?;
                }
                // Even after a long absence, show stale before archiving.
                Some(at) if age >= 90 * DAY && now.saturating_sub(at) >= DAY => {
                    self.move_skill(&target, &name, &skill, false, true)?;
                }
                Some(_) => {}
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use attribution::Exposure;

    fn create(store: &mut Store, target: &Target, name: &str, owner: bool) {
        store
            .apply(
                target,
                &Args {
                    action: "create".into(),
                    owner_authored: owner,
                    name: Some(name.into()),
                    description: Some(format!("Check {name}")),
                    body: Some("Run checks then compare results.".into()),
                    ..Args::default()
                },
                1,
            )
            .unwrap();
    }

    fn sweep(store: &mut Store, target: &Target, day: u64) {
        store
            .curate_idle(
                &target.folder,
                target.scope,
                target.bot.as_deref(),
                day * DAY + 1,
            )
            .unwrap();
    }

    fn row(store: &mut Store, target: &Target, name: &str) -> Value {
        store
            .rows(target, None)
            .unwrap()
            .into_iter()
            .find(|r| r["name"] == name)
            .unwrap()
    }

    #[test]
    fn stale_then_archive_then_restore_keeps_bytes_and_history_across_restarts() {
        let tmp = tempfile::tempdir().unwrap();
        let journal = tmp.path().join("items");
        let mut store = Store::new(Some(&journal));
        let target = Target::new(tmp.path(), Scope::Project, None).unwrap();
        let name = "verify";
        create(&mut store, &target, name, false);
        let original = store.owner_skill(&target, name).unwrap().unwrap();
        sweep(&mut store, &target, 29);
        assert_eq!(row(&mut store, &target, name)["stale"], false);
        sweep(&mut store, &target, 30);
        assert_eq!(row(&mut store, &target, name)["stale"], true);
        let mut store = Store::new(Some(&journal));
        sweep(&mut store, &target, 89);
        assert_eq!(row(&mut store, &target, name)["enabled"], true);
        sweep(&mut store, &target, 90);
        assert_eq!(row(&mut store, &target, name)["archived"], true);
        assert!(!tmp.path().join(&original.rel).exists());
        let mut store = Store::new(Some(&journal));
        let archived = store
            .checked_skill(&target, name, original.history.digest())
            .unwrap();
        assert!(!archived.enabled);
        assert_eq!(archived.content, original.content);
        store.set_enabled(&target, name, &archived, true).unwrap();
        sweep(&mut store, &target, 91);
        let row = row(&mut store, &target, name);
        assert_eq!(row["enabled"], true);
        assert_eq!(row["archived"], false);
        assert_eq!(row["stale"], false);
        assert_eq!(row["version"], 1);
        assert_eq!(
            fs::read_to_string(tmp.path().join(&original.rel)).unwrap(),
            original.content
        );
    }

    #[test]
    fn protects_pins_owner_edits_and_recent_uses_without_scoring_routed_excerpts() {
        let tmp = tempfile::tempdir().unwrap();
        let mut store = Store::new(None);
        let target = Target::new(tmp.path(), Scope::Bot, Some("ada")).unwrap();
        for name in [
            "pinned", "owner", "edited", "viewed", "bound", "routed", "manual",
        ] {
            create(&mut store, &target, name, name == "owner");
        }
        sweep(&mut store, &target, 30);
        let mut pinned = store.owner_skill(&target, "pinned").unwrap().unwrap();
        store
            .set_pinned(&target, "pinned", &mut pinned, true)
            .unwrap();
        assert!(!pinned.history.reviewable());
        fs::write(tmp.path().join(Scope::Bot.file("edited")), "Owner edit").unwrap();
        for (name, stage) in [
            ("viewed", Exposure::Viewed),
            ("bound", Exposure::Bound),
            ("routed", Exposure::Routed),
        ] {
            let mut skill = store.owner_skill(&target, name).unwrap().unwrap();
            assert!(skill.history.expose("session", stage));
            if stage == Exposure::Routed {
                assert!(!skill.history.admit("session", "verification"));
            }
            store.save(&target.key(name), &skill.history).unwrap();
        }
        let mut manual = store.owner_skill(&target, "manual").unwrap().unwrap();
        manual.history.record(true, 0, None);
        store.save(&target.key("manual"), &manual.history).unwrap();
        sweep(&mut store, &target, 90);
        for item in store.rows(&target, None).unwrap() {
            assert_eq!(item["enabled"], true, "{item}");
            assert_eq!(item["pinned"], item["name"] == "pinned");
            assert_eq!(item["stale"], false);
        }
    }

    #[test]
    fn long_gaps_and_legacy_journals_still_get_a_grace_period() {
        let tmp = tempfile::tempdir().unwrap();
        let target = Target::new(tmp.path(), Scope::Global, None).unwrap();
        let mut store = Store::new(None);
        create(&mut store, &target, "legacy", false);
        let mut skill = store.owner_skill(&target, "legacy").unwrap().unwrap();
        skill.history.curation = Curation::default();
        store.save(&target.key("legacy"), &skill.history).unwrap();
        sweep(&mut store, &target, 100);
        assert_eq!(row(&mut store, &target, "legacy")["stale"], false);
        sweep(&mut store, &target, 200);
        sweep(&mut store, &target, 200);
        let item = row(&mut store, &target, "legacy");
        assert_eq!(item["enabled"], true);
        assert_eq!(item["stale"], true);
        sweep(&mut store, &target, 201);
        assert_eq!(row(&mut store, &target, "legacy")["archived"], true);
    }

    #[test]
    fn duplicate_instructions_are_suggested_without_merging_files() {
        let tmp = tempfile::tempdir().unwrap();
        let mut store = Store::new(None);
        let target = Target::new(tmp.path(), Scope::Bot, Some("ada")).unwrap();
        for name in ["first", "second", "third"] {
            create(&mut store, &target, name, false);
        }
        fs::write(tmp.path().join(Scope::Bot.file("third")), "Other workflow").unwrap();
        let rows = store.rows(&target, None).unwrap();
        assert_eq!(rows[1]["duplicateOf"], "first");
        assert!(rows[0].get("duplicateOf").is_none());
        assert!(rows[2].get("duplicateOf").is_none());
        assert!(rows.iter().all(|row| row["enabled"] == true));
    }
}
