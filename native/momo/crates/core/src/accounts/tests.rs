//! Comprehensive unit tests for `momo-core` multi-account registry, secret vault,
//! per-account isolation, zero-auto-login invariants, orchestration config, and all 12 IPC channels.

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use serde_json::json;

use crate::agent::adapter::AgentAdapter;
use crate::agent::backends::detect::{DiscoveryEnv, resolve_effective_cli_env};
use crate::agent::backends::direct_api::build_http_request;
use crate::agent::backends::{
    AntigravityCliAdapter, ClaudeCliAdapter, CodexCliAdapter, DirectApiAdapter, NoopToolExecutor,
};
use crate::agent::types::{BackendId, DirectApiProvider, ProviderCliKind, SessionSpec};
use crate::ipc::{Caller, IpcContext};

use super::ipc::{
    ipc_accounts_add_api, ipc_accounts_add_cli_cancel, ipc_accounts_add_cli_start,
    ipc_accounts_add_omp, ipc_accounts_list, ipc_accounts_probe_host, ipc_accounts_remove,
    ipc_accounts_update, ipc_accounts_verify, ipc_orchestration_get, ipc_orchestration_update,
    ipc_tabs_set_selection,
};
use super::secrets::SecretVault;
use super::store::{
    AccountRegistry, resolve_isolated_dir, validate_isolated_env_entry, validate_safe_segment,
};
use super::types::{
    AccountModelRef, AccountRuntimeKind, AccountStatus, AccountStorageSummary, AddApiRequest,
    AddCliStartRequest, AddOmpRequest, CliAddMode, FallbackConfig, FallbackTrigger, OmpAddMode,
    OrchestrationConfig, UpdateAccountRequest,
};

fn test_ctx(user_data: PathBuf) -> IpcContext {
    IpcContext {
        caller: Caller {
            key: "w1".to_owned(),
            window: Some(1),
            conn_id: None,
            device_id: None,
            schedule_reservation_id: None,
            native_window: None,
        },
        user_data: Some(user_data),
    }
}

fn create_fake_cli_bin(dir: &std::path::Path, stem: &str, body: &str) -> PathBuf {
    #[cfg(windows)]
    let path = dir.join(format!("{stem}.cmd"));
    #[cfg(not(windows))]
    let path = dir.join(stem);

    fs::write(&path, body).expect("write fake cli");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    }
    path
}

fn empty_discovery_env() -> DiscoveryEnv {
    DiscoveryEnv {
        path_dirs: Vec::new(),
        extra_dirs: Vec::new(),
        managed_dirs: Vec::new(),
        pathext: if cfg!(windows) {
            vec![".cmd".into(), ".exe".into(), ".bat".into()]
        } else {
            Vec::new()
        },
        is_windows: cfg!(windows),
    }
}

#[tokio::test]
async fn fresh_install_returns_zero_accounts_and_probe_host_never_auto_registers() {
    let profile = tempfile::tempdir().unwrap();
    let bin_dir = tempfile::tempdir().unwrap();
    let host_home = tempfile::tempdir().unwrap();

    // Populate fake host CLIs and existing host login files.
    #[cfg(windows)]
    let script = "@echo off\r\necho 1.2.3\r\n";
    #[cfg(not(windows))]
    let script = "#!/bin/sh\necho 1.2.3\n";
    create_fake_cli_bin(bin_dir.path(), "claude", script);
    create_fake_cli_bin(bin_dir.path(), "codex", script);
    create_fake_cli_bin(bin_dir.path(), "agy", script);
    create_fake_cli_bin(bin_dir.path(), "omp", script);

    fs::create_dir_all(host_home.path().join(".claude")).unwrap();
    fs::write(
        host_home.path().join(".claude").join(".credentials.json"),
        r#"{"token":"host-only"}"#,
    )
    .unwrap();
    fs::create_dir_all(host_home.path().join(".codex")).unwrap();
    fs::write(
        host_home.path().join(".codex").join("auth.json"),
        r#"{"token":"host-codex"}"#,
    )
    .unwrap();

    let mut env = empty_discovery_env();
    env.path_dirs.push(bin_dir.path().to_path_buf());

    let reg = AccountRegistry::new(profile.path())
        .with_discovery_env(env)
        .with_host_home(host_home.path());

    // Fresh install MUST return 0 accounts and NOT write accounts.json.
    let initial = reg.list().unwrap();
    assert!(initial.accounts.is_empty());
    assert_eq!(initial.revision, 0);
    assert!(!reg.accounts_file().exists());

    // Passive probe detects installed CLIs + host login presence + OMP...
    let probe = reg.probe_host(false, 500).await;
    assert!(probe.omp_installed);
    assert_eq!(probe.clis.len(), 3);
    let claude_probe = probe
        .clis
        .iter()
        .find(|c| c.backend == BackendId::ProviderCli(ProviderCliKind::ClaudeCode))
        .unwrap();
    assert!(claude_probe.installed);
    assert!(claude_probe.has_existing_host_login);
    let codex_probe = probe
        .clis
        .iter()
        .find(|c| c.backend == BackendId::ProviderCli(ProviderCliKind::Codex))
        .unwrap();
    assert!(codex_probe.installed);
    assert!(codex_probe.has_existing_host_login);

    // ...and MUST NEVER auto-register any account!
    let after_probe = reg.list().unwrap();
    assert!(after_probe.accounts.is_empty());
    assert_eq!(after_probe.revision, 0);
    assert!(!reg.accounts_file().exists());
}

#[tokio::test]
async fn multi_account_1_to_n_isolation_and_explicit_host_import() {
    let profile = tempfile::tempdir().unwrap();
    let bin_dir = tempfile::tempdir().unwrap();
    let host_home = tempfile::tempdir().unwrap();

    #[cfg(windows)]
    let script = "@echo off\r\necho 2.0.0\r\n";
    #[cfg(not(windows))]
    let script = "#!/bin/sh\necho 2.0.0\n";
    create_fake_cli_bin(bin_dir.path(), "claude", script);
    create_fake_cli_bin(bin_dir.path(), "codex", script);
    create_fake_cli_bin(bin_dir.path(), "agy", script);
    create_fake_cli_bin(bin_dir.path(), "omp", script);

    // Create host credentials to verify explicit import_host copies into isolated dir only on click.
    fs::create_dir_all(host_home.path().join(".claude")).unwrap();
    fs::write(
        host_home.path().join(".claude").join(".credentials.json"),
        r#"{"session":"host-claude"}"#,
    )
    .unwrap();
    fs::create_dir_all(host_home.path().join(".codex")).unwrap();
    fs::write(
        host_home.path().join(".codex").join("auth.json"),
        r#"{"access_token":"host-codex"}"#,
    )
    .unwrap();
    fs::create_dir_all(host_home.path().join(".antigravity")).unwrap();
    fs::write(
        host_home.path().join(".antigravity").join("auth.json"),
        r#"{"access_token":"host-agy-secret"}"#,
    )
    .unwrap();

    let mut env = empty_discovery_env();
    env.path_dirs.push(bin_dir.path().to_path_buf());

    let reg = Arc::new(
        AccountRegistry::new(profile.path())
            .with_discovery_env(env)
            .with_host_home(host_home.path()),
    );

    // Register TWO separate Claude Code accounts (1:N).
    let claude_a = reg
        .add_cli_start(AddCliStartRequest {
            backend: BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
            label: "Claude Work".into(),
            mode: CliAddMode::ImportHost,
        })
        .await;
    assert_eq!(claude_a.status, "completed");
    let acct_a = claude_a.account.expect("claude work account");
    assert_eq!(acct_a.kind, AccountRuntimeKind::ProviderCli);
    assert_eq!(acct_a.status, AccountStatus::Ready);
    assert_eq!(
        acct_a.storage,
        AccountStorageSummary::ManagedCliHome { isolated: true }
    );

    let claude_b = reg
        .add_cli_start(AddCliStartRequest {
            backend: BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
            label: "Claude Personal".into(),
            mode: CliAddMode::ImportHost,
        })
        .await;
    assert_eq!(claude_b.status, "completed");
    let acct_b = claude_b.account.expect("claude personal account");
    assert_ne!(acct_a.id, acct_b.id);

    // Both resolve to distinct isolated CLAUDE_CONFIG_DIR paths under `<userData>/accounts/claude_code/`.
    let iso_a = reg.resolve_session(&acct_a.id).unwrap();
    let iso_b = reg.resolve_session(&acct_b.id).unwrap();
    let dir_a = iso_a.isolated_env.get("CLAUDE_CONFIG_DIR").unwrap();
    let dir_b = iso_b.isolated_env.get("CLAUDE_CONFIG_DIR").unwrap();
    assert_ne!(dir_a, dir_b);
    assert!(PathBuf::from(dir_a).join(".credentials.json").is_file());
    assert!(PathBuf::from(dir_b).join(".credentials.json").is_file());

    // Register Codex & Antigravity via import_host.
    let codex = reg
        .add_cli_start(AddCliStartRequest {
            backend: BackendId::ProviderCli(ProviderCliKind::Codex),
            label: "Codex Main".into(),
            mode: CliAddMode::ImportHost,
        })
        .await;
    let codex_acct = codex.account.unwrap();
    assert_eq!(codex_acct.status, AccountStatus::Ready);
    let iso_codex = reg.resolve_session(&codex_acct.id).unwrap();
    let codex_home = iso_codex.isolated_env.get("CODEX_HOME").unwrap();
    assert!(PathBuf::from(codex_home).join("auth.json").is_file());

    let agy = reg
        .add_cli_start(AddCliStartRequest {
            backend: BackendId::ProviderCli(ProviderCliKind::Antigravity),
            label: "Antigravity Work".into(),
            mode: CliAddMode::ImportHost,
        })
        .await;
    let agy_acct = agy.account.unwrap();
    assert_eq!(agy_acct.status, AccountStatus::Ready);
    // Antigravity credentials were stored in the encrypted vault!
    assert!(reg.vault().has_secret(&agy_acct.id));

    // Register OMP isolated and existing_host accounts.
    let omp_iso = reg.add_omp(AddOmpRequest {
        label: "OMP Isolated".into(),
        mode: OmpAddMode::Isolated,
    });
    assert!(omp_iso.ok);
    let omp_iso_acct = omp_iso.account.unwrap();
    assert_eq!(
        omp_iso_acct.storage,
        AccountStorageSummary::OmpProfile { isolated: true }
    );
    let iso_omp = reg.resolve_session(&omp_iso_acct.id).unwrap();
    assert!(iso_omp.isolated_env.contains_key("OMP_AGENT_DIR"));

    let omp_host = reg.add_omp(AddOmpRequest {
        label: "OMP Existing Host".into(),
        mode: OmpAddMode::ExistingHost,
    });
    assert!(omp_host.ok);
    assert_eq!(
        omp_host.account.unwrap().storage,
        AccountStorageSummary::OmpProfile { isolated: false }
    );

    assert_eq!(reg.list().unwrap().accounts.len(), 6);
}

#[tokio::test]
async fn codex_fresh_login_cancel_cleans_up_reauth_staging_without_corrupting_state() {
    let profile = tempfile::tempdir().unwrap();
    let bin_dir = tempfile::tempdir().unwrap();

    // Fake codex login script that prints an auth URL and waits briefly so cancel can abort it.
    #[cfg(windows)]
    let script = "@echo off\r\necho Open https://auth.openai.com/login?state=abc123\r\nping -n 6 127.0.0.1 >nul\r\n";
    #[cfg(not(windows))]
    let script = "#!/bin/sh\necho 'Open https://auth.openai.com/login?state=abc123'\nsleep 5\n";
    create_fake_cli_bin(bin_dir.path(), "codex", script);

    let mut env = empty_discovery_env();
    env.path_dirs.push(bin_dir.path().to_path_buf());
    let reg = Arc::new(AccountRegistry::new(profile.path()).with_discovery_env(env));

    let started = reg
        .add_cli_start(AddCliStartRequest {
            backend: BackendId::ProviderCli(ProviderCliKind::Codex),
            label: "Codex Fresh".into(),
            mode: CliAddMode::FreshLogin,
        })
        .await;
    assert_eq!(started.status, "pending");
    let login_id = started.login_id.expect("loginId returned");
    let acct = started.account.expect("account created");
    assert_eq!(
        started.auth_url.as_deref(),
        Some("https://auth.openai.com/login?state=abc123")
    );

    // Cancel removes `.reauth-login` and cleans up the unverified account cleanly.
    let cancelled = reg.add_cli_cancel(&login_id);
    assert!(cancelled.ok);
    assert!(!reg.add_cli_cancel(&login_id).ok);
    assert!(reg.list().unwrap().accounts.is_empty());
    let staging = profile
        .path()
        .join("accounts")
        .join("codex")
        .join(&acct.id)
        .join(".reauth-login");
    assert!(!staging.exists());
}

#[test]
fn path_traversal_and_isolated_env_validation_fail_closed() {
    let profile = tempfile::tempdir().unwrap();

    // Path segment rejections.
    for bad in [
        "",
        ".",
        "..",
        "a/b",
        "a\\b",
        "acc\0id",
        "acc\rid",
        "acc\nid",
        "bad space",
    ] {
        assert!(
            validate_safe_segment(bad).is_err(),
            "expected segment `{bad:?}` to fail"
        );
    }

    // Isolated dir rejections.
    for bad_rel in [
        "",
        "..",
        "../escape",
        "claude_code/../../escape",
        "claude_code/./acc_1",
        "claude_code/acc\0_1",
        "claude_code/acc\r_1",
        "claude_code/acc\n_1",
        "/etc/passwd",
    ] {
        assert!(
            resolve_isolated_dir(profile.path(), bad_rel).is_err(),
            "expected relative dir `{bad_rel:?}` to fail"
        );
    }
    let valid_dir = resolve_isolated_dir(profile.path(), "claude_code/acc_1234").unwrap();
    assert!(valid_dir.starts_with(profile.path().join("accounts")));

    // Env entry rejections.
    assert!(validate_isolated_env_entry("", "/abs/path").is_err());
    assert!(validate_isolated_env_entry("BAD=KEY", "/abs/path").is_err());
    assert!(validate_isolated_env_entry("CLAUDE_CONFIG_DIR", "").is_err());
    assert!(validate_isolated_env_entry("CLAUDE_CONFIG_DIR", "   ").is_err());
    assert!(validate_isolated_env_entry("CLAUDE_CONFIG_DIR", "relative/path").is_err());
    assert!(validate_isolated_env_entry("CODEX_HOME", "relative/../escape").is_err());
    assert!(validate_isolated_env_entry("CODEX_HOME", "/abs/dir/\0bad").is_err());
    assert!(validate_isolated_env_entry("CODEX_HOME", "/abs/dir\nbad").is_err());

    let traversal_abs = profile.path().join("..").join("escape");
    assert!(
        validate_isolated_env_entry("CLAUDE_CONFIG_DIR", &traversal_abs.to_string_lossy()).is_err()
    );

    // `resolve_effective_cli_env` MUST fail closed on invalid `isolated_env` or unisolated `account_id`.
    let claude_backend = BackendId::ProviderCli(ProviderCliKind::ClaudeCode);
    let mut bad_spec = SessionSpec::new("s1", profile.path());
    bad_spec
        .isolated_env
        .insert("CLAUDE_CONFIG_DIR".into(), "relative/not-allowed".into());
    assert!(resolve_effective_cli_env(claude_backend, &bad_spec).is_err());

    let mut missing_iso_spec = SessionSpec::new("s2", profile.path());
    missing_iso_spec.account_id = Some("acc_unregistered_123".into());
    assert!(resolve_effective_cli_env(claude_backend, &missing_iso_spec).is_err());
    assert!(
        resolve_effective_cli_env(
            BackendId::ProviderCli(ProviderCliKind::Codex),
            &missing_iso_spec
        )
        .is_err()
    );
    assert!(
        resolve_effective_cli_env(
            BackendId::ProviderCli(ProviderCliKind::Antigravity),
            &missing_iso_spec
        )
        .is_err()
    );
}

#[tokio::test]
async fn cli_adapters_fail_closed_on_invalid_isolated_env_at_start() {
    let dir = tempfile::tempdir().unwrap();
    let fake_bin = create_fake_cli_bin(dir.path(), "fake-cli", "echo ok\n");

    let mut spec = SessionSpec::new("iso-check", dir.path());
    spec.account_id = Some("acc_bad_iso".into());
    spec.isolated_env
        .insert("CLAUDE_CONFIG_DIR".into(), "../escape".into());

    let claude = ClaudeCliAdapter::with_binary(&fake_bin);
    assert!(claude.start(spec.clone()).await.is_err());

    let mut codex_spec = SessionSpec::new("iso-check-codex", dir.path());
    codex_spec.account_id = Some("acc_bad_codex".into());
    codex_spec
        .isolated_env
        .insert("CODEX_HOME".into(), "".into());
    let codex = CodexCliAdapter::with_binary(&fake_bin);
    assert!(codex.start(codex_spec).await.is_err());

    let mut agy_spec = SessionSpec::new("iso-check-agy", dir.path());
    agy_spec.account_id = Some("acc_bad_agy".into());
    agy_spec
        .isolated_env
        .insert("ANTIGRAVITY_HOME".into(), "relative/dir".into());
    let agy = AntigravityCliAdapter::with_binary(&fake_bin);
    assert!(agy.start(agy_spec).await.is_err());
}

#[test]
fn direct_api_secret_vault_never_leaks_to_accounts_json_and_supports_google_direct_api() {
    let profile = tempfile::tempdir().unwrap();
    let reg = AccountRegistry::new(profile.path());
    let canary_anthropic = "sk-ant-canary-secret-never-write-plaintext-123456";
    let canary_google = "AIzaSyCanaryGoogleGeminiKey9876543210";

    // Reject plaintext http:// non-loopback endpoint with API key (and scrub key from error).
    let bad_http = reg.add_api(AddApiRequest {
        backend: BackendId::DirectApi(DirectApiProvider::Anthropic),
        label: "Insecure".into(),
        api_key: canary_anthropic.into(),
        custom_base_url: Some("http://example.com/v1".into()),
    });
    assert!(!bad_http.ok);
    assert!(
        !bad_http
            .error
            .as_deref()
            .unwrap_or("")
            .contains(canary_anthropic)
    );

    // Add Anthropic Direct API account.
    let added_ant = reg.add_api(AddApiRequest {
        backend: BackendId::DirectApi(DirectApiProvider::Anthropic),
        label: "Anthropic Prod".into(),
        api_key: canary_anthropic.into(),
        custom_base_url: None,
    });
    assert!(added_ant.ok);
    let ant_acct = added_ant.account.unwrap();
    assert_eq!(ant_acct.storage, AccountStorageSummary::EncryptedSecret);
    assert!(!ant_acct.cached_models.is_empty());

    // Add Google Gemini Direct API account (first-class DirectApiProvider::Google!).
    let added_google = reg.add_api(AddApiRequest {
        backend: BackendId::DirectApi(DirectApiProvider::Google),
        label: "Gemini Studio".into(),
        api_key: canary_google.into(),
        custom_base_url: None,
    });
    assert!(added_google.ok);
    let google_acct = added_google.account.unwrap();
    assert_eq!(
        google_acct.backend,
        BackendId::DirectApi(DirectApiProvider::Google)
    );
    assert!(
        google_acct
            .cached_models
            .iter()
            .any(|m| m.id == "gemini-2.5-pro")
    );

    // Raw `accounts.json` on disk MUST NOT contain either plaintext API key!
    let raw_accounts_json = fs::read_to_string(reg.accounts_file()).unwrap();
    assert!(!raw_accounts_json.contains(canary_anthropic));
    assert!(!raw_accounts_json.contains(canary_google));

    // Wire serialization of `accounts:list` MUST NOT contain either API key!
    let wire_json = serde_json::to_string(&reg.list().unwrap()).unwrap();
    assert!(!wire_json.contains(canary_anthropic));
    assert!(!wire_json.contains(canary_google));

    // Encrypted vault file on disk MUST NOT contain plaintext API key bytes!
    let enc_file = reg.vault().vault_dir().join(format!("{}.enc", ant_acct.id));
    let enc_bytes = fs::read(&enc_file).unwrap();
    assert!(
        !enc_bytes
            .windows(canary_anthropic.len())
            .any(|w| w == canary_anthropic.as_bytes()),
        "encrypted vault file must not store plaintext secret"
    );

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&enc_file).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        let acc_mode = fs::metadata(reg.accounts_file())
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(acc_mode, 0o600);
    }

    // Decrypted lookup returns exact stored keys.
    assert_eq!(
        reg.resolve_api_key(&ant_acct.id).as_deref(),
        Some(canary_anthropic)
    );
    assert_eq!(
        reg.resolve_api_key(&google_acct.id).as_deref(),
        Some(canary_google)
    );

    // Google Direct API HTTP request builds cleanly and redacts auth in Debug.
    let spec = SessionSpec::new("g-sess", profile.path());
    let req = build_http_request(
        DirectApiProvider::Google,
        &spec,
        &[crate::agent::backends::ConversationMessage::user("hi")],
        &[],
        Some(canary_google),
        None,
    )
    .unwrap();
    assert!(req.url.contains("generativelanguage.googleapis.com"));
    assert!(req.has_auth_header("authorization"));
    assert!(!format!("{req:?}").contains(canary_google));

    // Disabling account blocks `resolve_api_key` and `resolve_session`!
    let disabled = reg.update(UpdateAccountRequest {
        id: ant_acct.id.clone(),
        label: Some("Anthropic Disabled".into()),
        enabled: Some(false),
        custom_base_url: None,
    });
    assert!(disabled.ok);
    assert!(reg.resolve_api_key(&ant_acct.id).is_none());
    assert!(reg.resolve_session(&ant_acct.id).is_err());

    // SecretVault rejects path-traversal secret refs.
    assert!(SecretVault::validate_secret_ref("../escape").is_err());
}

#[tokio::test]
async fn direct_api_adapter_never_falls_back_to_ambient_env_and_uses_account_vault() {
    let profile = tempfile::tempdir().unwrap();
    let reg = Arc::new(AccountRegistry::new(profile.path()));

    let adapter = DirectApiAdapter::new(DirectApiProvider::Anthropic, Arc::new(NoopToolExecutor));
    // With 0 registered accounts in the shared profile, detect_installed MUST be Unauthenticated.
    let _guard = crate::ipc::TEST_LOCK.lock().await;
    super::set_shared_registry_for_test(Some(Arc::clone(&reg)));
    let detected = adapter.detect_installed().await;
    assert_eq!(
        detected.status,
        crate::agent::types::InstallStatus::Unauthenticated
    );

    // Without a registered account or explicit override, sending a turn fails with NotInstalled
    // (never falls back to ambient process env vars).
    let spec_unauth = SessionSpec::new("no-ambient", profile.path());
    let sess = adapter.start(spec_unauth).await.unwrap();
    let err = adapter
        .send_turn(&sess, crate::agent::types::TurnInput::text("hello"))
        .await
        .unwrap_err();
    assert_eq!(err.code(), "not_installed");

    // Once an account is registered in AccountRegistry, detect_installed reports Available!
    let added = reg.add_api(AddApiRequest {
        backend: BackendId::DirectApi(DirectApiProvider::Anthropic),
        label: "Vault Key".into(),
        api_key: "sk-ant-vault-only-999999".into(),
        custom_base_url: None,
    });
    assert!(added.ok);
    let detected_after = adapter.detect_installed().await;
    assert!(detected_after.is_available());

    super::set_shared_registry_for_test(None);
}

#[test]
fn orchestration_crud_validates_accounts_and_remove_clears_dangling_refs() {
    let profile = tempfile::tempdir().unwrap();
    let reg = AccountRegistry::new(profile.path());

    // Initial orchestration state is empty with revision 0.
    let init = reg.orchestration_get().unwrap();
    assert_eq!(init.revision, 0);
    assert!(init.config.default_coordinator.is_none());

    // Reject unknown accountId before writing orchestration.json.
    let rejected = reg.orchestration_update(OrchestrationConfig {
        default_coordinator: Some(AccountModelRef {
            account_id: "acc_nonexistent".into(),
            model_id: "claude-sonnet-4-6".into(),
            sub_provider: None,
        }),
        ..OrchestrationConfig::default()
    });
    assert!(!rejected.ok);
    assert!(!reg.orchestration_file().exists());

    // Register two accounts.
    let a1 = reg
        .add_api(AddApiRequest {
            backend: BackendId::DirectApi(DirectApiProvider::Anthropic),
            label: "Primary".into(),
            api_key: "sk-ant-orch-primary-123456".into(),
            custom_base_url: None,
        })
        .account
        .unwrap();
    let a2 = reg
        .add_api(AddApiRequest {
            backend: BackendId::DirectApi(DirectApiProvider::Google),
            label: "Fallback".into(),
            api_key: "AIzaSyOrchFallback987654321".into(),
            custom_base_url: None,
        })
        .account
        .unwrap();

    let mut role_chains = BTreeMap::new();
    role_chains.insert(
        "review".to_owned(),
        vec![
            AccountModelRef {
                account_id: a1.id.clone(),
                model_id: "claude-opus-4-6".into(),
                sub_provider: None,
            },
            AccountModelRef {
                account_id: a2.id.clone(),
                model_id: "gemini-2.5-pro".into(),
                sub_provider: None,
            },
        ],
    );
    let cfg = OrchestrationConfig {
        default_coordinator: Some(AccountModelRef {
            account_id: a1.id.clone(),
            model_id: "claude-sonnet-4-6".into(),
            sub_provider: None,
        }),
        worker: Some(AccountModelRef {
            account_id: a2.id.clone(),
            model_id: "gemini-2.5-flash".into(),
            sub_provider: None,
        }),
        review: Some(AccountModelRef {
            account_id: a1.id.clone(),
            model_id: "claude-opus-4-6".into(),
            sub_provider: None,
        }),
        fast_helper: Some(AccountModelRef {
            account_id: a2.id.clone(),
            model_id: "gemini-2.5-flash-lite".into(),
            sub_provider: None,
        }),
        fallback: FallbackConfig {
            enabled: true,
            triggers: vec![
                FallbackTrigger::RateLimit,
                FallbackTrigger::QuotaExhausted,
                FallbackTrigger::AuthError,
            ],
            default_chain: vec![
                AccountModelRef {
                    account_id: a1.id.clone(),
                    model_id: "claude-sonnet-4-6".into(),
                    sub_provider: None,
                },
                AccountModelRef {
                    account_id: a2.id.clone(),
                    model_id: "gemini-2.5-pro".into(),
                    sub_provider: None,
                },
            ],
            role_chains,
        },
    };

    let updated = reg.orchestration_update(cfg.clone());
    assert!(updated.ok);
    assert_eq!(updated.revision, 1);
    assert!(reg.orchestration_file().exists());

    // Reload from disk in a brand-new registry instance to prove atomic persistence.
    let reg_reloaded = AccountRegistry::new(profile.path());
    assert_eq!(reg_reloaded.orchestration_get().unwrap().config, cfg);

    // Removing `a1` deletes its vault secret and cleans EVERY dangling ref across roles & fallback chains!
    let removed = reg_reloaded.remove(&a1.id);
    assert!(removed.ok);
    assert!(
        removed
            .cleared_roles
            .contains(&"defaultCoordinator".to_owned())
    );
    assert!(removed.cleared_roles.contains(&"review".to_owned()));
    assert!(
        removed
            .cleared_roles
            .contains(&"fallback.defaultChain".to_owned())
    );
    assert!(
        removed
            .cleared_roles
            .contains(&"fallback.roleChains.review".to_owned())
    );
    assert!(!removed.cleared_roles.contains(&"worker".to_owned()));
    assert!(!reg_reloaded.vault().has_secret(&a1.id));

    let post = reg_reloaded.orchestration_get().unwrap();
    assert!(post.config.default_coordinator.is_none());
    assert!(post.config.review.is_none());
    assert_eq!(post.config.worker.as_ref().unwrap().account_id, a2.id);
    assert_eq!(post.config.fallback.default_chain.len(), 1);
    assert_eq!(post.config.fallback.default_chain[0].account_id, a2.id);
    assert_eq!(post.config.fallback.role_chains["review"].len(), 1);
    assert_eq!(
        post.config.fallback.role_chains["review"][0].account_id,
        a2.id
    );
}

#[tokio::test]
async fn all_12_ipc_handlers_round_trip_wire_contract() {
    let profile = tempfile::tempdir().unwrap();
    let ctx = || test_ctx(profile.path().to_path_buf());

    // 1. accounts:list (fresh = 0 accounts)
    let listed = ipc_accounts_list(ctx(), vec![]).await.unwrap().unwrap();
    assert_eq!(listed["accounts"], json!([]));
    assert_eq!(listed["revision"], 0);

    // 2. accounts:probe-host (passive)
    let probed = ipc_accounts_probe_host(ctx(), vec![json!({"probeVersions": false})])
        .await
        .unwrap()
        .unwrap();
    assert!(probed["clis"].is_array());
    assert!(probed["ompInstalled"].is_boolean());

    // 3. accounts:add-api
    let added = ipc_accounts_add_api(
        ctx(),
        vec![json!({
            "backend": { "kind": "direct_api", "provider": "google" },
            "label": "Gemini IPC",
            "apiKey": "AIzaSyIpcRoundTripTestKey12345"
        })],
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(added["ok"], true);
    let acct_id = added["account"]["id"].as_str().unwrap().to_owned();
    assert_eq!(added["account"]["storage"]["kind"], "encrypted_secret");

    // 4. accounts:add-omp
    let omp_added = ipc_accounts_add_omp(
        ctx(),
        vec![json!({ "label": "OMP ISO", "mode": "isolated" })],
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(omp_added["ok"], true);
    assert_eq!(omp_added["account"]["storage"]["kind"], "omp_profile");
    assert_eq!(omp_added["account"]["storage"]["isolated"], true);

    // 5. accounts:add-cli-start & 6. accounts:add-cli-cancel
    let cli_start = ipc_accounts_add_cli_start(
        ctx(),
        vec![json!({
            "backend": { "kind": "provider_cli", "provider": "claude_code" },
            "label": "Claude Import",
            "mode": "import_host"
        })],
    )
    .await
    .unwrap()
    .unwrap();
    assert!(cli_start["account"]["id"].is_string());

    let cli_cancel = ipc_accounts_add_cli_cancel(ctx(), vec![json!({ "loginId": "unknown" })])
        .await
        .unwrap()
        .unwrap();
    assert_eq!(cli_cancel["ok"], false);

    // 7. accounts:update
    let updated = ipc_accounts_update(
        ctx(),
        vec![json!({
            "id": acct_id,
            "label": "Gemini IPC Renamed",
            "customBaseUrl": "https://generativelanguage.googleapis.com/v1beta/openai"
        })],
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(updated["ok"], true);
    assert_eq!(updated["account"]["label"], "Gemini IPC Renamed");

    // 8. accounts:verify
    let verified = ipc_accounts_verify(ctx(), vec![json!({ "id": acct_id })])
        .await
        .unwrap()
        .unwrap();
    assert_eq!(verified["ok"], true);
    assert_eq!(verified["account"]["status"]["state"], "ready");

    // 9. orchestration:get & 10. orchestration:update
    let orch_get = ipc_orchestration_get(ctx(), vec![]).await.unwrap().unwrap();
    assert_eq!(orch_get["revision"], 0);

    let orch_upd = ipc_orchestration_update(
        ctx(),
        vec![json!({
            "config": {
                "defaultCoordinator": {
                    "accountId": acct_id,
                    "modelId": "gemini-2.5-pro"
                },
                "fallback": {
                    "enabled": true,
                    "triggers": ["rate_limit", "overloaded"],
                    "defaultChain": [],
                    "roleChains": {}
                }
            }
        })],
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(orch_upd["ok"], true);
    assert_eq!(orch_upd["revision"], 1);

    // 11. tabs:set-selection (unknown account rejected; unknown tab rejected cleanly)
    let sel_bad_acct = ipc_tabs_set_selection(
        ctx(),
        vec![json!({
            "tabId": "tab-1",
            "accountId": "acc_missing",
            "modelId": "gemini-2.5-pro"
        })],
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(sel_bad_acct["ok"], false);

    let sel_no_tab = ipc_tabs_set_selection(
        ctx(),
        vec![json!({
            "tabId": "tab-missing",
            "accountId": acct_id,
            "modelId": "gemini-2.5-pro"
        })],
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(sel_no_tab["ok"], false);
    assert_eq!(sel_no_tab["error"], "tab_not_found");

    // 12. accounts:remove clears defaultCoordinator!
    let removed = ipc_accounts_remove(ctx(), vec![json!({ "id": acct_id })])
        .await
        .unwrap()
        .unwrap();
    assert_eq!(removed["ok"], true);
    assert_eq!(removed["clearedRoles"], json!(["defaultCoordinator"]));
}

#[tokio::test]
async fn corrupt_accounts_and_orchestration_json_fail_closed_without_overwriting() {
    let profile = tempfile::tempdir().unwrap();
    let reg = Arc::new(AccountRegistry::new(profile.path()));
    let ctx = || test_ctx(profile.path().to_path_buf());

    // 1. Corrupt `accounts.json`: MUST fail closed on read AND on every write, leaving the exact
    // corrupt bytes untouched on disk (never silently treating it as `[]` and overwriting!).
    let corrupt_accounts = b"{ \"version\": 1, \"accounts\": [ CORRUPT_JSON";
    fs::write(reg.accounts_file(), corrupt_accounts).unwrap();

    let list_err = reg.list().unwrap_err();
    assert!(list_err.contains("corrupt accounts.json"));
    let ipc_list_err = ipc_accounts_list(ctx(), vec![]).await.unwrap_err();
    assert_eq!(ipc_list_err.code, "corrupt_accounts_store");

    let add_api_res = reg.add_api(AddApiRequest {
        backend: BackendId::DirectApi(DirectApiProvider::Anthropic),
        label: "Should Fail".into(),
        api_key: "sk-ant-corrupt-guard-123456".into(),
        custom_base_url: None,
    });
    assert!(!add_api_res.ok);
    assert!(
        add_api_res
            .error
            .as_deref()
            .unwrap_or("")
            .contains("corrupt accounts.json")
    );

    let add_omp_res = reg.add_omp(AddOmpRequest {
        label: "Should Fail OMP".into(),
        mode: OmpAddMode::Isolated,
    });
    assert!(!add_omp_res.ok);

    let add_cli_res = reg
        .add_cli_start(AddCliStartRequest {
            backend: BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
            label: "Should Fail CLI".into(),
            mode: CliAddMode::ImportHost,
        })
        .await;
    assert_eq!(add_cli_res.status, "error");

    let update_res = reg.update(UpdateAccountRequest {
        id: "acc_any".into(),
        label: Some("Nope".into()),
        enabled: None,
        custom_base_url: None,
    });
    assert!(!update_res.ok);

    let verify_res = reg.verify("acc_any");
    assert!(!verify_res.ok);

    let remove_res = reg.remove("acc_any");
    assert!(!remove_res.ok);

    let orch_upd_res = reg.orchestration_update(OrchestrationConfig::default());
    assert!(!orch_upd_res.ok);

    // Exact corrupt bytes MUST remain untouched on disk.
    assert_eq!(fs::read(reg.accounts_file()).unwrap(), corrupt_accounts);

    // 2. Corrupt `orchestration.json` (with valid `accounts.json`): MUST fail closed without overwriting.
    fs::remove_file(reg.accounts_file()).unwrap();
    let reg2 = Arc::new(AccountRegistry::new(profile.path()));
    let added = reg2.add_api(AddApiRequest {
        backend: BackendId::DirectApi(DirectApiProvider::Google),
        label: "Valid Account".into(),
        api_key: "AIzaSyValidAccountForOrchCorrupt123".into(),
        custom_base_url: None,
    });
    assert!(added.ok);
    let acct_id = added.account.unwrap().id;

    let corrupt_orch = b"{ \"version\": 1, \"config\": { BROKEN";
    fs::write(reg2.orchestration_file(), corrupt_orch).unwrap();

    let reg3 = AccountRegistry::new(profile.path());
    let orch_err = reg3.orchestration_get().unwrap_err();
    assert!(orch_err.contains("corrupt orchestration.json"));
    let ipc_orch_err = ipc_orchestration_get(ctx(), vec![]).await.unwrap_err();
    assert_eq!(ipc_orch_err.code, "corrupt_orchestration_store");

    let upd_orch = reg3.orchestration_update(OrchestrationConfig::default());
    assert!(!upd_orch.ok);
    let rem_acct = reg3.remove(&acct_id);
    assert!(!rem_acct.ok);

    // Exact corrupt `orchestration.json` bytes MUST remain untouched on disk, and valid account preserved!
    assert_eq!(fs::read(reg3.orchestration_file()).unwrap(), corrupt_orch);
    assert_eq!(reg3.list().unwrap().accounts.len(), 1);
    let _ = super::raw_profile_configured_flag();
}
