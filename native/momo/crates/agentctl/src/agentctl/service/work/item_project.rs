//! The project an item's work runs in, as the lists label it (`project` of an item row): the item's own worker, else
//! the newest session it links that runs in one. Its folder is the open tab's, whether or not the bot keeps a worker
//! record of it, else the one that record kept. Named as the sidebar names it (the person's name for the project
//! first), else by the repository the folder is a checkout of, else by the folder. With the name go the project's
//! folder and, when it is not this one, the computer that has it (`projectFolder`, `projectDevice`), by which a list
//! draws the picture the sidebar has for it. A bot's own folder and a project-less chat are no project: the row has no
//! label.

use std::path::Path;

use super::bots::worker_tab;
use super::items::{linked_tab, work_tab};
use crate::agentctl::journal::bots::BotRecord;
use crate::agentctl::journal::items::ItemRecord;
use crate::agentctl::service::host::HostState;
use crate::remote::devices::tab::is_momo_worktree_folder;
use crate::routines::sidebar_projects::{Listed, Shown};

/// Where a session works: its folder, the repository's main checkout when it is a worktree of one, and the paired
/// computer whose disk has them (none: this one).
struct Place<'a> {
    cwd: &'a str,
    base: Option<&'a str>,
    device: Option<&'a str>,
}

#[derive(Debug, PartialEq)]
pub(super) struct ItemProject {
    pub name: String,
    /// None: only the name is left of it (a removed worktree's repository).
    pub folder: Option<String>,
    pub device: Option<String>,
}

pub(super) fn item_project(
    item: &ItemRecord,
    bot: Option<&BotRecord>,
    state: &HostState,
    listed: &Listed,
) -> Option<ItemProject> {
    let of_tab = |tab: &'_ crate::agentctl::service::types::ControlTab| {
        let place = Place {
            cwd: &tab.cwd,
            base: tab.worktree.as_ref().map(|tree| tree.base_cwd.as_str()),
            device: tab.device.as_deref(),
        };
        project_at(&place, bot, listed)
    };
    if let Some(tab) = item.work.as_ref().and_then(|work| work_tab(state, work))
        && let Some(project) = of_tab(tab)
    {
        return Some(project);
    }
    let workers = bot.map_or(&[][..], |bot| &bot.workers);
    let sessions = item
        .links
        .iter()
        .rev()
        .filter(|link| link.kind == "session");
    let managed = item.work.as_ref().and_then(|work| work.session.as_deref());
    managed
        .into_iter()
        .chain(sessions.map(|link| link.target.as_str()))
        .find_map(|session| {
            let Some(worker) = workers.iter().rev().find(|worker| {
                worker.session == session
                    || worker_tab(worker, &state.tabs).is_some_and(|tab| tab.tab_id == session)
            }) else {
                return linked_tab(state, item, session).and_then(of_tab);
            };
            if let Some(tab) = worker_tab(worker, &state.tabs) {
                return of_tab(tab);
            }
            let place = Place {
                cwd: &worker.cwd,
                base: None,
                device: worker.device.as_deref(),
            };
            project_at(&place, bot, listed)
        })
}

fn project_at(place: &Place, bot: Option<&BotRecord>, listed: &Listed) -> Option<ItemProject> {
    let cwd = place.cwd.trim();
    if cwd.is_empty()
        || listed.is_home_ground(cwd)
        || bot.is_some_and(|bot| listed.same(&bot.folder, cwd))
    {
        return None;
    }
    let here = place.device.is_none();
    let project = |name: String, folder: Option<String>| ItemProject {
        name,
        folder,
        device: place.device.map(str::to_owned),
    };
    let shown = |Shown { name, folder }: Shown| project(name, Some(folder));
    let base = place.base.filter(|base| !base.is_empty());
    if here
        && let Some(found) = base
            .and_then(|base| listed.project(base))
            .or_else(|| listed.project(cwd))
    {
        return Some(shown(found));
    }
    let root = match base {
        Some(base) => Some(base.to_owned()),
        None if here => repository(Path::new(cwd)),
        None => None,
    };
    if let Some(root) = root {
        if let Some(found) = here.then(|| listed.project(&root)).flatten() {
            return Some(shown(found));
        }
        return Some(project(folder_name(&root)?, Some(root)));
    }
    // A worktree Momo made and has since removed still says its repository: `…/momo/workspaces/<repo>/<name>`. On
    // another computer it may well be there, so its folder goes along for that computer to look.
    if is_momo_worktree_folder(cwd)
        && let Some(repo) = cwd
            .split(['/', '\\'])
            .rev()
            .filter(|part| !part.is_empty())
            .nth(1)
        && repo != "workspaces"
        && cwd.contains("workspaces")
    {
        let folder = (!here).then(|| cwd.to_owned());
        return Some(project(without_hash(repo).to_owned(), folder));
    }
    Some(project(folder_name(cwd)?, Some(cwd.to_owned())))
}

/// The main checkout of the repository `cwd` is in, read from the nearest `.git` above it (no git process).
fn repository(cwd: &Path) -> Option<String> {
    let top = cwd
        .ancestors()
        .find(|folder| folder.join(".git").exists())?;
    crate::fs::linked_root(top).or_else(|| Some(top.to_str()?.to_owned()))
}

/// `<repo>` of a workspaces folder named `<repo>-<hash7>` (`paths::repo_workspace_names`).
fn without_hash(name: &str) -> &str {
    match name.rsplit_once('-') {
        Some((repo, hash))
            if !repo.is_empty()
                && hash.len() == 7
                && hash
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) =>
        {
            repo
        }
        _ => name,
    }
}

fn folder_name(path: &str) -> Option<String> {
    path.split(['/', '\\'])
        .rfind(|part| !part.is_empty())
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(cwd: &str, base: Option<&str>, here: bool, listed: &Listed) -> Option<ItemProject> {
        let bot = BotRecord {
            folder: "/bots/ada".into(),
            ..BotRecord::default()
        };
        let device = (!here).then_some("desk");
        project_at(&Place { cwd, base, device }, Some(&bot), listed)
    }

    fn name(cwd: &str, base: Option<&str>, here: bool, listed: &Listed) -> Option<String> {
        Some(found(cwd, base, here, listed)?.name)
    }

    /// The folder and the computer a row's picture is looked up by.
    fn at(cwd: &str, base: Option<&str>, here: bool, listed: &Listed) -> (String, Option<String>) {
        let project = found(cwd, base, here, listed).unwrap();
        (project.folder.unwrap_or_default(), project.device)
    }

    #[test]
    fn a_folder_is_named_as_the_sidebar_names_its_project() {
        let listed = Listed::of(
            &["/code/shop", "/code/shop/api"],
            &[("/trees/fix", "/code/shop")],
            &[("/code/shop", "Shop front")],
            &["/momo/chats"],
        );
        let says = |cwd: &str| name(cwd, None, true, &listed);
        assert_eq!(says("/code/shop").as_deref(), Some("Shop front"));
        assert_eq!(says("/code/shop/web").as_deref(), Some("Shop front"));
        // The nearest project wins, and a name that only starts alike is another folder.
        assert_eq!(says("/code/shop/api/src").as_deref(), Some("api"));
        assert_eq!(says("/code/shopping").as_deref(), Some("shopping"));
        assert_eq!(says("/trees/fix").as_deref(), Some("Shop front"));
        assert_eq!(
            name("/gone/tree", Some("/code/shop"), true, &listed).as_deref(),
            Some("Shop front")
        );
        // No project: the bot's own folder, a chat without a project, no folder.
        for none in ["/bots/ada", "/momo/chats", "/momo/chats/today", " "] {
            assert_eq!(says(none), None, "{none}");
        }
        // Another computer's folder is never looked up in this computer's list.
        assert_eq!(
            name("/code/shop", None, false, &listed).as_deref(),
            Some("shop")
        );
        // The picture's folder is the project's own as the sidebar keys it, a worktree's its main checkout.
        let here = |folder: &str| (folder.to_owned(), None);
        let desk = |folder: &str| (folder.to_owned(), Some("desk".to_owned()));
        for (cwd, base, folder) in [
            ("/code/shop/web", None, "/code/shop"),
            ("/code/shop/api/src", None, "/code/shop/api"),
            ("/trees/fix", None, "/code/shop"),
            ("/gone/tree", Some("/code/shop"), "/code/shop"),
            ("/code/shopping", None, "/code/shopping"),
        ] {
            assert_eq!(at(cwd, base, true, &listed), here(folder), "{cwd}");
        }
        assert_eq!(
            at("/trees/fix", Some("/code/shop"), false, &listed),
            desk("/code/shop")
        );
        assert_eq!(
            at("/code/shop/web", None, false, &listed),
            desk("/code/shop/web")
        );
    }

    #[test]
    fn a_linked_session_without_a_worker_record_still_names_its_project() {
        let state: HostState = serde_json::from_value(serde_json::json!({ "tabs": [
            { "tabId": "t1", "status": "ready", "cwd": "/code/shop", "sessionPath": "/s/one.jsonl" },
            { "tabId": "t2", "status": "ready", "cwd": "/code/api", "sessionPath": "/s/two.jsonl" },
            { "tabId": "t3", "status": "ready", "cwd": "/far/web", "sessionPath": "/s/one.jsonl", "device": "desk" },
            { "tabId": "t4", "status": "ready", "cwd": "/bots/ada", "sessionPath": "/s/home.jsonl" },
        ] }))
        .unwrap();
        let bot = BotRecord {
            folder: "/bots/ada".into(),
            ..BotRecord::default()
        };
        let listed = Listed::of(&["/code/shop"], &[], &[("/code/shop", "Shop front")], &[]);
        let linked = |targets: &[&str], work: Option<serde_json::Value>| {
            let links: Vec<_> = targets
                .iter()
                .map(|target| serde_json::json!({ "kind": "session", "ref": target }))
                .collect();
            let mut item = ItemRecord {
                links: serde_json::from_value(links.into()).unwrap(),
                ..ItemRecord::default()
            };
            item.work = work.map(|work| serde_json::from_value(work).unwrap());
            Some(item_project(&item, Some(&bot), &state, &listed)?.name)
        };
        // By its session file or its tab, the newest that runs in a project first.
        assert_eq!(
            linked(&["/s/one.jsonl"], None).as_deref(),
            Some("Shop front")
        );
        assert_eq!(linked(&["t2"], None).as_deref(), Some("api"));
        assert_eq!(
            linked(&["t2", "/s/one.jsonl", "/s/home.jsonl"], None).as_deref(),
            Some("Shop front")
        );
        // The item's own worker, on its computer, also after its assignment was released.
        let work = |released: bool| {
            serde_json::json!({
                "generation": 1, "requestedBy": "b", "effectKey": "e", "device": "desk",
                "released": released, "acceptedTab": null, "session": "/s/one.jsonl",
            })
        };
        for released in [false, true] {
            assert_eq!(linked(&[], Some(work(released))).as_deref(), Some("web"));
        }
        // No tab holds it and no record names its folder: no label, never a guess.
        assert_eq!(linked(&["/s/gone.jsonl", "/s/home.jsonl"], None), None);
    }

    #[test]
    fn an_unlisted_folder_is_named_by_its_repository() {
        let listed = Listed::default();
        let gone = |cwd: &str| name(cwd, None, false, &listed);
        assert_eq!(
            gone("/u/momo/workspaces/shop/agent-1").as_deref(),
            Some("shop")
        );
        assert_eq!(
            gone("/u/momo/workspaces/shop-0a1b2c3/agent-1").as_deref(),
            Some("shop")
        );
        assert_eq!(gone(r"C:\code\Shop").as_deref(), Some("Shop"));
        // A removed worktree of this computer has a name and no folder; another computer can look for its own.
        let tree = "/u/momo/workspaces/shop/agent-1";
        assert_eq!(found(tree, None, true, &listed).unwrap().folder, None);
        assert_eq!(at(tree, None, false, &listed).0, tree);
        let dir = crate::fs::disk::make_temp_dir("momo-item-project-").unwrap();
        let (main, tree) = (dir.join("shop"), dir.join("agent-9"));
        std::fs::create_dir_all(main.join(".git/worktrees/agent-9")).unwrap();
        std::fs::create_dir_all(main.join("web")).unwrap();
        std::fs::create_dir_all(&tree).unwrap();
        let link = main.join(".git/worktrees/agent-9");
        std::fs::write(tree.join(".git"), format!("gitdir: {}\n", link.display())).unwrap();
        for at in [main.join("web"), tree] {
            let named = name(at.to_str().unwrap(), None, true, &listed);
            assert_eq!(named.as_deref(), Some("shop"), "{}", at.display());
            let folder = found(at.to_str().unwrap(), None, true, &listed).and_then(|p| p.folder);
            assert!(folder.is_some_and(|folder| folder.ends_with("shop")));
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}
