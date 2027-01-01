use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use serde_json::{Value, json};

use super::bot_connectors::{self, Opened, Picked};
use super::{Secrets, Store, mail, trackers};

fn draft(label: &str, password: Option<&str>) -> Value {
    let mut draft = json!({
        "label": label,
        "host": "imap.example.com",
        "port": 993,
        "username": "owner@example.com",
        "mailbox": "",
    });
    if let Some(password) = password {
        draft["password"] = password.into();
    }
    draft
}

async fn mail(dir: &std::path::Path, request: Value) -> Result<Value, crate::server::Fault> {
    mail::command(dir, &request).await
}

#[tokio::test]
async fn a_mail_password_goes_into_the_vault_and_never_comes_back_out() {
    let dir = tempfile::tempdir().unwrap();
    let saved = mail(
        dir.path(),
        json!({"action": "save", "draft": draft(" Work ", Some("s3cret"))}),
    )
    .await
    .unwrap();
    let account = &saved["accounts"][0];
    assert_eq!(account["label"], "Work");
    assert_eq!(account["mailbox"], "INBOX");
    assert_eq!(account["address"], "owner@example.com");
    assert_eq!(account["hasPassword"], true);
    assert_eq!(account["needsReentry"], false);
    let id = account["id"].as_str().unwrap().to_owned();
    // Neither the answer nor the file holds the password; the vault does.
    assert!(!saved.to_string().contains("s3cret"));
    let file = std::fs::read_to_string(dir.path().join("mail-accounts.json")).unwrap();
    assert!(!file.contains("s3cret") && file.contains("\"version\": 1"));
    assert_eq!(
        Secrets::new(dir.path(), Store::Mail).read(&id).unwrap(),
        "s3cret"
    );

    // An edit without a password keeps the stored one; a poll logs in with it.
    mail(
        dir.path(),
        json!({"action": "save", "id": id, "draft": draft("Work", None)}),
    )
    .await
    .unwrap();
    let poll = mail::poll_account(dir.path(), "work").await.unwrap();
    assert_eq!(poll["id"], id.as_str());
    assert_eq!(poll["connection"]["login"]["password"], "s3cret");
    assert_eq!(poll["connection"]["port"], 993);
    assert_eq!(
        mail::poll_account(dir.path(), "Home").await.unwrap(),
        Value::Null
    );

    // A new account needs a password, a label another account has is refused, and so is an unknown request.
    let refused = mail(
        dir.path(),
        json!({"action": "save", "draft": draft("Home", None)}),
    )
    .await
    .unwrap_err();
    assert_eq!(refused.message, "Invalid mail account: password");
    let taken = mail(
        dir.path(),
        json!({"action": "save", "draft": draft("WORK", Some("x"))}),
    )
    .await
    .unwrap_err();
    assert_eq!(
        taken.message,
        "Invalid mail account: label (another account has it)"
    );
    let mut bad_port = draft("Home", Some("x"));
    bad_port["port"] = json!(70_000);
    let refused = mail(dir.path(), json!({"action": "save", "draft": bad_port}))
        .await
        .unwrap_err();
    assert_eq!(refused.message, "Invalid mail account: port");
    assert!(mail(dir.path(), json!({"action": "drop"})).await.is_err());

    let removed = mail(dir.path(), json!({"action": "remove", "id": id}))
        .await
        .unwrap();
    assert_eq!(removed, json!({"accounts": []}));
    assert!(!Secrets::new(dir.path(), Store::Mail).has(&id));
}

#[tokio::test]
async fn a_legacy_secret_reads_as_entered_again_until_main_hands_it_over() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("mail-accounts.json"),
        json!({"version": 1, "accounts": [{"id": "acc-1", "label": "Work", "host": "imap.example.com", "port": 993,
            "username": "owner", "mailbox": "INBOX"}]})
        .to_string(),
    )
    .unwrap();
    let legacy = dir.path().join("mail-accounts");
    std::fs::create_dir_all(&legacy).unwrap();
    std::fs::write(legacy.join("acc-1.bin"), "c2VhbGVk").unwrap();
    let state = mail::state(dir.path());
    assert_eq!(state["accounts"][0]["needsReentry"], true);
    assert_eq!(state["accounts"][0]["hasPassword"], false);
    assert_eq!(state["accounts"][0]["address"], "");
    let fault = mail::poll_account(dir.path(), "acc-1").await.unwrap_err();
    assert!(fault.message.contains("enter it again"), "{fault:?}");

    let legacy_secret = |secret: Option<&str>| super::Legacy {
        id: "acc-1".into(),
        secret: secret.map(str::to_owned),
    };
    assert_eq!(
        super::adopt(dir.path(), Store::Mail, &[legacy_secret(Some("moved"))]).unwrap(),
        1
    );
    assert!(!legacy.join("acc-1.bin").exists());
    let state = mail::state(dir.path());
    assert_eq!(state["accounts"][0]["hasPassword"], true);
    assert_eq!(state["accounts"][0]["needsReentry"], false);
    // A second hand-over (a file left by an older copy) keeps what the vault has and only drops the file.
    std::fs::write(legacy.join("acc-1.bin"), "b2xk").unwrap();
    assert_eq!(
        super::adopt(dir.path(), Store::Mail, &[legacy_secret(Some("older"))]).unwrap(),
        0
    );
    assert!(!legacy.join("acc-1.bin").exists());
    assert_eq!(
        Secrets::new(dir.path(), Store::Mail).read("acc-1").unwrap(),
        "moved"
    );
    // A file that no longer decrypts is handed over as null and dropped.
    std::fs::write(dir.path().join("trackers-x.bin"), "").unwrap();
    let trackers_dir = dir.path().join("trackers");
    std::fs::create_dir_all(&trackers_dir).unwrap();
    std::fs::write(trackers_dir.join("linear-x.bin"), "Zm9v").unwrap();
    let dropped = super::Legacy {
        id: "linear-x".into(),
        secret: None,
    };
    assert_eq!(
        super::adopt(dir.path(), Store::Trackers, &[dropped]).unwrap(),
        0
    );
    assert!(!trackers_dir.join("linear-x.bin").exists());
    assert!(!Secrets::new(dir.path(), Store::Trackers).has("linear-x"));
}

#[test]
fn jira_sites_ids_and_auth_types_read_as_orca_reads_them() {
    use trackers::{account_id, jira_auth_type, normalize_jira_site};
    assert_eq!(
        normalize_jira_site(" acme.atlassian.net/ ").unwrap(),
        "https://acme.atlassian.net"
    );
    assert_eq!(
        normalize_jira_site("http://jira.local:8080/jira//?q=1#x").unwrap(),
        "http://jira.local:8080/jira"
    );
    assert!(normalize_jira_site("https://me:pw@acme.atlassian.net").is_err());
    assert!(normalize_jira_site("ftp://acme.example").is_err());
    assert_eq!(
        jira_auth_type("https://acme.atlassian.net", "server"),
        "cloud"
    );
    assert_eq!(jira_auth_type("https://jira.local", "server"), "server");
    assert_eq!(jira_auth_type("https://jira.local", "cloud"), "cloud");
    let id = account_id("jira", &["https://acme.atlassian.net", "me@acme.com"]);
    assert!(id.starts_with("jira-") && id.len() == 29, "{id}");
    assert_eq!(
        id,
        account_id("jira", &["https://acme.atlassian.net", "me@acme.com"])
    );
    assert_ne!(
        id,
        account_id("jira", &["https://acme.atlassian.net", "you@acme.com"])
    );
}

#[tokio::test]
async fn trackers_answer_their_state_select_and_remove_without_a_request() {
    let dir = tempfile::tempdir().unwrap();
    let linear = "linear-AAAAAAAAAAAAAAAAAAAAAAAA";
    std::fs::write(
        dir.path().join("trackers.json"),
        json!({"version": 1, "accounts": [{"id": linear, "provider": "linear", "label": "Acme",
            "viewer": {"id": "u1", "name": "Me"}, "siteUrl": "https://linear.app/acme"}],
            "selected": {"linear": "gone", "jira": null}})
        .to_string(),
    )
    .unwrap();
    let state = trackers::command(dir.path(), &json!({"action": "state"}))
        .await
        .unwrap();
    // An unknown selection falls back to the first account; no token kept reads as one to reconnect.
    assert_eq!(state["selected"], json!({"linear": linear, "jira": null}));
    assert_eq!(state["accounts"][0]["needsReconnect"], true);
    let selected = trackers::command(
        dir.path(),
        &json!({"action": "select", "provider": "linear", "selected": "all"}),
    )
    .await
    .unwrap();
    assert_eq!(selected["selected"]["linear"], "all");
    // A read of an account without a token is refused with the code the page translates.
    Secrets::new(dir.path(), Store::Trackers).remove(linear);
    let fault = trackers::command(
        dir.path(),
        &json!({"action": "detail", "accountId": linear, "id": "ENG-1"}),
    )
    .await
    .unwrap_err();
    assert_eq!(fault.code, "tracker_auth");
    assert!(
        fault.message.starts_with("[tracker_auth] Acme"),
        "{fault:?}"
    );
    // An id that would land in a REST path unchecked is refused before anything else.
    assert!(
        trackers::command(
            dir.path(),
            &json!({"action": "detail", "accountId": linear, "id": "../x"}),
        )
        .await
        .is_err()
    );
    let removed = trackers::accounts(dir.path(), &json!({"action": "remove", "id": linear}))
        .await
        .unwrap();
    assert_eq!(removed["accounts"], json!([]));
    // "all" names no account, so it stays; only a selection of the removed account falls back.
    assert_eq!(removed["selected"]["linear"], "all");
    // A Linear key outside its shape is refused before the service is asked.
    let fault = trackers::accounts(
        dir.path(),
        &json!({"action": "connect", "draft": {"provider": "linear", "apiKey": "short"}}),
    )
    .await
    .unwrap_err();
    assert_eq!(fault.message, "Enter a Linear API key");
}

fn never_pick() -> Picked {
    panic!("no picker may open for this caller")
}

fn never_open(_url: String) -> Opened {
    panic!("no browser may open for this caller")
}

#[tokio::test]
async fn a_paired_caller_is_refused_before_a_picker_or_a_credential_write() {
    let dir = tempfile::tempdir().unwrap();
    for request in [
        json!({"action": "importSlack", "mode": "url"}),
        json!({"action":"importMessenger","service":"telegram"}),
        json!({"action":"importMessenger","service":"discord"}),
        json!({"action":"removeMessenger","id":"telegram-0123456789abcdef"}),
        json!({"action": "importLinear"}),
        json!({"action": "signInGoogle"}),
        json!({"action": "removeSlack", "id": "slack-0123456789abcdef"}),
    ] {
        let fault = bot_connectors::command(dir.path(), &request, false, never_pick, never_open)
            .await
            .unwrap_err();
        assert_eq!(
            fault.message,
            "Manage connector credentials on the computer the bot runs on"
        );
    }
    // A request carrying a path (or any key not its own) is no request at all.
    let fault = bot_connectors::command(
        dir.path(),
        &json!({"action": "importSlack", "mode": "url", "path": "/tmp/x"}),
        true,
        never_pick,
        never_open,
    )
    .await
    .unwrap_err();
    assert_eq!(fault.message, "Invalid bot connectors request");
    let listed = bot_connectors::command(
        dir.path(),
        &json!({"action": "list"}),
        false,
        never_pick,
        never_open,
    )
    .await
    .unwrap();
    assert_eq!(listed, json!({"slack": [], "google": []}));
}

#[tokio::test]
async fn a_picked_file_that_is_not_a_credential_file_says_nothing_of_itself() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("secret-ish.json");
    std::fs::write(&file, r#"{"botToken": "xoxb-not valid", "extra": 1}"#).unwrap();
    let picked = Arc::new(AtomicBool::new(false));
    let seen = Arc::clone(&picked);
    let path = file.to_string_lossy().into_owned();
    let fault = bot_connectors::command(
        dir.path(),
        &json!({"action": "importSlack", "mode": "url"}),
        true,
        move || -> Picked {
            seen.store(true, Ordering::SeqCst);
            Box::pin(async move { Ok(Some(path)) })
        },
        never_open,
    )
    .await
    .unwrap_err();
    assert!(picked.load(Ordering::SeqCst));
    assert_eq!(
        fault.message,
        "Could not connect the account. Check the credential file and sign-in, then try again."
    );
    // A cancelled picker changes nothing.
    let state = bot_connectors::command(
        dir.path(),
        &json!({"action": "importSlack", "mode": "socket"}),
        true,
        || -> Picked { Box::pin(async { Ok(None) }) },
        never_open,
    )
    .await
    .unwrap();
    assert_eq!(state, json!({"slack": [], "google": []}));
}

#[tokio::test]
async fn a_credential_for_a_paired_computers_bot_is_read_here_and_kept_only_there() {
    let (here, there) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let linear = json!({"action": "importLinear"});
    // A phone page has no picker, a request that is no import is none, and a cancelled one sends nothing.
    assert!(
        bot_connectors::for_paired(&linear, false, never_pick, never_open)
            .await
            .is_err()
    );
    for request in [
        json!({"action": "list"}),
        json!({"action": "importLinear", "path": "/tmp/x"}),
    ] {
        let fault = bot_connectors::for_paired(&request, true, never_pick, never_open)
            .await
            .unwrap_err();
        assert_eq!(fault.message, "Invalid bot connectors request");
    }
    let cancelled = || -> Picked { Box::pin(async { Ok(None) }) };
    assert_eq!(
        bot_connectors::for_paired(&linear, true, cancelled, never_open)
            .await
            .unwrap(),
        None
    );
    let file = here.path().join("linear.txt");
    std::fs::write(&file, "short").unwrap();
    let path = file.to_string_lossy().into_owned();
    let chosen = bot_connectors::for_paired(
        &linear,
        true,
        move || -> Picked { Box::pin(async move { Ok(Some(path)) }) },
        never_open,
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(chosen, json!({"request": linear, "text": "short"}));

    // The computer it goes to checks it as its own and says nothing of a bad one.
    let fault = bot_connectors::accept(there.path(), &chosen)
        .await
        .unwrap_err();
    assert_eq!(
        fault.message,
        "Could not connect the account. Check the credential file and sign-in, then try again."
    );
    let google = json!({"clientId": "c.apps.googleusercontent.com", "clientSecret": "client-secret",
        "email": "me@example.com", "refreshToken": "refresh-token"});
    let sign_in = |google: &Value| json!({"request": {"action": "signInGoogle"}, "google": google});
    for (key, wrong) in [
        ("clientId", "c.example.com"),
        ("clientSecret", "two words"),
        ("email", "Me@Example.com"),
        ("refreshToken", ""),
    ] {
        let mut google = google.clone();
        google[key] = wrong.into();
        assert!(
            bot_connectors::accept(there.path(), &sign_in(&google))
                .await
                .is_err(),
            "{key}"
        );
    }
    for request in [
        json!({"action": "removeSlack", "id": "slack-0123456789abcdef"}),
        json!({"action": "list"}),
    ] {
        assert!(
            bot_connectors::accept(there.path(), &json!({"request": request}))
                .await
                .is_err()
        );
    }
    let service = Google::answering("me@example.com").await;
    let kept = bot_connectors::accept_from(there.path(), &sign_in(&google), service.at())
        .await
        .unwrap();
    assert_eq!(kept["google"][0]["email"], "me@example.com");
    assert_eq!(kept["importedId"], kept["google"][0]["id"]);
    for secret in ["client-secret", "refresh-token"] {
        assert!(!kept.to_string().contains(secret));
    }
    let value = super::routine_value_in(there.path(), "google", "me@example.com")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(value["refreshToken"], "refresh-token");
    // Nothing of it stayed on the computer it was chosen on.
    assert!(!here.path().join("bot-connectors.json").exists());
}

/// Google's token and userinfo endpoints on loopback: `refresh-token` and `new-token` sign in to `email`, any other
/// refresh token is refused.
struct Google {
    token: String,
    userinfo: String,
}

impl Google {
    async fn answering(email: &'static str) -> Self {
        use tokio::io::AsyncWriteExt;
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let at = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let asked = crate::http::test_support::read_request(&mut socket).await;
                let asked = String::from_utf8_lossy(&asked).into_owned();
                let known = ["refresh-token", "new-token"]
                    .iter()
                    .any(|token| asked.contains(&format!("refresh_token={token}&")));
                let (status, body) = if asked.starts_with("POST /token ") && known {
                    (
                        "200 OK",
                        json!({"access_token": "access", "expires_in": 3600}),
                    )
                } else if asked.starts_with("GET /userinfo ") && asked.contains("Bearer access") {
                    ("200 OK", json!({"sub": "1", "email": email}))
                } else {
                    ("400 Bad Request", json!({"error": "invalid_grant"}))
                };
                let body = body.to_string();
                let answer = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(answer.as_bytes()).await;
            }
        });
        Self {
            token: format!("{at}/token"),
            userinfo: format!("{at}/userinfo"),
        }
    }

    fn at(&self) -> crate::routines::google::Endpoints<'_> {
        crate::routines::google::Endpoints {
            token: &self.token,
            userinfo: &self.userinfo,
        }
    }
}

/// Another computer names an account and sends a token: only Google's word that they belong together replaces the
/// sign-in kept here.
#[tokio::test]
async fn a_google_token_of_another_account_or_a_dead_one_leaves_the_kept_sign_in() {
    let dir = tempfile::tempdir().unwrap();
    let request = |refresh: &str| {
        json!({"request": {"action": "signInGoogle"}, "google": {"clientId": "c.apps.googleusercontent.com",
            "clientSecret": "client-secret", "email": "me@example.com", "refreshToken": refresh}})
    };
    let mine = Google::answering("Me@Example.com").await;
    let other = Google::answering("other@example.com").await;
    bot_connectors::accept_from(dir.path(), &request("refresh-token"), mine.at())
        .await
        .unwrap();
    let kept = async || {
        super::routine_value_in(dir.path(), "google", "me@example.com")
            .await
            .unwrap()
            .unwrap()["refreshToken"]
            .clone()
    };
    for (google, refresh) in [(&other, "new-token"), (&mine, "dead-token")] {
        let fault = bot_connectors::accept_from(dir.path(), &request(refresh), google.at())
            .await
            .unwrap_err();
        assert_eq!(fault.code, "connector_import");
        assert!(!fault.message.contains(refresh));
        assert_eq!(kept().await, "refresh-token");
    }
    let state = bot_connectors::state(dir.path());
    assert_eq!(state["google"].as_array().unwrap().len(), 1);
    bot_connectors::accept_from(dir.path(), &request("new-token"), mine.at())
        .await
        .unwrap();
    assert_eq!(kept().await, "new-token");
}

#[tokio::test]
async fn kept_slack_and_google_secrets_answer_the_routines_and_replies() {
    let dir = tempfile::tempdir().unwrap();
    let app = "slack-0123456789abcdef";
    let google = "google-fedcba9876543210";
    std::fs::write(
        dir.path().join("bot-connectors.json"),
        json!({"version": 1,
            "slack": [{"id": app, "team": "Acme", "teamId": "T1", "botUserId": "U1"}],
            "google": [{"id": google, "email": "me@acme.com", "clientId": "c.apps.googleusercontent.com"}]})
        .to_string(),
    )
    .unwrap();
    let kept = Secrets::new(dir.path(), Store::Connectors);
    kept.save(&format!("{app}-bot"), "xoxb-bot-token").unwrap();
    kept.save(&format!("{app}-app"), "xapp-app-token").unwrap();
    kept.save(&format!("{google}-client"), "client-secret")
        .unwrap();
    kept.save(&format!("{google}-refresh"), "refresh-token")
        .unwrap();

    let state = bot_connectors::state(dir.path());
    assert_eq!(state["slack"][0]["socketMode"], true);
    assert_eq!(state["slack"][0]["signingSecret"], false);
    assert_eq!(state["google"][0]["needsReentry"], false);
    assert!(!state.to_string().contains("xoxb-"));

    let slack = super::routine_value_in(dir.path(), "slack", app)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(slack, json!({"appToken": "xapp-app-token"}));
    let sign = super::routine_value_in(dir.path(), "google", "ME@acme.com")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(sign["refreshToken"], "refresh-token");
    assert_eq!(sign["clientId"], "c.apps.googleusercontent.com");
    let reply = super::connector_credential_in(dir.path(), "slack", app)
        .unwrap()
        .unwrap();
    assert_eq!(reply, json!({"botToken": "xoxb-bot-token"}));
    let gone = super::connector_credential_in(dir.path(), "slack", "slack-ffffffffffffffff")
        .unwrap()
        .unwrap_err();
    assert!(gone.message.contains("no longer kept"));
    // GitHub's runner, git and gh stay main's answers.
    assert!(super::connector_credential_in(dir.path(), "github", "").is_none());
    assert!(
        super::routine_value_in(dir.path(), "git", "")
            .await
            .is_none()
    );

    let removed = bot_connectors::command(
        dir.path(),
        &json!({"action": "removeSlack", "id": app}),
        true,
        never_pick,
        never_open,
    )
    .await
    .unwrap();
    assert_eq!(removed["slack"], json!([]));
    assert!(!kept.has(&format!("{app}-bot")));
}
