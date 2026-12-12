use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::{Value, json};

use super::*;

fn temp() -> tempfile::TempDir {
    tempfile::tempdir().unwrap()
}

/// An absolute project folder on this OS.
fn folder(name: &str) -> String {
    if cfg!(windows) {
        format!("C:\\work\\{name}")
    } else {
        format!("/work/{name}")
    }
}

fn read_json(file: &Path) -> Value {
    serde_json::from_str(&fs::read_to_string(file).unwrap()).unwrap()
}

fn projects_file(user_data: &Path, id: &str) -> PathBuf {
    user_data.join("profiles").join(id).join("projects.json")
}

fn paths_of(state: &State, id: &str) -> Vec<String> {
    state
        .profiles
        .iter()
        .find(|profile| profile.id == id)
        .map(|profile| profile.projects.clone())
        .unwrap_or_default()
}

fn no_worktrees() -> BTreeMap<String, String> {
    BTreeMap::new()
}

#[test]
fn a_single_profile_computer_migrates_with_every_project_kept() {
    let dir = temp();
    let profiles = Profiles::new(dir.path());
    let listed = vec![folder("app"), folder("site"), folder("notes")];
    let mut worktrees = BTreeMap::new();
    worktrees.insert(folder("app-wt"), folder("app"));

    let view = profiles.view(&listed, &worktrees).unwrap();
    assert_eq!(view.active, DEFAULT_ID);
    assert!(
        view.foreign.is_empty(),
        "nothing is hidden after the migration"
    );

    let state = profiles.state().unwrap();
    assert_eq!(state.profiles.len(), 1);
    assert_eq!(paths_of(&state, DEFAULT_ID), listed);
    let stored = read_json(&projects_file(dir.path(), DEFAULT_ID));
    assert_eq!(
        stored["projects"][0]["worktrees"],
        json!([folder("app-wt")])
    );
    let registry = read_json(&dir.path().join("profiles/registry.json"));
    assert_eq!(registry["active"], DEFAULT_ID);

    // A second view (the next launch) changes nothing and claims nothing twice.
    let before = fs::read_to_string(projects_file(dir.path(), DEFAULT_ID)).unwrap();
    profiles.view(&listed, &worktrees).unwrap();
    assert_eq!(
        fs::read_to_string(projects_file(dir.path(), DEFAULT_ID)).unwrap(),
        before
    );
}

#[test]
fn a_lost_registry_adopts_the_profile_folders_still_there() {
    let dir = temp();
    let profiles = Profiles::new(dir.path());
    profiles.view(&[folder("app")], &no_worktrees()).unwrap();
    let (_, id) = profiles.create("Work").unwrap();
    profiles
        .transfer(&folder("app"), DEFAULT_ID, &id, &[])
        .unwrap();
    fs::remove_file(dir.path().join("profiles/registry.json")).unwrap();

    let state = profiles.state().unwrap();
    assert_eq!(paths_of(&state, &id), vec![folder("app")]);
    assert_eq!(state.active, DEFAULT_ID);
}

#[test]
fn profiles_are_created_renamed_switched_and_deleted_with_guards() {
    let dir = temp();
    let profiles = Profiles::new(dir.path());
    let (state, work) = profiles.create("  Work  ").unwrap();
    assert!(valid_id(&work) && work.starts_with("p-"));
    assert_eq!(state.profiles[1].name, "Work");
    assert_eq!(
        profiles.create("work").unwrap_err().code,
        "profile_name_taken"
    );
    assert_eq!(
        profiles.create("").unwrap_err().code,
        "profile_name_invalid"
    );
    assert_eq!(
        profiles.create(&"x".repeat(MAX_NAME + 1)).unwrap_err().code,
        "profile_name_invalid"
    );
    assert_eq!(
        profiles.create("a\u{7}b").unwrap_err().code,
        "profile_name_invalid"
    );

    let state = profiles.rename(&work, "Client").unwrap();
    assert_eq!(state.profiles[1].name, "Client");
    assert_eq!(
        profiles.rename("p-missing", "X").unwrap_err().code,
        "profile_not_found"
    );

    let state = profiles.switch(&work).unwrap();
    assert_eq!(state.active, work);
    // The active profile, and `default`, are never deleted; a delete names what it deletes.
    assert_eq!(
        profiles.delete(&work, Some(&work)).unwrap_err().code,
        "profile_protected"
    );
    assert_eq!(
        profiles
            .delete(DEFAULT_ID, Some(DEFAULT_ID))
            .unwrap_err()
            .code,
        "profile_protected"
    );
    profiles.switch(DEFAULT_ID).unwrap();
    assert_eq!(
        profiles.delete(&work, None).unwrap_err().code,
        "profile_confirm_required"
    );
    assert_eq!(
        profiles.delete(&work, Some("default")).unwrap_err().code,
        "profile_confirm_required"
    );

    let state = profiles.delete(&work, Some(&work)).unwrap();
    assert_eq!(state.profiles.len(), 1);
    // Deleted for good: its folder is gone, and nothing was copied aside anywhere under profiles/.
    let left: Vec<String> = fs::read_dir(dir.path().join("profiles"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(!left.iter().any(|name| name.contains(&work)), "{left:?}");
    assert!(
        left.iter()
            .all(|name| name == "registry.json" || name == DEFAULT_ID),
        "{left:?}"
    );
}

#[test]
fn a_profile_that_owns_projects_is_not_deleted() {
    let dir = temp();
    let profiles = Profiles::new(dir.path());
    profiles.view(&[folder("app")], &no_worktrees()).unwrap();
    let (_, work) = profiles.create("Work").unwrap();
    profiles
        .transfer(&folder("app"), DEFAULT_ID, &work, &[])
        .unwrap();
    assert_eq!(
        profiles.delete(&work, Some(&work)).unwrap_err().code,
        "profile_not_empty"
    );
    assert_eq!(
        paths_of(&profiles.state().unwrap(), &work),
        vec![folder("app")]
    );
}

#[test]
fn a_transfer_moves_the_project_its_worktrees_and_its_sessions_view() {
    let dir = temp();
    let profiles = Profiles::new(dir.path());
    let mut worktrees = BTreeMap::new();
    worktrees.insert(folder("app-wt1"), folder("app"));
    profiles
        .view(&[folder("app"), folder("site")], &worktrees)
        .unwrap();
    let (_, work) = profiles.create("Work").unwrap();

    let moved = profiles
        .transfer(&folder("app"), DEFAULT_ID, &work, &[folder("app-wt2")])
        .unwrap();
    assert_eq!(paths_of(&moved.state, DEFAULT_ID), vec![folder("site")]);
    assert_eq!(paths_of(&moved.state, &work), vec![folder("app")]);
    let stored = read_json(&projects_file(dir.path(), &work));
    assert_eq!(
        stored["projects"][0]["worktrees"],
        json!([folder("app-wt1"), folder("app-wt2")])
    );
    assert!(!dir.path().join("profiles/transfer.json").exists());

    // From `default`, the moved project (and so its sessions and worktree rows) is another profile's.
    let view = profiles
        .view(&[folder("app"), folder("site")], &worktrees)
        .unwrap();
    assert_eq!(view.foreign, vec![folder("app")]);
    // From `work`, the other way round.
    profiles.switch(&work).unwrap();
    let view = profiles
        .view(&[folder("app"), folder("site")], &worktrees)
        .unwrap();
    assert_eq!(view.foreign, vec![folder("site")]);
}

#[test]
fn projects_with_the_same_folder_name_stay_apart_and_the_same_folder_is_refused() {
    let dir = temp();
    let profiles = Profiles::new(dir.path());
    let (a, b) = if cfg!(windows) {
        (
            "C:\\clients\\acme\\app".to_string(),
            "C:\\personal\\app".to_string(),
        )
    } else {
        ("/clients/acme/app".to_string(), "/personal/app".to_string())
    };
    profiles
        .view(std::slice::from_ref(&a), &no_worktrees())
        .unwrap();
    let (_, work) = profiles.create("Work").unwrap();
    profiles.switch(&work).unwrap();
    profiles
        .view(&[a.clone(), b.clone()], &no_worktrees())
        .unwrap();
    profiles.switch(DEFAULT_ID).unwrap();

    // Same folder name, different folders: it moves, nothing merges, and the page is told of the namesake.
    let moved = profiles.transfer(&a, DEFAULT_ID, &work, &[]).unwrap();
    assert_eq!(moved.same_name, vec![b.clone()]);
    assert_eq!(paths_of(&moved.state, &work), vec![b.clone(), a.clone()]);
    assert!(paths_of(&moved.state, DEFAULT_ID).is_empty());

    // A hand-edited file gives `default` the same folder `work` owns (the same path, other spelling on Windows):
    // the transfer is refused and neither file changes.
    let same = if cfg!(windows) {
        b.to_uppercase()
    } else {
        b.clone()
    };
    fs::write(
        projects_file(dir.path(), DEFAULT_ID),
        json!({"version": 1, "projects": [{"path": same, "claimedAt": 1}]}).to_string(),
    )
    .unwrap();
    let before_work = fs::read_to_string(projects_file(dir.path(), &work)).unwrap();
    let fault = profiles
        .transfer(&same, DEFAULT_ID, &work, &[])
        .unwrap_err();
    assert_eq!(fault.code, "profile_project_conflict");
    assert!(fault.message.starts_with("[profile_project_conflict] "));
    assert_eq!(
        fs::read_to_string(projects_file(dir.path(), &work)).unwrap(),
        before_work
    );
}

/// v0.7.4 stored a folder reached through a symlink as reached; the app now sends its real path. The profile that stored
/// the link still owns the folder, so another profile asking by either path sees it as foreign, and the owner itself
/// adds no second entry for it.
#[cfg(unix)]
#[test]
fn a_folder_stored_through_a_symlink_stays_its_profiles_under_its_real_path() {
    let dir = temp();
    let disk = temp();
    let real_root = fs::canonicalize(disk.path()).unwrap();
    let real = real_root.join("real").join("app");
    fs::create_dir_all(&real).unwrap();
    std::os::unix::fs::symlink(real_root.join("real"), real_root.join("link")).unwrap();
    let real = real.to_str().unwrap().to_string();
    let link = real_root
        .join("link")
        .join("app")
        .to_str()
        .unwrap()
        .to_string();
    let missing = real_root
        .join("link")
        .join("gone")
        .to_str()
        .unwrap()
        .to_string();

    let profiles = Profiles::new(dir.path());
    fs::create_dir_all(projects_file(dir.path(), DEFAULT_ID).parent().unwrap()).unwrap();
    profiles.view(&[], &no_worktrees()).unwrap();
    fs::write(
        projects_file(dir.path(), DEFAULT_ID),
        json!({"version": 1, "projects": [
            {"path": link, "claimedAt": 1},
            {"path": missing, "claimedAt": 2},
        ]})
        .to_string(),
    )
    .unwrap();
    // The owner asking by the real path keeps its one entry.
    let view = profiles
        .view(&[real.clone(), missing.clone()], &no_worktrees())
        .unwrap();
    assert!(view.foreign.is_empty(), "{view:?}");
    let stored = read_json(&projects_file(dir.path(), DEFAULT_ID));
    assert_eq!(stored["projects"].as_array().unwrap().len(), 2, "{stored}");

    let (_, work) = profiles.create("Work").unwrap();
    profiles.switch(&work).unwrap();
    let view = profiles
        .view(&[real.clone(), missing.clone()], &no_worktrees())
        .unwrap();
    assert_eq!(view.foreign, vec![real, missing]);
    let view = profiles
        .view(std::slice::from_ref(&link), &no_worktrees())
        .unwrap();
    assert_eq!(view.foreign, vec![link]);
    let theirs = read_json(&projects_file(dir.path(), &work));
    assert!(
        theirs["projects"]
            .as_array()
            .is_none_or(|all| all.is_empty()),
        "{theirs}"
    );
}

/// The owner opening its symlink-stored folder once writes the real path to its own file: deleting the link later
/// leaves it the folder's owner, so another profile still sees it as foreign and never claims it.
#[cfg(unix)]
#[test]
fn a_symlink_stored_folder_stays_its_owners_after_the_link_is_deleted() {
    let dir = temp();
    let disk = temp();
    let real_root = fs::canonicalize(disk.path()).unwrap();
    let real = real_root.join("real").join("app");
    fs::create_dir_all(&real).unwrap();
    let link_dir = real_root.join("link");
    std::os::unix::fs::symlink(real_root.join("real"), &link_dir).unwrap();
    let real = real.to_str().unwrap().to_string();
    let link = link_dir.join("app").to_str().unwrap().to_string();

    let profiles = Profiles::new(dir.path());
    profiles.view(&[], &no_worktrees()).unwrap();
    fs::create_dir_all(projects_file(dir.path(), DEFAULT_ID).parent().unwrap()).unwrap();
    // v0.7.4 stored the folder twice in one profile: as reached through the link and by its real path.
    fs::write(
        projects_file(dir.path(), DEFAULT_ID),
        json!({"version": 1, "projects": [
            {"path": link, "claimedAt": 5, "worktrees": ["/w/a"]},
            {"path": real, "claimedAt": 9, "worktrees": ["/w/b"]},
        ]})
        .to_string(),
    )
    .unwrap();
    let view = profiles
        .view(std::slice::from_ref(&real), &no_worktrees())
        .unwrap();
    assert!(view.foreign.is_empty(), "{view:?}");
    let stored = read_json(&projects_file(dir.path(), DEFAULT_ID));
    assert_eq!(
        stored["projects"],
        json!([{"path": real, "claimedAt": 5, "worktrees": ["/w/a", "/w/b"]}]),
        "{stored}"
    );

    fs::remove_file(&link_dir).unwrap();
    let (_, work) = profiles.create("Work").unwrap();
    profiles.switch(&work).unwrap();
    let view = profiles
        .view(std::slice::from_ref(&real), &no_worktrees())
        .unwrap();
    assert_eq!(view.foreign, vec![real]);
    let theirs = read_json(&projects_file(dir.path(), &work));
    assert!(
        theirs["projects"]
            .as_array()
            .is_none_or(|all| all.is_empty()),
        "{theirs}"
    );
}

#[test]
fn a_page_with_an_older_list_cannot_move_a_project_that_moved_already() {
    let dir = temp();
    let profiles = Profiles::new(dir.path());
    profiles.view(&[folder("app")], &no_worktrees()).unwrap();
    let (_, work) = profiles.create("Work").unwrap();
    let (_, home) = profiles.create("Home").unwrap();
    profiles
        .transfer(&folder("app"), DEFAULT_ID, &work, &[])
        .unwrap();
    // Another window still shows `app` under `default`.
    let fault = profiles
        .transfer(&folder("app"), DEFAULT_ID, &home, &[])
        .unwrap_err();
    assert_eq!(fault.code, "profile_stale");
    let state = profiles.state().unwrap();
    assert_eq!(paths_of(&state, &work), vec![folder("app")]);
    assert!(paths_of(&state, &home).is_empty());
    assert_eq!(
        profiles
            .transfer(&folder("app"), &work, &work, &[])
            .unwrap_err()
            .code,
        "profile_stale"
    );
}

/// A writer that fails its `fail_at`th write (1-based) and every one after while `sticky`.
fn failing(
    fail_at: usize,
    sticky: bool,
) -> impl Fn(&Path, &[u8]) -> Result<(), Fault> + Send + Sync {
    let count = AtomicUsize::new(0);
    move |file: &Path, bytes: &[u8]| {
        let n = count.fetch_add(1, Ordering::SeqCst) + 1;
        if n == fail_at || (sticky && n > fail_at) {
            return Err(Fault::new(
                "io",
                format!("injected failure writing {}", file.display()),
            ));
        }
        crate::disk::tree::write_atomic_if(file, bytes, None, 0o700, &|| true).map(|_| ())
    }
}

#[test]
fn a_failed_transfer_leaves_the_project_with_its_source_only() {
    // Writes of a transfer: 1 journal (prepared), 2 target, 3 journal (committed), 4 source.
    for fail_at in [1, 2, 3] {
        let dir = temp();
        let profiles = Profiles::new(dir.path());
        profiles.view(&[folder("app")], &no_worktrees()).unwrap();
        let (_, work) = profiles.create("Work").unwrap();

        let writer = failing(fail_at, false);
        let cut = Profiles::with_writer(dir.path(), &writer);
        let fault = cut
            .transfer(&folder("app"), DEFAULT_ID, &work, &[])
            .unwrap_err();
        assert_eq!(fault.code, "io", "write {fail_at}");

        let state = profiles.state().unwrap();
        assert_eq!(
            paths_of(&state, DEFAULT_ID),
            vec![folder("app")],
            "write {fail_at}"
        );
        assert!(paths_of(&state, &work).is_empty(), "write {fail_at}");
        assert!(
            !dir.path().join("profiles/transfer.json").exists(),
            "write {fail_at}"
        );
    }
}

#[test]
fn a_transfer_whose_rollback_cannot_write_is_undone_by_the_next_call() {
    let dir = temp();
    let profiles = Profiles::new(dir.path());
    profiles.view(&[folder("app")], &no_worktrees()).unwrap();
    let (_, work) = profiles.create("Work").unwrap();
    // The committed journal fails and so does every write after it: the target keeps the project for now.
    let writer = failing(3, true);
    let cut = Profiles::with_writer(dir.path(), &writer);
    cut.transfer(&folder("app"), DEFAULT_ID, &work, &[])
        .unwrap_err();
    assert!(dir.path().join("profiles/transfer.json").exists());

    // The next call (another window, the next launch) undoes it before reading anything.
    let state = profiles.state().unwrap();
    assert_eq!(paths_of(&state, DEFAULT_ID), vec![folder("app")]);
    assert!(paths_of(&state, &work).is_empty());
    assert!(!dir.path().join("profiles/transfer.json").exists());
}

#[test]
fn a_committed_transfer_cut_off_before_the_source_let_go_finishes_after_a_restart() {
    let dir = temp();
    let profiles = Profiles::new(dir.path());
    profiles.view(&[folder("app")], &no_worktrees()).unwrap();
    let (_, work) = profiles.create("Work").unwrap();
    // The source write fails (the process died there): both files name the project, the journal says committed.
    let writer = failing(4, true);
    let cut = Profiles::with_writer(dir.path(), &writer);
    cut.transfer(&folder("app"), DEFAULT_ID, &work, &[])
        .unwrap_err();
    assert_eq!(
        read_json(&dir.path().join("profiles/transfer.json"))["phase"],
        "committed"
    );

    // A new core (a restart) reads the same folder: the transfer completes, the project has exactly one owner.
    let restarted = Profiles::new(dir.path());
    let view = restarted.view(&[folder("app")], &no_worktrees()).unwrap();
    assert_eq!(view.foreign, vec![folder("app")]);
    let state = restarted.state().unwrap();
    assert!(paths_of(&state, DEFAULT_ID).is_empty());
    assert_eq!(paths_of(&state, &work), vec![folder("app")]);
}

#[test]
fn a_prepared_journal_from_a_crash_rolls_back() {
    let dir = temp();
    let profiles = Profiles::new(dir.path());
    profiles.view(&[folder("app")], &no_worktrees()).unwrap();
    let (_, work) = profiles.create("Work").unwrap();
    let record = json!({"path": folder("app"), "claimedAt": 5, "worktrees": []});
    // The crash came after the target's write and before the commit.
    fs::write(
        projects_file(dir.path(), &work),
        json!({"version": 1, "projects": [record]}).to_string(),
    )
    .unwrap();
    fs::write(
        dir.path().join("profiles/transfer.json"),
        json!({"version": 1, "phase": "prepared", "from": DEFAULT_ID, "to": work, "record": record}).to_string(),
    )
    .unwrap();

    let state = Profiles::new(dir.path()).state().unwrap();
    assert_eq!(paths_of(&state, DEFAULT_ID), vec![folder("app")]);
    assert!(paths_of(&state, &work).is_empty());
}

#[test]
fn everything_persists_across_a_restart() {
    let dir = temp();
    {
        let profiles = Profiles::new(dir.path());
        profiles
            .view(&[folder("app"), folder("site")], &no_worktrees())
            .unwrap();
        let (_, work) = profiles.create("Work").unwrap();
        profiles
            .transfer(&folder("site"), DEFAULT_ID, &work, &[])
            .unwrap();
        profiles.switch(&work).unwrap();
    }
    let restarted = Profiles::new(dir.path());
    let state = restarted.state().unwrap();
    let work = state.profiles[1].id.clone();
    assert_eq!(state.active, work);
    assert_eq!(state.profiles[1].name, "Work");
    assert_eq!(paths_of(&state, &work), vec![folder("site")]);
    let view = restarted
        .view(&[folder("app"), folder("site")], &no_worktrees())
        .unwrap();
    assert_eq!(view.foreign, vec![folder("app")]);
}

#[test]
fn ids_and_paths_cannot_leave_the_profiles_folder() {
    for bad in [
        "", "..", "../x", "a/b", "a\\b", "A", "-a", "a-", "con", "nul", "lpt1", "p.x", "x\0",
        "default ",
    ] {
        assert!(!valid_id(bad), "{bad:?}");
    }
    assert!(valid_id("default") && valid_id("p-0a1b2c3d4e"));
    let too_long = "a".repeat(41);
    assert!(!valid_id(&too_long));

    let dir = temp();
    let profiles = Profiles::new(dir.path());
    profiles.state().unwrap();
    for bad in ["../../etc", "..", "a/../../b"] {
        assert_eq!(profiles.switch(bad).unwrap_err().code, "profile_not_found");
        assert_eq!(
            profiles.profile_dir(bad).unwrap_err().code,
            "profile_path_invalid"
        );
    }
    assert!(!valid_project("relative/app"));
    assert!(!valid_project(&format!(
        "{}{}..{}x",
        folder("app"),
        std::path::MAIN_SEPARATOR,
        std::path::MAIN_SEPARATOR
    )));
    assert!(valid_project(&folder("app")));
    // A project folder that is not one is never claimed.
    let view = profiles
        .view(&["relative".to_string(), folder("ok")], &no_worktrees())
        .unwrap();
    assert!(view.foreign.is_empty());
    assert_eq!(
        paths_of(&profiles.state().unwrap(), DEFAULT_ID),
        vec![folder("ok")]
    );

    // A registry that names an id outside the rules is damaged, not followed.
    fs::write(
        dir.path().join("profiles/registry.json"),
        json!({"version": 1, "active": "../x", "profiles": [{"id": "../x", "name": "", "createdAt": 0}]}).to_string(),
    )
    .unwrap();
    assert_eq!(profiles.state().unwrap_err().code, "profile_unreadable");
}

#[cfg(unix)]
#[test]
fn a_linked_profile_folder_is_refused() {
    let dir = temp();
    let outside = temp();
    let profiles = Profiles::new(dir.path());
    let (_, work) = profiles.create("Work").unwrap();
    let link = dir.path().join("profiles").join(&work);
    fs::remove_dir_all(&link).unwrap();
    std::os::unix::fs::symlink(outside.path(), &link).unwrap();
    assert_eq!(profiles.state().unwrap_err().code, "profile_path_invalid");
    assert!(
        fs::read_dir(outside.path()).unwrap().next().is_none(),
        "nothing written outside"
    );
}

#[cfg(windows)]
#[test]
fn a_junction_for_a_profile_folder_is_refused() {
    let dir = temp();
    let outside = temp();
    let profiles = Profiles::new(dir.path());
    let (_, work) = profiles.create("Work").unwrap();
    let link = dir.path().join("profiles").join(&work);
    fs::remove_dir_all(&link).unwrap();
    // A junction needs no privilege on Windows (a symlink may).
    let made = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(&link)
        .arg(outside.path())
        .output()
        .unwrap();
    assert!(made.status.success(), "{made:?}");
    assert_eq!(profiles.state().unwrap_err().code, "profile_path_invalid");
    assert!(
        fs::read_dir(outside.path()).unwrap().next().is_none(),
        "nothing written outside"
    );
}

#[test]
fn a_linked_profiles_root_is_refused() {
    let dir = temp();
    let outside = temp();
    let root = dir.path().join("profiles");
    #[cfg(unix)]
    std::os::unix::fs::symlink(outside.path(), &root).unwrap();
    #[cfg(windows)]
    {
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&root)
            .arg(outside.path())
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
    }
    assert_eq!(
        Profiles::new(dir.path()).state().unwrap_err().code,
        "profile_path_invalid"
    );
    assert!(fs::read_dir(outside.path()).unwrap().next().is_none());
}

#[test]
fn a_removed_project_is_released_so_its_emptied_profile_deletes_and_another_claims_it() {
    let dir = temp();
    let profiles = Profiles::new(dir.path());
    let (_, work) = profiles.create("Work").unwrap();
    profiles.switch(&work).unwrap();
    profiles
        .view(&[folder("app"), folder("site")], &no_worktrees())
        .unwrap();

    // The person removes `app` from `work`'s sidebar: `work` lets go of it (any spelling of the same folder).
    let removed = if cfg!(windows) {
        "c:/WORK/app/".to_string()
    } else {
        folder("app")
    };
    let released = profiles
        .release(std::slice::from_ref(&removed), Release::Active)
        .unwrap();
    assert_eq!(released.released, vec![folder("app")]);
    assert_eq!(paths_of(&released.state, &work), vec![folder("site")]);
    // Releasing again (a second window's stale click) changes nothing.
    let again = profiles.release(&[folder("app")], Release::Active).unwrap();
    assert!(again.released.is_empty());
    profiles
        .release(&[folder("site")], Release::Active)
        .unwrap();

    // The emptied profile shows no project and deletes cleanly.
    profiles.switch(DEFAULT_ID).unwrap();
    assert!(paths_of(&profiles.state().unwrap(), &work).is_empty());
    profiles.delete(&work, Some(&work)).unwrap();

    // Re-added under another profile, the folder is that profile's, never hidden as someone else's.
    let view = profiles.view(&[folder("app")], &no_worktrees()).unwrap();
    assert!(view.foreign.is_empty());
    assert_eq!(
        paths_of(&profiles.state().unwrap(), DEFAULT_ID),
        vec![folder("app")]
    );
}

#[test]
fn a_removal_never_releases_another_profiles_project() {
    let dir = temp();
    let profiles = Profiles::new(dir.path());
    profiles
        .view(&[folder("app"), folder("site")], &no_worktrees())
        .unwrap();
    let (_, work) = profiles.create("Work").unwrap();
    profiles
        .transfer(&folder("app"), DEFAULT_ID, &work, &[])
        .unwrap();
    let before_default = fs::read_to_string(projects_file(dir.path(), DEFAULT_ID)).unwrap();
    let before_work = fs::read_to_string(projects_file(dir.path(), &work)).unwrap();

    // A stale window of `default` removes `app`, which `work` owns now (with one of its own in the same call):
    // refused whole, neither file changes.
    for paths in [vec![folder("app")], vec![folder("site"), folder("app")]] {
        let fault = profiles.release(&paths, Release::Active).unwrap_err();
        assert_eq!(fault.code, "profile_project_foreign");
        assert!(fault.message.starts_with("[profile_project_foreign] "));
    }
    assert_eq!(
        fs::read_to_string(projects_file(dir.path(), DEFAULT_ID)).unwrap(),
        before_default
    );
    assert_eq!(
        fs::read_to_string(projects_file(dir.path(), &work)).unwrap(),
        before_work
    );
}

#[test]
fn a_project_whose_last_session_ended_is_released_by_its_owner() {
    let dir = temp();
    let profiles = Profiles::new(dir.path());
    profiles
        .view(&[folder("app"), folder("site")], &no_worktrees())
        .unwrap();
    let (_, work) = profiles.create("Work").unwrap();
    profiles
        .transfer(&folder("site"), DEFAULT_ID, &work, &[])
        .unwrap();

    // Both left this computer's list with their last session: whichever profile owns each lets go.
    let released = profiles
        .release(&[folder("app"), folder("site")], Release::Ended)
        .unwrap();
    assert_eq!(released.released, vec![folder("app"), folder("site")]);
    assert!(paths_of(&released.state, DEFAULT_ID).is_empty());
    assert!(paths_of(&released.state, &work).is_empty());
    profiles.delete(&work, Some(&work)).unwrap();
}

#[test]
fn folder_keys_follow_each_os() {
    assert_eq!(key_for("C:\\Work\\App\\", true), "c:/work/app");
    assert_eq!(key_for("c:/work/app", true), "c:/work/app");
    assert_eq!(key_for("C:\\", true), "c:/");
    assert_eq!(key_for("/Work/App/", false), "/Work/App");
    assert_ne!(key_for("/work/app", false), key_for("/Work/App", false));
    assert_eq!(base_name("C:\\a\\App"), base_name("/b/app"));
}

mod ipc_boundary {
    use super::super::ipc::{Request, refuse_remote};
    use crate::ipc::{Caller, IpcContext};

    fn ctx(conn_id: Option<&str>, device_id: Option<&str>) -> IpcContext {
        IpcContext {
            caller: Caller {
                key: "w1".into(),
                window: Some(1),
                conn_id: conn_id.map(str::to_owned),
                device_id: device_id.map(str::to_owned),
                schedule_reservation_id: None,
                native_window: None,
            },
            user_data: None,
        }
    }

    #[test]
    fn only_this_computers_windows_manage_profiles() {
        assert!(refuse_remote(&ctx(None, None)).is_ok());
        for (conn, device) in [
            (Some("c1"), None),
            (None, Some("dev")),
            (Some("c1"), Some("dev")),
        ] {
            let fault = refuse_remote(&ctx(conn, device)).unwrap_err();
            assert_eq!(fault.code, "profile_remote_refused");
        }
    }

    #[tokio::test]
    async fn a_paired_page_is_refused_before_anything_is_read() {
        let mut remote = ctx(Some("c9"), None);
        remote.user_data = Some(std::env::temp_dir());
        let fault = super::super::ipc::ipc_profiles_command(
            remote,
            vec![serde_json::json!({"action": "delete", "id": "p-x", "confirm": "p-x"})],
            |_, _| async { panic!("a remote caller cannot inspect local sessions") },
            || async { panic!("a remote caller cannot refresh local profiles") },
        )
        .await
        .unwrap_err();
        assert_eq!(fault.code, "profile_remote_refused");
    }

    #[test]
    fn requests_read_as_the_page_sends_them() {
        let read = |value: serde_json::Value| serde_json::from_value::<Request>(value).unwrap();
        assert_eq!(read(serde_json::json!({"action": "list"})), Request::List);
        assert_eq!(
            read(
                serde_json::json!({"action": "transfer", "path": "/a", "from": "default", "to": "p-1"})
            ),
            Request::Transfer {
                path: "/a".into(),
                from: "default".into(),
                to: "p-1".into()
            }
        );
        assert!(serde_json::from_value::<Request>(serde_json::json!({"action": "wipe"})).is_err());
        // Releasing ownership is main's own step (`profiles.release`), never a page's request.
        assert!(
            serde_json::from_value::<Request>(
                serde_json::json!({"action": "release", "paths": ["/a"]})
            )
            .is_err()
        );
    }
}
