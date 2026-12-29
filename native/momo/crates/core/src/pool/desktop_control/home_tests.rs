//! Exercise the real pool wire, not a hand-authored HostState.tabs fixture.
use super::*;
use crate::agent::{BackendId, ProviderCliKind, ResumeHandle, journal::new_pending_handle};
use crate::agentctl::{journal::system_clock, service::AgentControl};
use crate::ports::Port;
use momo_services::home_repo::{Channel, HomeRepo};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

#[test]
fn home_tools_never_grant_access_to_a_peer_window_alone() {
    use momo_services::home_repo::{AgentDenial, Error};
    let check = callbacks::home_window(Default::default());
    for write in [false, true] {
        assert_eq!(
            check(super::super::peer::HOST, write),
            Err(Error::AgentDenied(AgentDenial::PeerWindow))
        );
        assert_eq!(check(0, write), Err(Error::Forbidden));
        assert_eq!(check(1, write), Ok("1".into()));
    }
}

async fn publish(cli: ProviderCliKind, recover: bool) {
    // The pool is thread-local, but the port registry is shared by all six cases.
    static NEXT_PORT: AtomicU64 = AtomicU64::new(1_128_001);
    let (dir, ctx) = super::super::desktop_resume::test_desktop_without_omp();
    let remote = HomeRepo::test_server(dir.path());
    let home = HomeRepo::test_with_remote(&dir.path().join("home"), "a", &remote, Arc::default());
    let work = dir.path().join("work");
    std::fs::create_dir_all(work.join("src")).unwrap();
    std::fs::write(work.join("src/parser.rs"), "// before").unwrap();
    let backend = BackendId::ProviderCli(cli);
    let pending = new_pending_handle(backend).unwrap();
    ctx.name_lane("held", Some("first-turn".into()));
    let set_handle = |handle: ResumeHandle| {
        ctx.with(|p| {
            let e = p.entry_mut("held").unwrap();
            e.backend = Some(backend);
            e.cwd = Some(work.to_str().unwrap().into());
            e.process_tag = Some("fixture-tag".into());
            e.session_file = Some(handle.native_id.clone());
            e.resume_handle = Some(handle);
            e.session_generation
        })
    };
    let generation = set_handle(pending);
    let first = snapshot_with(&ctx, vec![], |_| unreachable!())
        .await
        .unwrap();
    assert_eq!(first["observed"][0]["sessionGeneration"], generation);
    assert!(
        first["observed"][0]["row"]
            .get("sessionGeneration")
            .is_none()
    );
    let state: service::host::HostState = serde_json::from_str(&first.to_string()).unwrap();
    assert_eq!(
        state.tabs[0].session_generation,
        Some(generation),
        "{cli:?}"
    );
    let (events, _tx, _rx) = Events::capture();
    let control = AgentControl::new(
        Port::open(&events, NEXT_PORT.fetch_add(1, Ordering::Relaxed), state).unwrap(),
        Default::default(),
        &service::Files {
            momo_home: Some(dir.path().to_owned()),
            ..Default::default()
        },
        Default::default(),
        system_clock(),
    )
    .unwrap();
    control.host.port().test_attach(|method, args| {
        let settings = method == "command" && args["command"]["type"] == "get_settings";
        Box::pin(async move {
            Ok(if settings {
                json!({"success":true,"data":{"values":{"tools.approvalMode":"always-ask"}}})
            } else {
                Value::Null
            })
        })
    });
    control.set_home_window_check(callbacks::home_window(dir.path().to_owned()));
    home.request(
        Channel::Manage,
        json!({"op":"connect","repository":"sample/home"}),
        Arc::new(|| true),
        None,
    )
    .await
    .unwrap();
    control.connect_home_repo(home.clone(), None).unwrap();
    let named = ResumeHandle::new(backend, "real-thread");
    assert_eq!(set_handle(named.clone()), generation);
    let next = snapshot_with(&ctx, vec![], |_| unreachable!())
        .await
        .unwrap();
    control.test_home_cli_turn(named, next, recover).await;
    home.request(
        Channel::Manage,
        json!({"op":"runCurator"}),
        Arc::new(|| true),
        None,
    )
    .await
    .unwrap();
    let history = home
        .request(
            Channel::Read,
            json!({"op":"learning"}),
            Arc::new(|| true),
            None,
        )
        .await
        .unwrap();
    let rows = history["receipts"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{cli:?} {history}");
    assert_eq!(rows[0]["state"], "published", "{history}");
    let mut git = std::process::Command::new("git");
    for var in crate::run::GIT_SELECTOR_VARS {
        git.env_remove(var);
    }
    let out = git
        .current_dir(remote)
        .args(["show", "HEAD", "--", "lessons"])
        .output()
        .unwrap();
    let log = String::from_utf8(out.stdout).unwrap();
    assert!(out.status.success() && log.contains("parser.rs"), "{log}");
    assert!(
        log.contains("반환 형식을 통일") && log.contains("입력 변환 회귀 테스트"),
        "{log}"
    );
    assert_eq!(log.contains("E0308"), recover, "{log}");
    assert!(!log.contains("fixture-tag") && !log.contains("real-thread"));
    control.host.port().close();
}

// Each test gets the desktop harness's own thread-local pool and hub.
macro_rules! first_turn {
    ($name:ident, $provider:ident, $recover:literal) => {
        #[tokio::test]
        async fn $name() {
            publish(ProviderCliKind::$provider, $recover).await;
        }
    };
}
first_turn!(desktop_first_cli_turn_codex, Codex, false);
first_turn!(desktop_first_cli_turn_claude, ClaudeCode, false);
first_turn!(desktop_first_cli_turn_antigravity, Antigravity, false);
first_turn!(desktop_first_cli_turn_codex_repair, Codex, true);
first_turn!(desktop_first_cli_turn_claude_repair, ClaudeCode, true);
first_turn!(desktop_first_cli_turn_antigravity_repair, Antigravity, true);
