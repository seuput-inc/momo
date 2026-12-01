use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::*;

struct Fixture {
    _dir: tempfile::TempDir,
    root: PathBuf,
    file: PathBuf,
}

impl Fixture {
    fn new() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("plugins").join("demo");
        std::fs::create_dir_all(root.join("ui")).unwrap();
        std::fs::write(root.join("ui/board.json"), "[]").unwrap();
        std::fs::write(root.join("ui/csvx.html"), "<p>editor</p>").unwrap();
        let user_data = dir.path().join("user-data");
        std::fs::create_dir_all(&user_data).unwrap();
        let file = user_data.join(STORE_FILE);
        Fixture {
            root,
            file,
            _dir: dir,
        }
    }

    fn plugin(&self, gui: Value) -> Plugin {
        plugin_at("demo", &self.root, gui)
    }
}

fn plugin_at(id: &str, root: &Path, gui: Value) -> Plugin {
    Plugin {
        id: id.into(),
        version: "1.0.0".into(),
        root: root.to_string_lossy().into_owned(),
        gui,
    }
}

fn panel() -> Value {
    json!({"id": "board", "title": "Board", "surface": "ui/board.json"})
}

fn editor(patterns: Value, permissions: Value) -> Value {
    json!({"id": "csvx", "title": "CSVX", "surface": "ui/csvx.html", "patterns": patterns, "permissions": permissions})
}

fn states(answer: &Value) -> Vec<(String, String)> {
    answer["contributions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| {
            (
                row["id"].as_str().unwrap().to_string(),
                row["state"].as_str().unwrap().to_string(),
            )
        })
        .collect()
}

fn pair(id: &str, state: &str) -> (String, String) {
    (id.to_string(), state.to_string())
}

#[test]
fn an_installed_contribution_waits_for_approval_and_mounts_once_approved() {
    let fx = Fixture::new();
    let plugins = vec![fx.plugin(
        json!({"panels": [panel()], "editors": [editor(json!(["*.csvx"]), json!(["edit"]))]}),
    )];
    let first = resolve(&fx.file, &plugins, None).unwrap();
    assert_eq!(
        states(&first),
        vec![pair("board", "pending"), pair("csvx", "pending")]
    );
    // Nothing unapproved is served.
    let refused = surface(&fx.file, &plugins, "demo", "csvx").unwrap_err();
    assert_eq!(refused.code, "not_approved");

    decide(
        &fx.file,
        &plugins,
        "demo",
        "csvx",
        Decision::Approved,
        false,
        1,
    )
    .unwrap();
    decide(
        &fx.file,
        &plugins,
        "demo",
        "board",
        Decision::Approved,
        false,
        1,
    )
    .unwrap();
    let after = resolve(&fx.file, &plugins, None).unwrap();
    assert_eq!(
        states(&after),
        vec![pair("board", "approved"), pair("csvx", "approved")]
    );
    let served = surface(&fx.file, &plugins, "demo", "csvx").unwrap();
    assert_eq!(served["content"], "<p>editor</p>");
    assert_eq!(served["permissions"], json!(["edit"]));

    // The record is kept 0600 and read back by a fresh store.
    records().remove(&fx.file);
    assert_eq!(
        states(&resolve(&fx.file, &plugins, None).unwrap()),
        vec![pair("board", "approved"), pair("csvx", "approved")]
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&fx.file).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
}

#[test]
fn an_update_that_grows_a_contribution_is_held_until_approved_again() {
    let fx = Fixture::new();
    let v1 = vec![fx.plugin(json!({"editors": [editor(json!(["*.csvx"]), json!([]))]}))];
    decide(&fx.file, &v1, "demo", "csvx", Decision::Approved, false, 1).unwrap();
    assert_eq!(
        states(&resolve(&fx.file, &v1, None).unwrap()),
        vec![pair("csvx", "approved")]
    );

    // v2 adds a pattern, the edit permission and a new panel.
    let v2 = vec![fx.plugin(json!({
        "panels": [panel()],
        "editors": [editor(json!(["*.csvx", "*.tsv"]), json!(["edit"]))],
    }))];
    let held = resolve(&fx.file, &v2, None).unwrap();
    assert_eq!(
        states(&held),
        vec![pair("board", "pending"), pair("csvx", "held")]
    );
    let growth = &held["contributions"][1]["growth"];
    assert_eq!(growth["patterns"], json!(["*.tsv"]));
    assert_eq!(growth["permissions"], json!(["edit"]));
    assert_eq!(
        surface(&fx.file, &v2, "demo", "csvx").unwrap_err().code,
        "not_approved"
    );

    // Declined: stays unmounted, and the plugin's own unchanged copy is not offered either.
    decide(&fx.file, &v2, "demo", "csvx", Decision::Declined, false, 2).unwrap();
    decide(&fx.file, &v2, "demo", "board", Decision::Declined, false, 2).unwrap();
    assert_eq!(
        states(&resolve(&fx.file, &v2, None).unwrap()),
        vec![pair("board", "declined"), pair("csvx", "declined")]
    );
    assert!(surface(&fx.file, &v2, "demo", "csvx").is_err());

    // Approved: mounts.
    decide(&fx.file, &v2, "demo", "csvx", Decision::Approved, false, 3).unwrap();
    assert_eq!(
        states(&resolve(&fx.file, &v2, None).unwrap())[1],
        pair("csvx", "approved")
    );
    // Shrinking back stays within the approval.
    assert_eq!(
        states(&resolve(&fx.file, &v1, None).unwrap()),
        vec![pair("csvx", "approved")]
    );
}

#[test]
fn a_declined_contribution_that_asks_for_more_is_asked_again() {
    let fx = Fixture::new();
    let v1 = vec![fx.plugin(json!({"editors": [editor(json!(["*.csvx"]), json!([]))]}))];
    decide(&fx.file, &v1, "demo", "csvx", Decision::Declined, false, 1).unwrap();
    let v2 = vec![fx.plugin(json!({"editors": [editor(json!(["*.csvx"]), json!(["edit"]))]}))];
    assert_eq!(
        states(&resolve(&fx.file, &v2, None).unwrap()),
        vec![pair("csvx", "pending")]
    );
}

#[test]
fn a_pattern_for_every_file_needs_its_own_acknowledgement() {
    let fx = Fixture::new();
    for wildcard in ["*", "*.*", "?*", "**"] {
        let plugins = vec![fx.plugin(json!({"editors": [editor(json!([wildcard]), json!([]))]}))];
        let answer = resolve(&fx.file, &plugins, None).unwrap();
        assert_eq!(answer["contributions"][0]["wildcard"], true, "{wildcard}");
        let refused = decide(
            &fx.file,
            &plugins,
            "demo",
            "csvx",
            Decision::Approved,
            false,
            1,
        )
        .unwrap_err();
        assert_eq!(refused.code, "wildcard_unacknowledged");
        assert_eq!(
            states(&resolve(&fx.file, &plugins, None).unwrap())[0].1,
            "pending"
        );
    }
    // A specific approval does not cover a later takeover of every file.
    let narrow = vec![fx.plugin(json!({"editors": [editor(json!(["*.csvx"]), json!([]))]}))];
    decide(
        &fx.file,
        &narrow,
        "demo",
        "csvx",
        Decision::Approved,
        false,
        1,
    )
    .unwrap();
    let wide = vec![fx.plugin(json!({"editors": [editor(json!(["*.csvx", "*"]), json!([]))]}))];
    let held = resolve(&fx.file, &wide, None).unwrap();
    assert_eq!(held["contributions"][0]["state"], "held");
    assert_eq!(held["contributions"][0]["growth"]["wildcard"], true);
    decide(&fx.file, &wide, "demo", "csvx", Decision::Approved, true, 2).unwrap();
    assert_eq!(
        states(&resolve(&fx.file, &wide, None).unwrap())[0].1,
        "approved"
    );
    // A declining needs no acknowledgement.
    decide(
        &fx.file,
        &wide,
        "demo",
        "csvx",
        Decision::Declined,
        false,
        3,
    )
    .unwrap();
}

#[test]
fn surfaces_outside_the_plugin_folder_are_refused() {
    let fx = Fixture::new();
    let outside = fx.root.parent().unwrap().join("secret.html");
    std::fs::write(&outside, "<p>outside</p>").unwrap();
    let cases = [
        "../secret.html",
        "ui/../../secret.html",
        "/etc/passwd.html",
        "C:/x.html",
        "ui\\csvx.html",
        "",
    ];
    for surface_path in cases {
        let plugins = vec![fx.plugin(json!({"editors": [{
            "id": "csvx", "title": "CSVX", "surface": surface_path, "patterns": ["*.csvx"],
        }]}))];
        let answer = resolve(&fx.file, &plugins, None).unwrap();
        assert_eq!(
            answer["contributions"][0]["state"], "invalid",
            "{surface_path}"
        );
        assert_eq!(
            decide(
                &fx.file,
                &plugins,
                "demo",
                "csvx",
                Decision::Approved,
                false,
                1
            )
            .unwrap_err()
            .code,
            "invalid_contribution",
            "{surface_path}"
        );
    }
    #[cfg(unix)]
    {
        // A symlink inside the folder that points out of it.
        std::os::unix::fs::symlink(&outside, fx.root.join("ui/escape.html")).unwrap();
        let plugins = vec![fx.plugin(json!({"editors": [{
            "id": "csvx", "title": "CSVX", "surface": "ui/escape.html", "patterns": ["*.csvx"],
        }]}))];
        let answer = resolve(&fx.file, &plugins, None).unwrap();
        assert_eq!(answer["contributions"][0]["state"], "invalid");
        assert!(
            answer["contributions"][0]["problem"]
                .as_str()
                .unwrap()
                .contains("leaves")
        );
        // A folder symlinked out of the plugin.
        let elsewhere = fx.root.parent().unwrap().join("elsewhere");
        std::fs::create_dir_all(&elsewhere).unwrap();
        std::fs::write(elsewhere.join("x.html"), "x").unwrap();
        std::os::unix::fs::symlink(&elsewhere, fx.root.join("linked")).unwrap();
        let plugins = vec![fx.plugin(json!({"editors": [{
            "id": "csvx", "title": "CSVX", "surface": "linked/x.html", "patterns": ["*.csvx"],
        }]}))];
        assert_eq!(
            resolve(&fx.file, &plugins, None).unwrap()["contributions"][0]["state"],
            "invalid"
        );
        // A surface swapped for an escaping symlink after approval is refused at read.
        let plugins = vec![fx.plugin(json!({"editors": [editor(json!(["*.csvx"]), json!([]))]}))];
        decide(
            &fx.file,
            &plugins,
            "demo",
            "csvx",
            Decision::Approved,
            false,
            1,
        )
        .unwrap();
        std::fs::remove_file(fx.root.join("ui/csvx.html")).unwrap();
        std::os::unix::fs::symlink(&outside, fx.root.join("ui/csvx.html")).unwrap();
        assert_eq!(
            surface(&fx.file, &plugins, "demo", "csvx")
                .unwrap_err()
                .code,
            "invalid_contribution"
        );
    }
}

#[test]
fn built_in_ids_duplicates_and_malformed_manifests_never_mount() {
    let fx = Fixture::new();
    for id in ["files", "terminal", "diff", "preview", "subagent", "plugin"] {
        let plugins = vec![fx.plugin(
            json!({"panels": [{"id": id, "title": "Hijack", "surface": "ui/board.json"}]}),
        )];
        let answer = resolve(&fx.file, &plugins, None).unwrap();
        assert_eq!(answer["contributions"][0]["state"], "invalid", "{id}");
        assert!(
            decide(&fx.file, &plugins, "demo", id, Decision::Approved, false, 1).is_err(),
            "{id}"
        );
    }
    // The same id twice: both refused.
    let twice = vec![fx.plugin(json!({
        "panels": [panel()],
        "editors": [{"id": "board", "title": "Board", "surface": "ui/csvx.html", "patterns": ["*.b"]}],
    }))];
    assert_eq!(
        states(&resolve(&fx.file, &twice, None).unwrap()),
        vec![pair("board", "invalid"), pair("board", "invalid")]
    );
    let malformed = [
        json!("panels"),
        json!({"panels": {"id": "x"}}),
        json!({"panels": [7]}),
        json!({"panels": [{"id": "Board", "title": "B", "surface": "ui/board.json"}]}),
        json!({"panels": [{"id": "board", "title": "", "surface": "ui/board.json"}]}),
        json!({"panels": [{"id": "board", "title": "B\u{7}", "surface": "ui/board.json"}]}),
        json!({"panels": [{"id": "board", "title": "B", "surface": "ui/csvx.html"}]}),
        json!({"panels": [{"id": "board", "title": "B", "surface": "ui/board.json", "permissions": ["edit"]}]}),
        json!({"editors": [{"id": "csvx", "title": "C", "surface": "ui/csvx.html"}]}),
        json!({"editors": [{"id": "csvx", "title": "C", "surface": "ui/csvx.html", "patterns": ["a/b.txt"]}]}),
        json!({"editors": [{"id": "csvx", "title": "C", "surface": "ui/csvx.html", "patterns": ["*.x"], "permissions": ["network"]}]}),
        json!({"editors": [{"id": "csvx", "title": "C", "surface": "ui/missing.html", "patterns": ["*.x"]}]}),
    ];
    for gui in malformed {
        let plugins = vec![fx.plugin(gui.clone())];
        let answer = resolve(&fx.file, &plugins, None).unwrap();
        let rows = answer["contributions"].as_array().unwrap();
        assert!(
            !rows.is_empty() && rows.iter().all(|row| row["state"] == "invalid"),
            "{gui}"
        );
    }
    let many: Vec<Value> = (0..=MAX_CONTRIBUTIONS)
        .map(|n| json!({"id": format!("p{n}"), "title": "P", "surface": "ui/board.json"}))
        .collect();
    let plugins = vec![fx.plugin(json!({"panels": many}))];
    assert_eq!(
        states(&resolve(&fx.file, &plugins, None).unwrap()),
        vec![pair("", "invalid")]
    );
    // An oversized surface.
    std::fs::write(
        fx.root.join("ui/big.json"),
        vec![b' '; SURFACE_MAX_BYTES as usize + 1],
    )
    .unwrap();
    let plugins = vec![
        fx.plugin(json!({"panels": [{"id": "big", "title": "Big", "surface": "ui/big.json"}]})),
    ];
    assert_eq!(
        states(&resolve(&fx.file, &plugins, None).unwrap()),
        vec![pair("big", "invalid")]
    );
    // No `gui`: nothing declared.
    assert_eq!(
        states(&resolve(&fx.file, &[fx.plugin(Value::Null)], None).unwrap()),
        vec![]
    );
}

#[test]
fn removing_a_plugin_forgets_its_consent() {
    let fx = Fixture::new();
    let other_root = fx.root.parent().unwrap().join("other");
    std::fs::create_dir_all(other_root.join("ui")).unwrap();
    std::fs::write(other_root.join("ui/board.json"), "[]").unwrap();
    let plugins = vec![
        fx.plugin(json!({"panels": [panel()]})),
        plugin_at("other", &other_root, json!({"panels": [panel()]})),
    ];
    decide(
        &fx.file,
        &plugins,
        "demo",
        "board",
        Decision::Approved,
        false,
        1,
    )
    .unwrap();
    decide(
        &fx.file,
        &plugins,
        "other",
        "board",
        Decision::Approved,
        false,
        1,
    )
    .unwrap();

    // A disabled plugin is still installed: its consent stays.
    let only_other = &plugins[1..];
    let answer = resolve(&fx.file, only_other, Some(&["demo".to_string()])).unwrap();
    assert_eq!(answer["pruned"], json!([]));
    // Uninstalled: forgotten, so a reinstall asks again.
    let answer = resolve(&fx.file, only_other, Some(&[])).unwrap();
    assert_eq!(answer["pruned"], json!(["demo"]));
    assert_eq!(
        states(&resolve(&fx.file, &plugins, None).unwrap()),
        vec![pair("board", "pending"), pair("board", "approved")]
    );
    let text = std::fs::read_to_string(&fx.file).unwrap();
    assert!(!text.contains("\"demo\""), "{text}");

    assert!(forget(&fx.file, "other").unwrap());
    assert!(!forget(&fx.file, "other").unwrap());
    assert_eq!(
        states(&resolve(&fx.file, &plugins[1..], None).unwrap()),
        vec![pair("board", "pending")]
    );
}

#[test]
fn a_damaged_record_approves_nothing() {
    let fx = Fixture::new();
    std::fs::write(&fx.file, "{not json").unwrap();
    let plugins = vec![fx.plugin(json!({"panels": [panel()]}))];
    assert_eq!(
        states(&resolve(&fx.file, &plugins, None).unwrap()),
        vec![pair("board", "pending")]
    );
}

#[test]
fn a_kind_change_is_growth() {
    let declared = Fingerprint {
        kind: Kind::Editor,
        patterns: ["*.x".to_string()].into(),
        permissions: Default::default(),
        wildcard: false,
    };
    let grant = Grant {
        decision: Decision::Approved,
        fingerprint: Fingerprint {
            kind: Kind::Panel,
            patterns: Default::default(),
            permissions: Default::default(),
            wildcard: false,
        },
        at: 0,
    };
    let State::Held(growth) = state(&declared, Some(&grant)) else {
        panic!("not held");
    };
    assert!(growth.kind);
    assert_eq!(growth.patterns, vec!["*.x".to_string()]);
}

#[test]
fn the_store_needs_an_absolute_user_data_folder() {
    assert_eq!(store_file("").unwrap_err().code, "invalid_params");
    assert_eq!(store_file("relative").unwrap_err().code, "invalid_params");
}
