//! A core started for a profile other than the person's own reads none of the person's sign-ins or usage, though it
//! runs in their home folder (`momo_base::private_profile`). The home here is a stand-in with made-up files, and the
//! same core started as the person's own profile finds every one of them: that is what a private profile showed before.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use momo_base::private_profile::PrivateProfile;
use serde_json::{Value, json};

fn write(file: &Path, text: &str) {
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, text).unwrap();
}

/// A home where every provider CLI is signed in and has a history.
fn signed_in(home: &Path) {
    write(&home.join(".claude/.credentials.json"), "{}");
    write(&home.join(".claude/projects/p/a.jsonl"), "{}\n");
    write(&home.join(".codex/auth.json"), "{}");
    write(&home.join(".codex/sessions/r.jsonl"), "{}\n");
    write(
        &home
            .join(".gemini")
            .join(momo_agent::accounts::store::AGY_TOKEN),
        "{}",
    );
    write(&home.join(".gemini/tmp/t.json"), "{}\n");
}

/// What a core started with `env` for `user_data` answers about the host: its signed-in CLIs and the histories
/// with content.
fn found(env: Vec<(String, String)>, user_data: &Path) -> BTreeMap<&'static str, Vec<String>> {
    std::fs::create_dir_all(user_data).unwrap();
    let mut core = Command::new(env!("CARGO_BIN_EXE_momo-core"))
        .env_clear()
        .envs(env)
        .env("MOMO_USER_DATA", user_data)
        .current_dir(user_data)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("momo-core starts");
    let mut stdin = core.stdin.take().unwrap();
    let lines = BufReader::new(core.stdout.take().unwrap()).lines();
    let (send, answers) = std::sync::mpsc::channel::<Value>();
    std::thread::spawn(move || {
        for line in lines.map_while(Result::ok) {
            if let Ok(value) = serde_json::from_str::<Value>(&line)
                && value.get("id").is_some()
                && send.send(value).is_err()
            {
                return;
            }
        }
    });
    let mut ask = |id: u64, method: &str, params: Value| -> Value {
        writeln!(
            stdin,
            "{}",
            json!({"id":id,"method":method,"params":params})
        )
        .unwrap();
        loop {
            let answer = answers
                .recv_timeout(Duration::from_secs(60))
                .unwrap_or_else(|_| panic!("{method} was not answered"));
            if answer["id"] == id {
                assert!(answer.get("error").is_none(), "{method}: {answer}");
                return answer["result"].clone();
            }
        }
    };
    let channels: BTreeMap<String, Vec<String>> =
        serde_json::from_str(include_str!("../src/ipc/channels.json")).unwrap();
    let policy: serde_json::Map<String, Value> = channels
        .iter()
        .flat_map(|(dir, names)| {
            names
                .iter()
                .map(move |name| (name.clone(), json!({ "dir": dir })))
        })
        .collect();
    ask(
        1,
        "ipc.start",
        json!({"userData":user_data,"policy":policy}),
    );
    let probe = ask(
        2,
        "ipc.call",
        json!({"caller":{"key":"w1","window":1,"connId":null,"deviceId":null},
            "channel":"accounts:probe-host","dir":"invoke","args":[]}),
    );
    let history = ask(3, "disk.historyUsage", json!({}));
    drop(stdin);
    core.wait().unwrap();

    let names = |rows: &Value, keep: &dyn Fn(&Value) -> bool, name: &str| -> Vec<String> {
        rows.as_array()
            .unwrap_or_else(|| panic!("not a list: {rows}"))
            .iter()
            .filter(|row| keep(row))
            .map(|row| row[name].to_string())
            .collect()
    };
    BTreeMap::from([
        (
            "signed in",
            names(
                &probe["value"]["clis"],
                &|cli| cli["hasExistingHostLogin"] == true,
                "backend",
            ),
        ),
        (
            "history",
            names(&history["rows"], &|row| row["bytes"] != 0, "source"),
        ),
    ])
}

#[test]
fn a_private_profile_finds_none_of_the_persons_sign_ins_or_histories() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    signed_in(&home);
    let own = home.join("own-profile");
    write(&own.join("agent-journals/direct.jsonl"), "{}\n");
    let text = |path: &Path| path.to_string_lossy().into_owned();
    let mut inherited = vec![
        ("HOME".to_owned(), text(&home)),
        ("USERPROFILE".to_owned(), text(&home)),
        // Where a launch from a Momo session's own shell points these.
        ("CODEX_HOME".to_owned(), text(&home.join(".codex"))),
    ];
    inherited.extend(
        ["PATH", "SystemRoot", "TEMP", "TMP", "TMPDIR"]
            .into_iter()
            .filter_map(|key| Some((key.to_owned(), std::env::var(key).ok()?))),
    );

    let other = temp.path().join("other-profile");
    let private = PrivateProfile::of(&other, &own, None).expect("not the person's own profile");
    let hidden = found(private.environment(inherited.clone()), &other);
    assert!(hidden.values().all(Vec::is_empty), "{hidden:?}");

    // The person's own profile still finds them all, so the lookups above were real.
    assert_eq!(PrivateProfile::of(&own, &own, None), None);
    let shown = found(inherited, &own);
    assert_eq!(shown["signed in"].len(), 3, "{shown:?}");
    // With the chats of the profile's own API accounts.
    assert_eq!(shown["history"].len(), 4, "{shown:?}");
}
