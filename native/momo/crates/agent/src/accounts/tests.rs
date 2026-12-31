//! Comprehensive unit tests for `momo-core` multi-account registry, secret vault,
//! per-account isolation, zero-auto-login invariants, orchestration config, and all 12 IPC channels.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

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
    AccountModelDescriptor, AccountModelRef, AccountRuntimeKind, AccountStatus,
    AccountStorageSummary, AddApiRequest, AddCliStartRequest, AddOmpRequest, CliAddMode,
    FallbackConfig, FallbackTrigger, OmpAddMode, OrchestrationConfig, UpdateAccountRequest,
};

fn test_ctx(user_data: PathBuf) -> IpcContext {
    IpcContext {
        user_data: Some(user_data),
        ..crate::test_ipc_context(Some(1), None)
    }
}

fn create_fake_cli_bin(dir: &std::path::Path, stem: &str, body: &str) -> PathBuf {
    #[cfg(unix)]
    {
        // A concurrent fork must not inherit a writer to the CLI we are about to execute.
        momo_base::test_script::write_script(dir, stem, body);
        dir.join(stem)
    }
    #[cfg(windows)]
    {
        let path = dir.join(format!("{stem}.cmd"));
        let body = body.replace("\r\n", "\n").replace('\n', "\r\n");
        fs::write(&path, body).expect("write fake cli");
        path
    }
}

fn fake_signed_in_clis(bin: &std::path::Path) {
    #[cfg(unix)]
    {
        create_fake_cli_bin(
            bin,
            "claude",
            r#"#!/bin/sh
test "$*" = "auth status --json" && echo '{"loggedIn":true}'
"#,
        );
        create_fake_cli_bin(
            bin,
            "agy",
            r#"#!/bin/sh
if [ "$*" = "--version" ]; then
    test "$AGY_CLI_DISABLE_AUTO_UPDATE" = true || exit 9
    echo 1.5.21
    exit 0
fi
test "$AGY_CLI_FORCE_FILE_TOKEN_STORAGE" = true || exit 1
test "$ANTIGRAVITY_GEMINI_DIR" != "$HOME/.gemini" || exit 1
case " $* " in *" --gemini-dir $ANTIGRAVITY_GEMINI_DIR "*) ;; *) exit 1;; esac
file="$ANTIGRAVITY_GEMINI_DIR/antigravity-cli/antigravity-oauth-token"
if [ "$1 $2" = "acp --login" ]; then
    echo 'https://accounts.google.com/o/oauth2/v2/auth'
    read -r code && [ "$code" = fixture-code ] || exit 1
    mkdir -p "$(dirname "$file")"
    echo '{"token":{"access_token":"fixture"}}' > "$file"
    exit 0
fi
test -f "$file" || exit 1
while IFS= read -r line; do
    id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
    case "$line" in
        *'"method":"initialize"'*)
            echo "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"protocolVersion\":1}}"
            ;;
        *'"method":"session/list"'*)
            echo "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"sessions\":[]}}"
            ;;
        *'"method":"session/new"'*|*'"method":"session/resume"'*)
            echo "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"sessionId\":\"fixture\",\"modes\":{\"currentModeId\":\"default\"}}}"
            ;;
        *'"method":"session/set_mode"'*|*'"method":"session/set_model"'*|*'"method":"session/set_config_option"'*|*'"method":"session/close"'*)
            echo "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{}}"
            ;;
        *'"method":"session/prompt"'*)
            echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"fixture","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"isolated reply"}}}}'
            echo "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"stopReason\":\"end_turn\"}}"
            ;;
    esac
done
"#,
        );
    }
    #[cfg(windows)]
    {
        create_fake_cli_bin(bin, "claude", "@echo off\r\necho {\"loggedIn\":true}\r\n");
        create_fake_cli_bin(
            bin,
            "agy",
            r#"@echo off
setlocal enabledelayedexpansion
if "%~1"=="--version" if not "%AGY_CLI_DISABLE_AUTO_UPDATE%"=="true" exit /b 9
if "%~1"=="--version" (echo 1.5.21& exit /b 0)
if not "%AGY_CLI_FORCE_FILE_TOKEN_STORAGE%"=="true" exit /b 1
if "%~1"=="acp" if "%~2"=="--login" goto login
if not exist "%ANTIGRAVITY_GEMINI_DIR%\antigravity-cli\antigravity-oauth-token" exit /b 1
set /a seq=0
:loop
set "req="
set /p req=
if not defined req exit /b 0
echo !req! | findstr /c:"\"session/cancel\"" >nul && goto loop
set /a seq+=1
echo !req! | findstr /c:"\"initialize\"" >nul && (
  echo {"jsonrpc":"2.0","id":!seq!,"result":{"protocolVersion":1}}
  goto loop
)
echo !req! | findstr /c:"\"session/list\"" >nul && (
  echo {"jsonrpc":"2.0","id":!seq!,"result":{"sessions":[]}}
  exit /b 0
)
echo !req! | findstr /c:"\"session/new\"" >nul && (
  echo {"jsonrpc":"2.0","id":!seq!,"result":{"sessionId":"fixture","modes":{"currentModeId":"default"}}}
  goto loop
)
echo !req! | findstr /c:"\"session/resume\"" >nul && (
  echo {"jsonrpc":"2.0","id":!seq!,"result":{"sessionId":"fixture","modes":{"currentModeId":"default"}}}
  goto loop
)
echo !req! | findstr /c:"\"session/set_mode\"" >nul && (
  echo {"jsonrpc":"2.0","id":!seq!,"result":{}}
  goto loop
)
echo !req! | findstr /c:"\"session/set_model\"" >nul && (
  echo {"jsonrpc":"2.0","id":!seq!,"result":{}}
  goto loop
)
echo !req! | findstr /c:"\"session/set_config_option\"" >nul && (
  echo {"jsonrpc":"2.0","id":!seq!,"result":{}}
  goto loop
)
echo !req! | findstr /c:"\"session/close\"" >nul && (
  echo {"jsonrpc":"2.0","id":!seq!,"result":{}}
  exit /b 0
)
echo !req! | findstr /c:"\"session/prompt\"" >nul && (
  echo {"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"fixture","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"isolated reply"}}}}
  echo {"jsonrpc":"2.0","id":!seq!,"result":{"stopReason":"end_turn"}}
  goto loop
)
goto loop
:login
echo https://accounts.google.com/o/oauth2/v2/auth
set /p code=
if not "%code%"=="fixture-code" exit /b 1
mkdir "%ANTIGRAVITY_GEMINI_DIR%\antigravity-cli"
echo {"token":{"access_token":"fixture"}} > "%ANTIGRAVITY_GEMINI_DIR%\antigravity-cli\antigravity-oauth-token"
"#,
        );
    }
}

fn empty_discovery_env() -> DiscoveryEnv {
    DiscoveryEnv {
        path_dirs: Vec::new(),
        extra_dirs: Vec::new(),
        managed_dirs: Vec::new(),
        managed_first: Vec::new(),
        pathext: if cfg!(windows) {
            vec![".cmd".into(), ".exe".into(), ".bat".into()]
        } else {
            Vec::new()
        },
        is_windows: cfg!(windows),
    }
}

// Import tests must never discover a developer's actual CLI or look for credentials in their home.
pub(super) fn isolated_registry(profile: impl AsRef<std::path::Path>) -> AccountRegistry {
    let profile = profile.as_ref();
    AccountRegistry::new(profile)
        .with_discovery_env(empty_discovery_env())
        .with_host_home(profile.join("fixture-host"))
}

pub(super) fn isolated_account(reg: &AccountRegistry) -> (String, PathBuf) {
    let id = reg
        .add_omp(AddOmpRequest {
            label: "fixture".into(),
            mode: OmpAddMode::Isolated,
        })
        .account
        .unwrap()
        .id;
    let dir = reg.user_data().join("accounts/omp").join(&id);
    assert!(dir.is_dir());
    (id, dir)
}

const ULTRA_MARKER: &str = "google-ai-ultra-reconsent.json";
const ULTRA_PENDING: &str = "accounts/omp/.google-ai-ultra-reconsent.json";

#[tokio::test]
async fn ultra_reconsent_crosses_one_isolated_profile_without_a_login_hint() {
    let root = tempfile::tempdir().unwrap();
    let reg = Arc::new(isolated_registry(root.path()));
    let (id, dir) = isolated_account(&reg);
    fs::write(
        dir.join(ULTRA_MARKER),
        br#"{"email":"first@example.invalid"}"#,
    )
    .unwrap();
    assert!(reg.remove_after_release(id).await.ok);
    assert!(!dir.exists());
    let pending = root.path().join(ULTRA_PENDING);
    assert_eq!(fs::read(&pending).unwrap(), b"{}");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&pending).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    let reg = isolated_registry(root.path());
    assert!(
        reg.add_omp(AddOmpRequest {
            label: "Host".into(),
            mode: OmpAddMode::ExistingHost,
        })
        .ok
    );
    let (id, next) = isolated_account(&reg);
    // Stock reads any object as consent and sets login_hint only for a nonempty email.
    let seeded: serde_json::Value =
        serde_json::from_slice(&fs::read(next.join(ULTRA_MARKER)).unwrap()).unwrap();
    assert_eq!(seeded, json!({}));
    assert!(!pending.exists());
    // Closing before a fresh failure cannot renew the same request.
    assert!(reg.remove(&id).ok);
    assert!(!isolated_account(&reg).1.join(ULTRA_MARKER).exists());
}

#[test]
fn ultra_reconsent_sanitizes_a_pending_email_and_accepts_a_new_stock_failure() {
    let root = tempfile::tempdir().unwrap();
    let reg = isolated_registry(root.path());
    let pending = root.path().join(ULTRA_PENDING);
    fs::create_dir_all(pending.parent().unwrap()).unwrap();
    fs::write(&pending, br#"{"email":"old@example.invalid"}"#).unwrap();
    let (id, dir) = isolated_account(&reg);
    let marker = dir.join(ULTRA_MARKER);
    assert_eq!(fs::read(&marker).unwrap(), b"{}\n");
    assert!(!pending.exists());

    // Stock overwrites even an anonymous request with compact JSON on a new failure.
    fs::write(marker, b"{}").unwrap();
    assert!(reg.remove(&id).ok);
    assert_eq!(fs::read(pending).unwrap(), b"{}");
}

#[test]
fn ultra_reconsent_waits_for_the_last_profile_user_before_deferred_cleanup() {
    let root = tempfile::tempdir().unwrap();
    let reg = isolated_registry(root.path());
    let (id, dir) = isolated_account(&reg);
    let reader = reg.use_profile(&id).unwrap();
    let result = reg.remove_with(&id, None, |_| panic!("busy profile"), |_| {});
    assert!(!result.ok);
    fs::write(dir.join(ULTRA_MARKER), b"{}").unwrap();
    drop(reader);
    assert_eq!(reg.sweep_pending_cleanups(), 1);
    assert!(isolated_account(&reg).1.join(ULTRA_MARKER).is_file());
}

#[test]
fn ultra_reconsent_rejects_invalid_or_expired_files_in_both_locations() {
    let root = tempfile::tempdir().unwrap();
    let reg = isolated_registry(root.path());
    let pending = root.path().join(ULTRA_PENDING);
    let oversized = format!("{{}}{}", " ".repeat(8192));
    for body in [
        "broken",
        "[]",
        r#"{"email":42}"#,
        r#"{"email":null}"#,
        r#"{"other":true}"#,
        &oversized,
        "{}",
    ] {
        let write = |path: &Path| {
            fs::write(path, body).unwrap();
            if body == "{}" {
                fs::File::options()
                    .write(true)
                    .open(path)
                    .unwrap()
                    .set_modified(std::time::SystemTime::now() - Duration::from_secs(1801))
                    .unwrap();
            }
        };
        let (id, dir) = isolated_account(&reg);
        write(&dir.join(ULTRA_MARKER));
        assert!(reg.remove(&id).ok);
        assert!(!pending.exists());
        write(&pending);
        assert!(!isolated_account(&reg).1.join(ULTRA_MARKER).exists());
        assert!(!pending.exists());
    }
}

#[test]
#[cfg(unix)]
fn ultra_reconsent_never_follows_marker_symlinks() {
    let root = tempfile::tempdir().unwrap();
    let reg = isolated_registry(root.path());
    let (id, dir) = isolated_account(&reg);
    let target = root.path().join("unrelated");
    let pending = root.path().join(ULTRA_PENDING);
    fs::write(&target, b"{}").unwrap();
    std::os::unix::fs::symlink(&target, dir.join(ULTRA_MARKER)).unwrap();
    assert!(reg.remove(&id).ok);
    assert!(!pending.exists());
    std::os::unix::fs::symlink(&target, &pending).unwrap();
    assert!(!isolated_account(&reg).1.join(ULTRA_MARKER).exists());
    assert!(!pending.is_symlink());
    assert_eq!(fs::read(target).unwrap(), b"{}");
}

#[test]
fn ultra_reconsent_only_survives_removal_without_credentials() {
    for provider in [Some("google-ai-ultra"), Some("anthropic"), None] {
        let root = tempfile::tempdir().unwrap();
        let reg = isolated_registry(root.path());
        let (id, dir) = isolated_account(&reg);
        let db = rusqlite::Connection::open(dir.join("agent.db")).unwrap();
        db.execute_batch("CREATE TABLE auth_credentials(provider TEXT, disabled_cause TEXT);")
            .unwrap();
        if let Some(provider) = provider {
            db.execute("INSERT INTO auth_credentials VALUES (?1,NULL)", [provider])
                .unwrap();
        }
        drop(db);
        fs::write(dir.join(ULTRA_MARKER), b"{}").unwrap();
        let pending = root.path().join(ULTRA_PENDING);
        if provider == Some("google-ai-ultra") {
            fs::write(&pending, b"{}").unwrap();
            reg.list().unwrap();
            assert!(!pending.exists());
            fs::write(&pending, b"{}").unwrap();
        }
        assert!(reg.remove(&id).ok);
        assert_eq!(pending.exists(), provider.is_none());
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

    let reg = isolated_registry(profile.path())
        .with_discovery_env(env)
        .with_host_home(host_home.path());

    // Fresh install MUST return 0 accounts and NOT write accounts.json.
    let initial = reg.list().unwrap();
    assert!(initial.accounts.is_empty());
    assert_eq!(initial.revision, 0);
    assert!(!reg.accounts_file().exists());

    // Passive probe detects installed CLIs + host login presence + OMP...
    let probe = reg.probe_host(true, 1500).await;
    assert_eq!(probe.omp_version, None);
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
    assert!(!host_home.path().join(".omp").exists());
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
        r#"{"claudeAiOauth":{"accessToken":"host-claude-token"}}"#,
    )
    .unwrap();
    fs::create_dir_all(host_home.path().join(".codex")).unwrap();
    fs::write(
        host_home.path().join(".codex").join("auth.json"),
        r#"{"access_token":"host-codex"}"#,
    )
    .unwrap();
    fs::create_dir_all(host_home.path().join(".gemini/antigravity-cli")).unwrap();
    fs::write(
        host_home
            .path()
            .join(".gemini/antigravity-cli/antigravity-oauth-token"),
        r#"{"token":{"access_token":"fixture","refresh_token":"fixture-refresh"}}"#,
    )
    .unwrap();

    fake_signed_in_clis(bin_dir.path());
    let mut env = empty_discovery_env();
    env.path_dirs.push(bin_dir.path().to_path_buf());

    let reg = Arc::new(
        isolated_registry(profile.path())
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
    let sol = codex_acct
        .cached_models
        .iter()
        .find(|m| m.id == "gpt-6.2-sol")
        .unwrap();
    assert_eq!(sol.speed_modes, [crate::agent::speed::SpeedMode::Fast]);
    fs::write(PathBuf::from(codex_home).join("models_cache.json"), r#"{"models":[{"slug":"gpt-6.2-sol","display_name":"Sol","visibility":"list","service_tiers":[{"id":"priority"},{"id":"ultrafast"}]}]}"#).unwrap();
    let refreshed = reg
        .list()
        .unwrap()
        .accounts
        .into_iter()
        .find(|account| account.id == codex_acct.id)
        .unwrap();
    assert_eq!(
        refreshed.cached_models[0].speed_modes,
        [
            crate::agent::speed::SpeedMode::Fast,
            crate::agent::speed::SpeedMode::Ultrafast
        ]
    );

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

    // The subprocess and its git resolve conventional host paths independently of the provider profile.
    fs::create_dir_all(host_home.path().join(".ssh")).unwrap();
    fs::create_dir_all(host_home.path().join(".config/gh")).unwrap();
    fs::write(
        host_home.path().join(".gitconfig"),
        "[momo]\n  profile = host-fixture\n",
    )
    .unwrap();
    #[cfg(windows)]
    let script = r#"@echo off
if not exist "%USERPROFILE%\.ssh" exit /b 1
if not exist "%HOME%\.config\gh" exit /b 1
if not "%SSH_AUTH_SOCK%"=="fixture-agent" exit /b 1
git config --global --get momo.profile
"#;
    #[cfg(not(windows))]
    let script = r#"#!/bin/sh
set -e
test -d ~/.ssh && test -d ~/.config/gh || exit 1
test "$SSH_AUTH_SOCK" = fixture-agent
exec git config --global --get momo.profile
"#;
    let cmd_spec = crate::agent::backends::detect::CliCommandSpec::new(
        create_fake_cli_bin(bin_dir.path(), "host-tools", script),
        vec![],
        cfg!(windows),
    );
    for (kind, first_id, key) in [
        (
            ProviderCliKind::Antigravity,
            agy_acct.id,
            "ANTIGRAVITY_GEMINI_DIR",
        ),
        (ProviderCliKind::Codex, codex_acct.id, "CODEX_HOME"),
        (ProviderCliKind::ClaudeCode, acct_a.id, "CLAUDE_CONFIG_DIR"),
    ] {
        let second = reg
            .add_cli_start(AddCliStartRequest {
                backend: BackendId::ProviderCli(kind),
                label: "Separate account".into(),
                mode: CliAddMode::ImportHost,
            })
            .await
            .account
            .unwrap();
        let first = reg.resolve_session(&first_id).unwrap().isolated_env;
        let second = reg.resolve_session(&second.id).unwrap().isolated_env;
        assert_ne!(first[key], second[key]);
        let expected_keys = if kind == ProviderCliKind::Antigravity {
            vec!["AGY_CLI_FORCE_FILE_TOKEN_STORAGE", key]
        } else {
            vec![key]
        };
        for profile in [&first, &second] {
            assert_eq!(
                profile.keys().map(String::as_str).collect::<Vec<_>>(),
                expected_keys
            );
            let host = host_home.path().to_string_lossy().into_owned();
            let mut env = BTreeMap::from([
                ("HOME".into(), host.clone()),
                ("USERPROFILE".into(), host),
                ("SSH_AUTH_SOCK".into(), "fixture-agent".into()),
            ]);
            env.extend(profile.clone());
            let mut cmd = crate::agent::backends::detect::build_tokio_command(
                &cmd_spec,
                Some(host_home.path()),
                &env,
                &[],
            );
            let probe = cmd
                .env_remove("GIT_CONFIG_GLOBAL")
                .env_remove("XDG_CONFIG_HOME")
                .output()
                .await
                .unwrap();
            assert!(probe.status.success(), "{kind:?} host tool lookup failed");
            assert_eq!(
                String::from_utf8_lossy(&probe.stdout).trim(),
                "host-fixture"
            );
        }
    }
    assert_eq!(
        iso_omp
            .isolated_env
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        [
            "OMP_AGENT_DIR",
            "OMP_PROFILE",
            "PI_CODING_AGENT_DIR",
            "PI_CONFIG_DIR",
            "PI_PROFILE"
        ]
    );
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
    let reg = Arc::new(isolated_registry(profile.path()).with_discovery_env(env));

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

    // Cancel waits for child exit/reap, removes `.reauth-login`, and cleans up the unverified account cleanly.
    let cancelled = reg.add_cli_cancel(&login_id).await;
    assert!(cancelled.ok);
    assert!(!reg.add_cli_cancel(&login_id).await.ok);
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
fn windows_antigravity_profiles_use_absolute_paths_without_mixed_separators() {
    use super::store::{agy_env, windows_agy_path};
    for path in [
        "",
        ".gemini",
        "x:relative",
        "/.gemini",
        r"\root",
        r"1:\bad",
        r"D:\C:\bad",
        r"C:\a\..\b",
        r"\\server",
    ] {
        assert!(windows_agy_path(path).is_none(), "{path}");
    }
    for (input, expected) in [
        (
            r"D:/Users/한 글\accounts//agy\.gemini",
            r"D:\Users\한 글\accounts\agy\.gemini",
        ),
        (r"\\server/share\a/.gemini", r"\\server\share\a\.gemini"),
        (r"\\?\C:\momo\agy\.gemini", r"\\?\C:\momo\agy\.gemini"),
    ] {
        assert_eq!(windows_agy_path(input).as_deref(), Some(expected));
    }
    for dir in ["", "relative", ".."] {
        assert!(agy_env(Path::new(dir)).is_err());
    }
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("한 글");
    let env = agy_env(&root).unwrap();
    assert_eq!(env["AGY_CLI_FORCE_FILE_TOKEN_STORAGE"], "true");
    let mut spec = crate::agent::backends::detect::CliCommandSpec::new(
        "agy".into(),
        vec!["acp".into()],
        cfg!(windows),
    );
    crate::agent::backends::antigravity::pin_acp_profile(&mut spec, &env);
    assert_eq!(spec.args[2], env["ANTIGRAVITY_GEMINI_DIR"]);
    assert_eq!(Path::new(&spec.args[2]), root.join(".gemini"));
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
    let reg = isolated_registry(profile.path());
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
    let reg = Arc::new(isolated_registry(profile.path()));

    let adapter = DirectApiAdapter::new(DirectApiProvider::Anthropic, Arc::new(NoopToolExecutor));
    // With 0 registered accounts in the shared profile, detect_installed MUST be Unauthenticated.
    let _guard = crate::TEST_LOCK.lock().await;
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
fn orchestration_role_speed_is_kept_only_where_the_model_offers_it() {
    let profile = tempfile::tempdir().unwrap();
    let reg = AccountRegistry::new(profile.path());
    let acct = reg
        .add_api(AddApiRequest {
            backend: BackendId::DirectApi(DirectApiProvider::Anthropic),
            label: "Speed".into(),
            api_key: "sk-ant-orch-speed-123456".into(),
            custom_base_url: None,
        })
        .account
        .unwrap();
    let role = |model: &str| AccountModelRef {
        account_id: acct.id.clone(),
        model_id: model.into(),
        sub_provider: None,
        speed: crate::agent::SpeedMode::Fast,
        effort: None,
    };
    let saved = reg.orchestration_update(OrchestrationConfig {
        default_coordinator: Some(role("claude-opus-5")),
        worker: Some(role("claude-sonnet-4-6")),
        fallback: FallbackConfig {
            default_chain: vec![role("claude-sonnet-4-6")],
            ..FallbackConfig::default()
        },
        ..OrchestrationConfig::default()
    });
    assert!(saved.ok, "{:?}", saved.error);
    let config = reg.orchestration_get().unwrap().config;
    assert_eq!(
        config.default_coordinator.unwrap().speed,
        crate::agent::SpeedMode::Fast
    );
    assert!(config.worker.unwrap().speed.is_standard());
    assert!(config.fallback.default_chain[0].speed.is_standard());
}

/// A Worker/Review role keeps its reasoning effort (`effort`, camelCase on the wire like the TS `AccountModelRef`)
/// while its model offers it, also on an id saved before the catalog collapsed effort rows; one it lacks is dropped.
#[test]
fn orchestration_role_effort_is_kept_only_where_the_model_offers_it() {
    let profile = tempfile::tempdir().unwrap();
    fs::create_dir_all(profile.path().join("accounts/antigravity/fixture")).unwrap();
    let reg = AccountRegistry::new(profile.path());
    fs::write(
        reg.accounts_file(),
        json!({"version": 2, "revision": 0, "accounts": [{
            "id": "agy", "kind": "provider_cli",
            "backend": {"kind": "provider_cli", "provider": "antigravity"},
            "label": "Antigravity", "enabled": true,
            "storageSpec": {"kind": "managed_cli_home", "isolated": true, "relative_dir": "antigravity/fixture",
                "env_var": "ANTIGRAVITY_GEMINI_DIR", "secret_ref": "antigravity"},
            "status": {"state": "ready"}, "createdAtMs": 1, "updatedAtMs": 1,
            "cachedModels": [{"id": "gemini-4-neon", "name": "Gemini 4 Neon", "provider": "google",
                "reasoning": true, "reasoningEfforts": ["low", "medium", "high", "xhigh"]}],
        }]})
        .to_string(),
    )
    .unwrap();
    let role = |model: &str, effort: Option<&str>| AccountModelRef {
        account_id: "agy".into(),
        model_id: model.into(),
        sub_provider: None,
        speed: Default::default(),
        effort: effort.map(str::to_owned),
    };
    let saved = reg.orchestration_update(OrchestrationConfig {
        worker: Some(role("gemini-4-neon", Some("xhigh"))),
        review: Some(role("gemini-4-neon-high", Some("low"))),
        fast_helper: Some(role("gemini-4-neon", Some("ultra"))),
        default_coordinator: Some(role("gemini-4-neon", None)),
        ..OrchestrationConfig::default()
    });
    assert!(saved.ok, "{:?}", saved.error);
    let config = reg.orchestration_get().unwrap().config;
    assert_eq!(
        config.worker.as_ref().unwrap().effort.as_deref(),
        Some("xhigh")
    );
    assert_eq!(
        config.review.as_ref().unwrap().effort.as_deref(),
        Some("low")
    );
    assert_eq!(config.fast_helper.as_ref().unwrap().effort, None);
    let wire = serde_json::to_value(&config).unwrap();
    assert_eq!(wire["worker"]["effort"], "xhigh");
    assert!(wire["defaultCoordinator"].get("effort").is_none());
    let read: AccountModelRef = serde_json::from_value(
        json!({"accountId": "agy", "modelId": "gemini-4-neon", "effort": "high"}),
    )
    .unwrap();
    assert_eq!(read.effort.as_deref(), Some("high"));
    let mut changed = config;
    changed.review = Some(role("gemini-4-neon", Some("auto")));
    assert!(reg.orchestration_update(changed.clone()).ok);
    assert_eq!(
        AccountRegistry::new(profile.path())
            .orchestration_get()
            .unwrap()
            .config
            .review
            .unwrap()
            .effort
            .as_deref(),
        Some("auto")
    );
    changed.review = Some(role("model-with-no-levels", Some("auto")));
    let saved = reg.orchestration_update(changed);
    assert!(saved.ok, "{:?}", saved.error);
    assert_eq!(saved.config.unwrap().review.unwrap().effort, None);
}

#[test]
fn orchestration_uses_the_efforts_from_the_managed_codex_catalog() {
    let profile = tempfile::tempdir().unwrap();
    let home = profile.path().join("accounts/codex/fixture");
    fs::create_dir_all(&home).unwrap();
    fs::write(home.join("models_cache.json"), json!({"models": [{
        "slug": "new-model", "display_name": "New model", "visibility": "list",
        "supported_reasoning_levels": [{"effort":"minimal"}, {"effort":"xhigh"}, {"effort":"max"}, "ultra"]
    }]}).to_string()).unwrap();
    let models = super::models::codex_cache_models(profile.path(), &home).unwrap();
    assert_eq!(
        models[0].reasoning_efforts,
        ["minimal", "xhigh", "max", "ultra"]
    );
    assert!(super::models::supports_auto(&models[0].reasoning_efforts));
    assert!(!super::models::supports_auto(&[
        "off", "high", "auto", "high"
    ]));
}

#[test]
fn orchestration_fixed_omp_role_keeps_off_and_drops_stale_auto() {
    let profile = tempfile::tempdir().unwrap();
    let reg = isolated_registry(profile.path());
    let account = reg
        .add_omp(AddOmpRequest {
            label: "OMP".into(),
            mode: OmpAddMode::Isolated,
        })
        .account
        .unwrap();
    let model = serde_json::from_value(json!({
        "id": "fixed", "name": "Fixed", "provider": "openai", "reasoningEfforts": ["low"]
    }))
    .unwrap();
    reg.sync_omp_models_for_account(Some(&account.id), vec![model])
        .unwrap();
    let config = |effort: &str| OrchestrationConfig {
        worker: Some(AccountModelRef {
            account_id: account.id.clone(),
            model_id: "fixed".into(),
            sub_provider: Some("openai".into()),
            speed: Default::default(),
            effort: Some(effort.into()),
        }),
        ..Default::default()
    };
    assert!(reg.orchestration_update(config("off")).ok);
    assert_eq!(
        reg.orchestration_get()
            .unwrap()
            .config
            .worker
            .unwrap()
            .effort
            .as_deref(),
        Some("off")
    );
    let mut stale = config("auto");
    let fixed = stale.worker.clone().unwrap();
    let mut adjustable = fixed.clone();
    adjustable.sub_provider = Some("other".into());
    let mut retired = fixed.clone();
    retired.model_id = "retired".into();
    stale
        .role_alternates
        .insert("worker".into(), vec![adjustable, retired.clone()]);
    stale.fallback.default_chain.push(retired);
    stale
        .fallback
        .role_chains
        .insert("review".into(), vec![fixed]);
    let saved = reg.orchestration_update(stale.clone());
    assert!(saved.ok, "{:?}", saved.error);
    assert_eq!(saved.config.unwrap().worker.unwrap().effort, None);

    // Simulate a catalog change after a previous version persisted Auto.
    reg.sync_omp_models_for_account(Some(&account.id), vec![
        serde_json::from_value(json!({"id":"fixed","name":"Fixed","provider":"openai","reasoningEfforts":["low"]})).unwrap(),
        serde_json::from_value(json!({"id":"fixed","name":"Adjustable","provider":"other","reasoningEfforts":["minimal","max"]})).unwrap()
    ]).unwrap();
    let legacy = json!({"version":1, "revision":7, "config":stale}).to_string();
    fs::write(reg.orchestration_file(), &legacy).unwrap();
    let reopened = isolated_registry(profile.path());
    let loaded = reopened.orchestration_get().unwrap();
    assert_eq!(loaded.revision, 7);
    assert_eq!(
        fs::read_to_string(reg.orchestration_file()).unwrap(),
        legacy
    );
    assert_eq!(loaded.config.worker.unwrap().effort, None);
    let pool = &loaded.config.role_alternates["worker"];
    assert_eq!(pool[0].effort.as_deref(), Some("auto"));
    assert_eq!(pool[1].effort, None);
    assert_eq!(loaded.config.fallback.default_chain[0].effort, None);
    assert_eq!(loaded.config.fallback.role_chains["review"][0].effort, None);

    stale.fallback.enabled = true;
    let saved = reopened.orchestration_update_checked(stale, Some(7));
    assert!(saved.ok, "{:?}", saved.error);
    let persisted = AccountRegistry::load_orchestration_readonly(profile.path());
    assert!(persisted.fallback.enabled);
    assert_eq!(persisted.worker.unwrap().effort, None);
    assert_eq!(persisted.role_alternates["worker"], *pool);
    assert_eq!(persisted.fallback.default_chain[0].effort, None);
    assert_eq!(persisted.fallback.role_chains["review"][0].effort, None);
}

/// Claude Code 2.1.336's copy of the account's server catalog (`cache/model-catalog/<org>-<hash>-cc.json`), in its
/// real shape: the four newest models and four older ones, each with its versioned `name` and family `short_name`.
fn claude_catalog_copy(fetched_at: u64) -> serde_json::Value {
    let model = |id: &str, name: &str, short: &str, section: &str| {
        json!({"id": id, "name": name, "short_name": short, "description": "For complex work", "section": section,
            "capabilities": {"web_search": true},
            "thinking": {"type": "effort", "effort_options": [{"id": "low", "name": "Low"}]},
            "runtime": {"max_input_tokens": 1_000_000, "effort_levels": ["low", "medium", "high", "xhigh", "max"],
                "family": short.to_lowercase()}})
    };
    let mut opus = model("claude-opus-5-5", "Opus 5.5", "Opus", "main");
    opus["fast_mode"] = json!({"type": "toggle", "options": [{"id": "fast"}, {"id": "off"}]});
    opus["min_claude_code_version"] = json!("2.1.280");
    let mut newer = model("claude-opus-9", "Opus 9", "Opus", "main");
    newer["min_claude_code_version"] = json!("9.0.0");
    json!({"version": 2, "fetchedAt": fetched_at, "staleAt": fetched_at + 3_600_000, "catalog": {
        "surface": "cc", "state": {}, "config": {"id": "cc", "models": [
            opus,
            model("claude-fable-5-2", "Fable 5.2", "Fable", "main"),
            model("claude-sonnet-5-5", "Sonnet 5.5", "Sonnet", "main"),
            model("claude-haiku-5-5", "Haiku 5.5", "Haiku", "main"),
            model("claude-fable-5-1", "Fable 5.1", "Fable", "overflow"),
            model("claude-haiku-4-5-20251001", "Haiku 4.5", "Haiku", "overflow"),
            model("claude-sonnet-5", "Sonnet 5", "Sonnet", "overflow"),
            model("claude-opus-5", "Opus 5", "Opus", "overflow"),
            newer,
        ],
        "provider_alias_targets": {"opus": {"default": "claude-opus-5-5"},
            "sonnet": {"default": "claude-sonnet-5-5"}}}}})
}

/// A refresh completes Claude Code's catalog from the account's newest catalog copy only when Claude Code answered
/// from its built-in list. Its server catalog is the account's list as it is now: a model the copy still lists but the
/// server left out (here Opus 4.1) never comes back, and a model the newest copy hides or dropped never comes back
/// from an older copy either.
#[cfg(unix)]
#[tokio::test]
async fn a_claude_refresh_completes_only_a_builtin_list_from_the_newest_copy() {
    let profile = tempfile::tempdir().unwrap();
    let bin = tempfile::tempdir().unwrap();
    let mut env = empty_discovery_env();
    env.path_dirs.push(bin.path().into());
    let registry = Arc::new(isolated_registry(profile.path()).with_discovery_env(env));
    let dir = profile.path().join("accounts/claude_code/fixture");
    fs::create_dir_all(dir.join("cache/model-catalog")).unwrap();
    // The newest copy lists Opus 4.1 and hides Sonnet 4; an older one still lists the model the newest dropped.
    let mut copy = claude_catalog_copy(1_796_310_639_609);
    let models = copy["catalog"]["config"]["models"].as_array_mut().unwrap();
    models.push(json!({"id": "claude-opus-4-1", "name": "Opus 4.1", "section": "overflow"}));
    models.push(json!({"id": "claude-sonnet-4", "name": "Sonnet 4", "hidden": true}));
    fs::write(
        dir.join("cache/model-catalog/org-new-cc.json"),
        copy.to_string(),
    )
    .unwrap();
    fs::write(
        dir.join("cache/model-catalog/org-old-cc.json"),
        json!({"fetchedAt": 1, "catalog": {"config": {"models": [
            {"id": "claude-sonnet-4", "name": "Sonnet 4"}, {"id": "claude-opus-3", "name": "Opus 3"}]}}})
        .to_string(),
    )
    .unwrap();
    let answer = bin.path().join("answer.json");
    create_fake_cli_bin(
        bin.path(),
        "claude",
        &format!(
            "#!/bin/sh\nif [ \"$1\" = --version ]; then echo 2.1.336; exit 0; fi\nread -r req && cat '{}'\n",
            answer.display()
        ),
    );
    let respond = |models: serde_json::Value| {
        fs::write(
            &answer,
            json!({"type": "control_response", "response": {"request_id": "catalog",
                "response": {"models": models}}})
            .to_string()
                + "\n",
        )
        .unwrap();
    };
    fs::write(
        registry.accounts_file(),
        json!({"version": 2, "revision": 0, "accounts": [{
            "id": "claude", "kind": "provider_cli",
            "backend": {"kind": "provider_cli", "provider": "claude_code"},
            "label": "Claude Code", "enabled": true,
            "storageSpec": {"kind": "managed_cli_home", "isolated": true, "relative_dir": "claude_code/fixture",
                "env_var": "CLAUDE_CONFIG_DIR", "secret_ref": "claude_code"},
            "status": {"state": "ready"}, "createdAtMs": 1, "updatedAtMs": 1,
            "cachedModels": [{"id": "claude-opus-5-5", "name": "Opus 5.5", "provider": "anthropic"}]}]})
        .to_string(),
    )
    .unwrap();
    let refresh = || async {
        let mut rx = registry.start_catalog("claude".into(), true);
        let result = rx.wait_for(Option::is_some).await.unwrap().clone().unwrap();
        assert_eq!(result, Ok(()));
        registry
            .get_account("claude")
            .unwrap()
            .cached_models
            .into_iter()
            .map(|m| m.name)
            .collect::<Vec<_>>()
    };
    let row = |value: &str, resolved: &str, name: &str| {
        json!({"value": value, "resolvedModel": resolved, "displayName": name,
            "description": format!("{name} · For complex work")})
    };
    // The server catalog: versioned names, Opus 4.1 retired.
    respond(json!([
        row("default", "claude-opus-5-5", "Default (recommended)"),
        row("opus", "claude-opus-5-5", "Opus 5.5"),
        row("fable", "claude-fable-5-2", "Fable 5.2"),
        row("claude-opus-5", "claude-opus-5", "Opus 5"),
    ]));
    assert_eq!(refresh().await, ["Opus 5.5", "Fable 5.2", "Opus 5"]);
    // The built-in list: family names alone, completed from the newest copy only.
    respond(json!([
        {"value": "default", "resolvedModel": "claude-opus-5-5", "displayName": "Default (recommended)",
         "description": "Use the default model (currently Opus 5.5) · $4/$20 per Mtok"},
        {"value": "opus", "resolvedModel": "claude-opus-5-5", "displayName": "Opus",
         "description": "Opus 5.5 · Best for everyday, complex tasks"},
        {"value": "claude-fable-5-2[1m]", "resolvedModel": "claude-fable-5-2", "displayName": "Fable",
         "description": "Fable 5.2 · Most capable"},
        {"value": "sonnet", "resolvedModel": "claude-sonnet-5-5", "displayName": "Sonnet",
         "description": "Sonnet 5.5 · Efficient"},
        {"value": "haiku", "resolvedModel": "claude-haiku-5-5", "displayName": "Haiku",
         "description": "Haiku 5.5 · Fastest"},
    ]));
    assert_eq!(
        refresh().await,
        [
            "Opus 5.5",
            "Fable 5.2",
            "Sonnet 5.5",
            "Haiku 5.5",
            "Fable 5.1",
            "Haiku 4.5",
            "Sonnet 5",
            "Opus 5",
            "Opus 4.1"
        ]
    );
    // A newest copy that adds nothing still decides: the older copy's models stay out.
    fs::write(
        dir.join("cache/model-catalog/org-new-cc.json"),
        json!({"fetchedAt": 1_796_400_000_000_u64, "catalog": {"config": {"models": [
            {"id": "claude-opus-5-5", "name": "Opus 5.5"}]}}})
        .to_string(),
    )
    .unwrap();
    assert_eq!(
        refresh().await,
        ["Opus 5.5", "Fable 5.2", "Sonnet 5.5", "Haiku 5.5"]
    );
}

fn write_claude_catalog_copy(dir: &Path) {
    fs::write(
        dir.join("cache/model-catalog/org-hash-cc.json"),
        claude_catalog_copy(1_796_310_639_609).to_string(),
    )
    .unwrap();
}

fn write_stored_claude_catalog(
    reg: &AccountRegistry,
    models: serde_json::Value,
    cli_version: Option<&str>,
    refreshed_at: Option<u64>,
) {
    let mut account = json!({
        "id": "claude", "kind": "provider_cli",
        "backend": {"kind": "provider_cli", "provider": "claude_code"},
        "label": "Claude Code", "enabled": true,
        "storageSpec": {"kind": "managed_cli_home", "isolated": true, "relative_dir": "claude_code/fixture",
            "env_var": "CLAUDE_CONFIG_DIR"},
        "status": {"state": "ready"}, "createdAtMs": 1, "updatedAtMs": 1, "modelsSource": "live",
    });
    if let Some(time) = refreshed_at {
        account["modelsRefreshedAt"] = json!(time);
    }
    if let Some(version) = cli_version {
        account["modelsCliVersion"] = json!(version);
    }
    account["cachedModels"] = models;
    fs::write(
        reg.accounts_file(),
        json!({"version": 2, "revision": 0, "accounts": [account]}).to_string(),
    )
    .unwrap();
}

/// A live stamp records the CLI response, not the age of Claude Code's server catalog. On Windows
/// 2.1.355 kept returning Opus 5.5 from a copy that had expired more than a day earlier.
#[tokio::test]
async fn claude_rechecks_an_expired_or_replaced_copy_before_the_registry_ttl() {
    let profile = tempfile::tempdir().unwrap();
    let bin = tempfile::tempdir().unwrap();
    let mut env = empty_discovery_env();
    env.path_dirs.push(bin.path().into());
    let reg = Arc::new(isolated_registry(profile.path()).with_discovery_env(env));
    let home = profile.path().join("accounts/claude_code/fixture");
    let dir = home.join("cache/model-catalog");
    fs::create_dir_all(&dir).unwrap();
    let refreshed = crate::agent::journal::now_unix_ms() - 5_000;
    let old = "claude-opus-5-5";
    let new = "claude-opus-5-6";
    write_stored_claude_catalog(
        &reg,
        json!([{"id":old,"name":"Opus 5.5","provider":"anthropic","aliases":["opus"]}]),
        Some("2.1.355"),
        Some(refreshed),
    );
    let copy = |id: &str, fetched, stale| {
        json!({
            "fetchedAt":fetched,"staleAt":stale,"catalog":{"config":{
                "models":[{"id":id,"name":"Opus"}],
                "provider_alias_targets":{"opus":{"default":id}}
            }}
        })
        .to_string()
    };
    let reply = |id: &str, name: &str| {
        json!({"response":{"request_id":"catalog","response":{"models":[
            {"value":"opus","resolvedModel":id,"displayName":name}
        ]}}})
        .to_string()
            + "\n"
    };
    let cache = dir.join("org-cc.json");
    let later = refreshed + 3_600_000;
    fs::write(&cache, copy(old, refreshed, later)).unwrap();
    fs::write(home.join("old.json"), reply(old, "Opus 5.5")).unwrap();
    fs::write(home.join("new.json"), reply(new, "Opus 5.6")).unwrap();
    // The first process answers from the old copy, then finishes the refresh on stdin EOF.
    // Only another initialize can confirm which rows the CLI actually offers.
    let script = if cfg!(windows) {
        r#"@echo off
if "%~1"=="--version" (echo 2.1.355& exit /b 0)
set /p req=
echo probe>>probes
if not exist next.json (type new.json& exit /b 0)
type old.json
set /p eof=
move /y next.json cache\model-catalog\org-cc.json >nul
"#
    } else {
        r#"#!/bin/sh
if [ "$1" = --version ]; then echo 2.1.355; exit 0; fi
read -r req || exit 2
echo probe >> probes
if [ ! -f next.json ]; then cat new.json; exit 0; fi
cat old.json
read -r eof
mv next.json cache/model-catalog/org-cc.json
"#
    };
    create_fake_cli_bin(bin.path(), "claude", script);
    let revalidate = || async {
        let mut job = reg.start_catalog("claude".into(), false);
        assert_eq!(*job.wait_for(Option::is_some).await.unwrap(), Some(Ok(())));
        reg.get_account("claude").unwrap()
    };
    assert_eq!(revalidate().await.cached_models[0].id, old);
    assert!(!home.join("probes").exists());
    fs::write(&cache, copy(old, refreshed - 100_000, refreshed - 1)).unwrap();
    fs::write(home.join("next.json"), copy(new, refreshed + 1, later)).unwrap();
    let updated = revalidate().await;
    assert_eq!(updated.cached_models[0].id, new);
    assert!(updated.cached_models[0].answers_to("opus"));
    let probes = || {
        fs::read_to_string(home.join("probes"))
            .unwrap()
            .lines()
            .count()
    };
    assert_eq!(probes(), 2);
    revalidate().await;
    assert_eq!(probes(), 2);
    let stamp = updated.catalog.models_refreshed_at.unwrap();
    fs::write(&cache, copy(new, stamp + 1, later)).unwrap();
    revalidate().await;
    assert_eq!(probes(), 3);
}

fn load_claude_catalog_with_copy(
    models: serde_json::Value,
    cli_version: Option<&str>,
) -> Vec<AccountModelDescriptor> {
    let profile = tempfile::tempdir().unwrap();
    let dir = profile.path().join("accounts/claude_code/fixture");
    fs::create_dir_all(dir.join("cache/model-catalog")).unwrap();
    write_claude_catalog_copy(&dir);
    let reg = AccountRegistry::new(profile.path());
    write_stored_claude_catalog(&reg, models, cli_version, None);
    reg.list().unwrap().accounts.remove(0).cached_models
}

/// A catalog v0.7.4 stored from an older Claude Code (no resolved ids, no description kept): its rows' ids are the bare
/// aliases (`opus` "Opus"). The account's catalog copy names those aliases, so the first load after the update heals
/// it to the versioned models, each alias still answering; a custom model option ("Work", no alias of the copy) beside
/// a settled catalog completes nothing.
#[test]
fn a_stored_v074_alias_id_claude_catalog_heals_from_the_copy_alias_targets() {
    let load = |stored| load_claude_catalog_with_copy(stored, Some("2.1.336"));
    let healed = load(json!([
        {"id": "opus", "name": "Opus", "provider": "anthropic"},
        {"id": "sonnet", "name": "Sonnet", "provider": "anthropic"},
    ]));
    let listed: Vec<(&str, &str)> = healed
        .iter()
        .map(|m| (m.id.as_str(), m.name.as_str()))
        .collect();
    assert_eq!(
        listed,
        [
            ("claude-opus-5-5", "Opus 5.5"),
            ("claude-sonnet-5-5", "Sonnet 5.5"),
            ("claude-fable-5-2", "Fable 5.2"),
            ("claude-haiku-5-5", "Haiku 5.5"),
            ("claude-fable-5-1", "Fable 5.1"),
            ("claude-haiku-4-5-20251001", "Haiku 4.5"),
            ("claude-sonnet-5", "Sonnet 5"),
            ("claude-opus-5", "Opus 5"),
        ]
    );
    assert!(healed[0].answers_to("opus") && healed[1].answers_to("sonnet"));
    let custom = load(json!([
        {"id": "claude-opus-5-5", "name": "Opus 5.5", "provider": "anthropic"},
        {"id": "my-custom-id", "name": "Work", "provider": "anthropic"},
    ]));
    let names: Vec<&str> = custom.iter().map(|m| m.name.as_str()).collect();
    assert_eq!(names, ["Opus 5.5", "Work"]);
}

/// One catalog copy, two catalogs v0.7.4 stored from an older Claude Code under the bare alias `opus`: named "Opus"
/// (the family of its target `claude-opus-5-5`) it heals to the versioned models; named "Work" (a custom name,
/// `ANTHROPIC_DEFAULT_OPUS_MODEL_NAME=Work`) it is left as stored and takes nothing from the copy, also next to a
/// default-named Sonnet row that does heal.
#[test]
fn a_stored_alias_row_heals_only_under_its_targets_family_name() {
    let load = |rows: &[(&str, &str)]| {
        let models = rows
            .iter()
            .map(|(id, name)| json!({"id": id, "name": name, "provider": "anthropic"}))
            .collect();
        load_claude_catalog_with_copy(models, Some("2.1.336"))
            .into_iter()
            .map(|m| (m.id, m.name))
            .collect::<Vec<_>>()
    };
    let healed = load(&[("opus", "Opus")]);
    assert_eq!(healed.len(), 8);
    assert_eq!(healed[0], ("claude-opus-5-5".into(), "Opus 5.5".into()));
    assert!(healed.iter().any(|(_, name)| name == "Fable 5.1"));
    assert_eq!(
        load(&[("opus", "Work")]),
        [("opus".to_owned(), "Work".to_owned())]
    );
    // Only Opus was renamed: Sonnet heals, the Work row keeps its alias and its name.
    let mixed = load(&[("opus", "Work"), ("sonnet", "Sonnet")]);
    assert_eq!(mixed[0], ("opus".into(), "Work".into()));
    assert_eq!(mixed[1], ("claude-sonnet-5-5".into(), "Sonnet 5.5".into()));
    assert_eq!(mixed.iter().filter(|(id, _)| id == "opus").count(), 1);
}

/// A settled catalog (versioned names) loads as stored: the catalog copy completes only a v0.7.4 built-in one, so a
/// model a server refresh left out is not brought back by the next start.
#[test]
fn a_settled_claude_catalog_loads_without_the_copy() {
    let models = load_claude_catalog_with_copy(
        json!([
            {"id": "claude-opus-5-5", "name": "Opus 5.5", "provider": "anthropic", "aliases": ["opus"]},
            {"id": "claude-sonnet-5-5", "name": "Sonnet 5.5", "provider": "anthropic"},
        ]),
        None,
    );
    let names: Vec<String> = models.into_iter().map(|m| m.name).collect();
    assert_eq!(names, ["Opus 5.5", "Sonnet 5.5"]);
}

/// The catalog Momo v0.7.4 stored on a computer whose Claude Code answered from its built-in list: four rows named
/// by family alone and no older version. After the update it loads, before any refresh, as every versioned model the
/// account's catalog copy lists, each once under its versioned name, and is written back that way; the names a chat
/// may have saved (`default`, `opus`, `claude-fable-5-2[1m]`) still find their rows.
#[test]
fn a_stored_v074_family_only_claude_catalog_loads_with_every_version() {
    let profile = tempfile::tempdir().unwrap();
    let dir = profile.path().join("accounts/claude_code/fixture");
    fs::create_dir_all(dir.join("cache/model-catalog")).unwrap();
    // An older copy and the newest, beside the CLI's failure marker; the newest is read.
    fs::write(
        dir.join("cache/model-catalog/org-old-cc.json"),
        json!({"fetchedAt": 1, "catalog": {"config": {"models": [
            {"id": "claude-opus-4-6", "name": "Opus 4.6"}]}}})
        .to_string(),
    )
    .unwrap();
    write_claude_catalog_copy(&dir);
    fs::write(
        dir.join("cache/model-catalog/org-hash-cc.headless-failed.json"),
        json!({"failedAt": 1_796_347_579_738_u64, "failures": 1}).to_string(),
    )
    .unwrap();
    let reg = AccountRegistry::new(profile.path());
    let efforts = json!(["low", "medium", "high", "xhigh", "max"]);
    let stored = |id: &str, name: &str, aliases: &[&str]| {
        json!({"id": id, "name": name, "provider": "anthropic", "reasoning": true,
            "reasoningEfforts": efforts, "aliases": aliases})
    };
    write_stored_claude_catalog(
        &reg,
        json!([
            stored("claude-opus-5-5", "Opus", &["opus", "default"]),
            stored("claude-fable-5-2", "Fable", &["claude-fable-5-2[1m]"]),
            stored("claude-sonnet-5-5", "Sonnet", &["sonnet"]),
            stored("claude-haiku-5-5", "Haiku", &["haiku"]),
        ]),
        Some("2.1.336"),
        Some(1_796_372_071_780),
    );
    let listed = reg.list().unwrap();
    let models = &listed.accounts[0].cached_models;
    let names: Vec<(&str, &str)> = models
        .iter()
        .map(|m| (m.id.as_str(), m.name.as_str()))
        .collect();
    assert_eq!(
        names,
        [
            ("claude-opus-5-5", "Opus 5.5"),
            ("claude-fable-5-2", "Fable 5.2"),
            ("claude-sonnet-5-5", "Sonnet 5.5"),
            ("claude-haiku-5-5", "Haiku 5.5"),
            ("claude-fable-5-1", "Fable 5.1"),
            ("claude-haiku-4-5-20251001", "Haiku 4.5"),
            ("claude-sonnet-5", "Sonnet 5"),
            ("claude-opus-5", "Opus 5"),
        ],
        "Opus 9 needs a newer Claude Code than 2.1.336 and the older copy is not read"
    );
    for model in models {
        assert!(
            !["Opus", "Fable", "Sonnet", "Haiku"].contains(&model.name.as_str())
                && !model.name.starts_with("Default"),
            "{} is shown without its version",
            model.id
        );
    }
    assert!(models[0].answers_to("default") && models[0].answers_to("opus"));
    assert!(models[1].answers_to("claude-fable-5-2[1m]"));
    assert_eq!(models[4].reasoning_efforts.len(), 5);
    let disk = fs::read_to_string(reg.accounts_file()).unwrap();
    assert!(
        disk.contains("\"Fable 5.1\"") && !disk.contains("\"name\":\"Opus\""),
        "the healed catalog is written back"
    );
    // Loading it again changes nothing.
    let again = AccountRegistry::new(profile.path()).list().unwrap();
    assert_eq!(&again.accounts[0].cached_models, models);
}

/// A Claude Code catalog stored while the `default` alias named Opus 5.5 "Default (recommended)" loads as the model's
/// own name, once, and is written back that way.
#[test]
fn a_stored_claude_default_alias_loads_as_its_model_name() {
    let profile = tempfile::tempdir().unwrap();
    fs::create_dir_all(profile.path().join("accounts/claude_code/fixture")).unwrap();
    let reg = AccountRegistry::new(profile.path());
    let opus = |name: &str| {
        json!({"id": "claude-opus-5-5", "name": name, "provider": "anthropic", "reasoning": true,
            "reasoningEfforts": ["low", "medium", "high", "xhigh", "max"]})
    };
    write_stored_claude_catalog(
        &reg,
        json!([
            opus("Default (recommended)"),
            opus("Opus 5.5"),
            {"id": "claude-sonnet-5-5", "name": "Sonnet 5.5", "provider": "anthropic", "reasoning": true},
        ]),
        None,
        None,
    );
    let listed = reg.list().unwrap();
    let names: Vec<(&str, &str)> = listed.accounts[0]
        .cached_models
        .iter()
        .map(|m| (m.id.as_str(), m.name.as_str()))
        .collect();
    assert_eq!(
        names,
        [
            ("claude-opus-5-5", "Opus 5.5"),
            ("claude-sonnet-5-5", "Sonnet 5.5")
        ]
    );
    assert_eq!(
        listed.accounts[0].cached_models[0].reasoning_efforts.len(),
        5
    );
    // A chat or role saved on `default` before the catalog settled still finds Opus.
    assert!(listed.accounts[0].cached_models[0].answers_to("default"));
    let disk = fs::read_to_string(reg.accounts_file()).unwrap();
    assert!(
        !disk.contains("Default (recommended)"),
        "the settled catalog is written back"
    );
}

/// A role saved on Claude Code's `default` alias keeps its effort and Fast once the catalog folded that row into the
/// model it names (`aliases`), even with that model listed after another.
#[test]
fn a_role_saved_on_the_claude_default_alias_keeps_its_effort_and_fast() {
    let profile = tempfile::tempdir().unwrap();
    fs::create_dir_all(profile.path().join("accounts/claude_code/fixture")).unwrap();
    let reg = AccountRegistry::new(profile.path());
    write_stored_claude_catalog(
        &reg,
        json!([
            {"id": "sonnet", "name": "Sonnet 5.5", "provider": "anthropic", "reasoningEfforts": ["low", "high"]},
            {"id": "opus", "name": "Opus 5.5", "provider": "anthropic", "aliases": ["default"],
                "reasoningEfforts": ["low", "high", "max"], "serviceTiers": ["fast"]},
        ]),
        None,
        None,
    );
    let saved = reg.orchestration_update(OrchestrationConfig {
        worker: Some(AccountModelRef {
            account_id: "claude".into(),
            model_id: "default".into(),
            sub_provider: None,
            speed: crate::agent::SpeedMode::Fast,
            effort: Some("max".into()),
        }),
        ..OrchestrationConfig::default()
    });
    assert!(saved.ok, "{:?}", saved.error);
    let worker = reg.orchestration_get().unwrap().config.worker.unwrap();
    assert_eq!(worker.model_id, "opus");
    assert_eq!(worker.effort.as_deref(), Some("max"));
    assert_eq!(worker.speed, crate::agent::SpeedMode::Fast);
    let listed = reg.list().unwrap();
    assert_eq!(listed.accounts[0].cached_models[1].aliases, ["default"]);
}

#[test]
fn model_placeholders_match_the_renderer() {
    let cases: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../../../src/shared/model-restore.cases.json"
    ))
    .unwrap();
    for key in ["placeholders", "concrete"] {
        for case in cases[key].as_array().unwrap() {
            let id = case.as_str().unwrap();
            assert_eq!(
                super::models::placeholder(id),
                key == "placeholders",
                "{id:?}"
            );
            assert_eq!(
                crate::agent::concrete_model(id),
                (key == "concrete").then_some(id),
                "{id:?}"
            );
        }
    }
}

#[test]
fn legacy_catalog_and_roles_recover_only_real_models_on_the_saved_account() {
    let profile = tempfile::tempdir().unwrap();
    let reg = isolated_registry(profile.path());
    let account = reg
        .add_api(AddApiRequest {
            backend: BackendId::DirectApi(DirectApiProvider::Google),
            label: "Google".into(),
            api_key: "test-google-account-key".into(),
            custom_base_url: None,
        })
        .account
        .unwrap();
    let mut doc: serde_json::Value =
        serde_json::from_slice(&fs::read(reg.accounts_file()).unwrap()).unwrap();
    let old = json!({"accountId":account.id, "modelId":"@default"});
    let config = json!({"defaultCoordinator":old, "roleAlternates":{"worker":[old]},
        "fallback":{"defaultChain":[old], "roleChains":{"worker":[old]}}});
    fs::write(
        reg.orchestration_file(),
        json!({"version":1,"revision":5,"config":config}).to_string(),
    )
    .unwrap();
    let rows = &mut doc["accounts"][0]["cachedModels"];
    *rows = json!([
        {"id":"@default","name":"기본값","provider":"google"},
        {"id":"default","name":"Default Model","provider":"google"},
        {"id":"google/@default","name":"Default","provider":"google"}
    ]);
    fs::write(reg.accounts_file(), doc.to_string()).unwrap();
    let pending = isolated_registry(profile.path());
    assert!(
        pending
            .orchestration_get()
            .unwrap()
            .config
            .default_coordinator
            .is_none()
    );
    assert!(
        pending
            .get_account(&account.id)
            .unwrap()
            .cached_models
            .is_empty()
    );
    let id = "google/gemini-4-neon";
    doc["accounts"][0]["cachedModels"]
        .as_array_mut()
        .unwrap()
        .extend([
            json!({"id":id,"name":"Default","provider":"google","aliases":["@default","default"]}),
            json!({"id":"router/default","name":"Router","provider":"google"}),
        ]);
    fs::write(reg.accounts_file(), doc.to_string()).unwrap();
    let reg = isolated_registry(profile.path());
    let readonly = AccountRegistry::load_accounts_readonly(profile.path());
    let refs = AccountRegistry::load_orchestration_readonly(profile.path());
    let loaded = reg.orchestration_get().unwrap();
    assert_eq!(refs, loaded.config);
    assert_eq!(loaded.revision, 5);
    assert!(refs.worker.is_none());
    assert_eq!(refs.default_coordinator.unwrap().model_id, id);
    assert_eq!(refs.role_alternates["worker"][0].model_id, id);
    assert_eq!(refs.fallback.default_chain[0].model_id, id);
    assert_eq!(refs.fallback.role_chains["worker"][0].model_id, id);
    let models = reg.get_account(&account.id).unwrap().cached_models;
    assert_eq!(readonly[0].cached_models, models);
    assert_eq!(models.len(), 2);
    assert_eq!(models[0].name, id);
    assert!(models[0].aliases.is_empty());
    assert_eq!(models[1].id, "router/default");
    assert!(
        reg.orchestration_update(serde_json::from_value(config).unwrap())
            .ok
    );
    for path in [reg.accounts_file(), reg.orchestration_file()] {
        assert!(!fs::read_to_string(path).unwrap().contains("@default"));
    }
    assert!(
        super::curated_models_for(BackendId::DirectApi(DirectApiProvider::OpenAiCompatible))
            .is_empty()
    );
}

#[test]
fn orchestration_repairs_only_preexisting_missing_accounts_on_read_and_save() {
    let profile = tempfile::tempdir().unwrap();
    let reg = isolated_registry(profile.path());
    let account = reg
        .add_api(AddApiRequest {
            backend: BackendId::DirectApi(DirectApiProvider::Google),
            label: "Remaining".into(),
            api_key: "test-google-account-key".into(),
            custom_base_url: None,
        })
        .account
        .unwrap();
    let valid = json!({"accountId": account.id, "modelId": "gemini-2.5-pro"});
    let missing = json!({"accountId": "acc_removed", "modelId": "old"});
    let stale = json!({
        "worker": missing,
        "fastHelper": missing,
        "roleAlternates": {"worker": [missing, valid], "design": [missing]},
        "fallback": {
            "enabled": true, "triggers": ["rate_limit"],
            "defaultChain": [missing, valid],
            "roleChains": {"custom": [valid, missing]}
        }
    });
    let raw = json!({"version": 1, "revision": 7, "config": stale}).to_string();
    fs::write(reg.orchestration_file(), &raw).unwrap();
    let reg = isolated_registry(profile.path());
    let loaded = reg.orchestration_get().unwrap();
    assert_eq!(loaded.revision, 7);
    let kept: AccountModelRef = serde_json::from_value(valid).unwrap();
    assert_eq!(loaded.config.worker.as_ref(), Some(&kept));
    assert!(loaded.config.fast_helper.is_none());
    assert!(loaded.config.role_alternates.is_empty());
    let chain = std::slice::from_ref(&kept);
    assert_eq!(loaded.config.fallback.default_chain, chain);
    assert_eq!(loaded.config.fallback.role_chains["custom"], chain);
    assert_eq!(
        AccountRegistry::load_orchestration_readonly(profile.path()),
        loaded.config
    );
    assert_eq!(fs::read_to_string(reg.orchestration_file()).unwrap(), raw);

    let mut draft: OrchestrationConfig = serde_json::from_value(stale).unwrap();
    draft.review = Some(kept.clone());
    let mut injected = draft.clone();
    injected.fallback.default_chain.push(AccountModelRef {
        account_id: "acc_injected".into(),
        ..kept.clone()
    });
    let rejected = reg.orchestration_update_checked(injected, Some(7));
    assert!(!rejected.ok && rejected.error.unwrap().contains("acc_injected"));
    let conflict = reg.orchestration_update_checked(draft.clone(), Some(6));
    assert_eq!(conflict.config.as_ref(), Some(&loaded.config));
    let saved = reg.orchestration_update_checked(draft.clone(), Some(7));
    assert!(saved.ok);
    assert_eq!(saved.revision, 8);
    let mut expected = loaded.config;
    expected.review = Some(kept);
    assert_eq!(saved.config, Some(expected));
    assert!(
        !fs::read_to_string(reg.orchestration_file())
            .unwrap()
            .contains("acc_removed")
    );
    assert!(!reg.orchestration_update_checked(draft, Some(8)).ok);
}

#[test]
fn curator_is_opt_in_and_cannot_be_requested_as_a_session_role() {
    let config: OrchestrationConfig = serde_json::from_value(json!({
        "defaultCoordinator": {"accountId":"first", "modelId":"coordinator"},
        "worker": {"accountId":"second", "modelId":"worker"},
    }))
    .unwrap();
    assert!(config.role_models("curator").next().is_none());
    assert!(
        serde_json::to_value(config)
            .unwrap()
            .get("curator")
            .is_none()
    );
    assert!(
        !OrchestrationConfig::ROLES
            .iter()
            .any(|(role, _)| *role == "curator")
    );
    assert_eq!(OrchestrationConfig::settings_roles().count(), 7);
}

#[test]
fn orchestration_crud_validates_accounts_and_remove_clears_dangling_refs() {
    let profile = tempfile::tempdir().unwrap();
    let reg = isolated_registry(profile.path());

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
            speed: Default::default(),
            effort: None,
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
                speed: Default::default(),
                effort: None,
            },
            AccountModelRef {
                account_id: a2.id.clone(),
                model_id: "gemini-2.5-pro".into(),
                sub_provider: None,
                speed: Default::default(),
                effort: None,
            },
        ],
    );
    let cfg = OrchestrationConfig {
        design: Some(role_chains["review"][0].clone()),
        image: Some(role_chains["review"][0].clone()),
        curator: Some(role_chains["review"][0].clone()),
        role_alternates: BTreeMap::from([
            ("design".into(), role_chains["review"].clone()),
            ("image".into(), vec![role_chains["review"][1].clone()]),
            ("curator".into(), vec![role_chains["review"][1].clone()]),
            ("worker".into(), vec![role_chains["review"][0].clone()]),
            ("fastHelper".into(), vec![role_chains["review"][0].clone()]),
        ]),
        rotate_on_usage_limit: true,
        rotation_strategy: crate::accounts::RotationStrategy::Quota,
        default_coordinator: Some(AccountModelRef {
            account_id: a1.id.clone(),
            model_id: "claude-sonnet-4-6".into(),
            sub_provider: None,
            speed: Default::default(),
            effort: None,
        }),
        worker: Some(AccountModelRef {
            account_id: a2.id.clone(),
            model_id: "gemini-2.5-flash".into(),
            sub_provider: None,
            speed: Default::default(),
            effort: None,
        }),
        review: Some(AccountModelRef {
            account_id: a1.id.clone(),
            model_id: "claude-opus-4-6".into(),
            sub_provider: None,
            speed: Default::default(),
            effort: None,
        }),
        fast_helper: Some(AccountModelRef {
            account_id: a2.id.clone(),
            model_id: "gemini-2.5-flash-lite".into(),
            sub_provider: None,
            speed: Default::default(),
            effort: None,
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
                    speed: Default::default(),
                    effort: None,
                },
                AccountModelRef {
                    account_id: a2.id.clone(),
                    model_id: "gemini-2.5-pro".into(),
                    sub_provider: None,
                    speed: Default::default(),
                    effort: None,
                },
            ],
            role_chains,
        },
    };

    let mut invalid = cfg.clone();
    invalid.curator.as_mut().unwrap().account_id = "acc_nonexistent".into();
    assert!(!reg.orchestration_update(invalid).ok);
    let mut invalid = cfg.clone();
    invalid
        .fallback
        .role_chains
        .insert("curator".into(), cfg.fallback.default_chain.clone());
    assert!(!reg.orchestration_update(invalid).ok);
    assert_eq!(
        cfg.role_models("curator").cloned().collect::<Vec<_>>(),
        cfg.fallback.role_chains["review"]
    );
    let updated = reg.orchestration_update(cfg.clone());
    assert!(updated.ok);
    assert_eq!(updated.revision, 1);
    assert!(reg.orchestration_file().exists());

    // Reload from disk in a brand-new registry instance to prove atomic persistence.
    let reg_reloaded = isolated_registry(profile.path());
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
    for role in ["worker", "design", "fastHelper", "image", "curator"] {
        assert!(removed.cleared_roles.contains(&role.to_owned()));
    }
    assert!(!reg_reloaded.vault().has_secret(&a1.id));

    let post = reg_reloaded.orchestration_get().unwrap();
    assert_eq!(post.revision, 2);
    assert!(
        !fs::read_to_string(reg.orchestration_file())
            .unwrap()
            .contains(&a1.id)
    );
    assert!(post.config.default_coordinator.is_none());
    assert!(post.config.review.is_none());
    assert_eq!(post.config.design.as_ref().unwrap().account_id, a2.id);
    assert_eq!(post.config.image.as_ref().unwrap().account_id, a2.id);
    assert_eq!(post.config.curator.as_ref().unwrap().account_id, a2.id);
    assert!(post.config.role_alternates.is_empty());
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
    let refresh = ipc_accounts_verify(ctx(), vec![json!({"refreshCatalogs": true})])
        .await
        .unwrap()
        .unwrap();
    assert_eq!(refresh, json!({"scheduled": 0}));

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
    assert!(cli_start["loginId"].is_string());
    match cli_start["status"].as_str() {
        // A computer without `claude` (CI's runners): a test launch never downloads one, so the sign-in stops before
        // an account is made and says why (`cli_manager::ensure_cli_available`).
        Some("error") if cli_start["account"].is_null() => assert!(cli_start["error"].is_string()),
        Some("pending" | "completed" | "error") => assert!(cli_start["account"]["id"].is_string()),
        other => panic!("unexpected add-cli-start status {other:?}"),
    }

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

#[test]
fn first_saved_accounts_and_roles_survive_nul_damage_without_reviving_removed_accounts() {
    let profile = tempfile::tempdir().unwrap();
    let reg = isolated_registry(profile.path());
    reg.ensure_initialized().unwrap();
    let account = reg
        .add_omp(AddOmpRequest {
            label: "Saved".into(),
            mode: OmpAddMode::Isolated,
        })
        .account
        .unwrap();
    let role = AccountModelRef {
        account_id: account.id.clone(),
        model_id: account.cached_models[0].id.clone(),
        sub_provider: account.cached_models[0].sub_provider.clone(),
        speed: Default::default(),
        effort: None,
    };
    assert!(
        reg.orchestration_update(OrchestrationConfig {
            default_coordinator: Some(role.clone()),
            ..Default::default()
        })
        .ok
    );
    for path in [reg.accounts_file(), reg.orchestration_file()] {
        let bytes = fs::read(&path).unwrap();
        assert_eq!(fs::read(path.with_added_extension("bak")).unwrap(), bytes);
        fs::write(path, vec![0; bytes.len()]).unwrap();
    }
    assert_eq!(
        AccountRegistry::load_accounts_readonly(profile.path())[0].id,
        account.id
    );
    assert!(
        fs::read(reg.accounts_file())
            .unwrap()
            .iter()
            .all(|b| *b == 0)
    );
    let fresh = isolated_registry(profile.path());
    assert_eq!(fresh.list().unwrap().accounts[0].id, account.id);
    assert_eq!(
        fresh
            .orchestration_get()
            .unwrap()
            .config
            .default_coordinator,
        Some(role)
    );
    assert!(fresh.remove(&account.id).ok);
    fs::write(reg.accounts_file(), [0; 128]).unwrap();
    assert!(
        isolated_registry(profile.path())
            .list()
            .unwrap()
            .accounts
            .is_empty()
    );
}

fn check_registry_recovery(bytes: &[u8], backup: bool) {
    let profile = tempfile::tempdir().unwrap();
    let reg = isolated_registry(profile.path());
    let paths = [reg.accounts_file(), reg.orchestration_file()];
    reg.ensure_initialized().unwrap();
    assert!(reg.orchestration_update(OrchestrationConfig::default()).ok);
    let mut originals = Vec::new();
    for path in &paths {
        let mut doc: serde_json::Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        doc["revision"] = json!(42);
        let valid = serde_json::to_vec_pretty(&doc).unwrap();
        if backup {
            fs::write(path.with_added_extension("bak"), &valid).unwrap();
        } else {
            fs::remove_file(path.with_added_extension("bak")).unwrap();
        }
        originals.push(valid);
        fs::write(path, bytes).unwrap();
    }
    let fresh = isolated_registry(profile.path());
    assert!(fresh.list().unwrap().accounts.is_empty());
    fresh.orchestration_get().unwrap();
    for path in &paths {
        let doc: serde_json::Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        assert_eq!(doc["revision"], if backup { 42 } else { 0 });
        {
            let prefix = format!("{}.corrupt.", path.file_name().unwrap().to_string_lossy());
            let saved = fs::read_dir(profile.path())
                .unwrap()
                .flatten()
                .find(|e| e.file_name().to_string_lossy().starts_with(&prefix))
                .unwrap();
            assert_eq!(fs::read(saved.path()).unwrap(), bytes);
        }
    }
    assert!(
        fresh
            .add_omp(AddOmpRequest {
                label: "Recovered".into(),
                mode: OmpAddMode::Isolated
            })
            .ok
    );
    assert!(
        fresh
            .orchestration_update(OrchestrationConfig::default())
            .ok
    );
    if backup {
        for (path, original) in paths.iter().zip(originals) {
            let previous: serde_json::Value =
                serde_json::from_slice(&fs::read(path.with_added_extension("bak")).unwrap())
                    .unwrap();
            assert_eq!(
                previous,
                serde_json::from_slice::<serde_json::Value>(&original).unwrap()
            );
        }
    }
}

#[test]
fn zero_length_documents_recover() {
    check_registry_recovery(b"", false);
    check_registry_recovery(b"", true);
}
#[test]
fn whitespace_documents_recover() {
    check_registry_recovery(b" \t\r\n", false);
}
#[test]
fn damaged_documents_restore_previous_revision() {
    check_registry_recovery(b"{broken", true);
}
#[test]
fn damaged_documents_preserve_original_before_reset() {
    check_registry_recovery(b"{broken", false);
}

#[tokio::test]
async fn unreadable_backups_fail_closed_without_overwriting() {
    let profile = tempfile::tempdir().unwrap();
    let reg = Arc::new(isolated_registry(profile.path()));
    let ctx = || test_ctx(profile.path().to_path_buf());

    // 1. Corrupt `accounts.json`: MUST fail closed on read AND on every write, leaving the exact
    // corrupt bytes untouched on disk (never silently treating it as `[]` and overwriting!).
    let corrupt_accounts = b"{ \"version\": 1, \"accounts\": [ CORRUPT_JSON";
    fs::write(reg.accounts_file(), corrupt_accounts).unwrap();

    fs::create_dir(reg.accounts_file().with_added_extension("bak")).unwrap();
    let list_err = reg.list().unwrap_err();
    assert!(list_err.contains("accounts.json.bak"));
    let ipc_list_err = ipc_accounts_list(ctx(), vec![]).await.unwrap_err();
    assert_eq!(ipc_list_err.code, "corrupt_accounts_store");
    let accounts_dependency = ipc_orchestration_get(ctx(), vec![]).await.unwrap_err();
    assert_eq!(accounts_dependency.code, "corrupt_accounts_store");
    assert!(accounts_dependency.message.contains("accounts.json.bak"));
    assert!(!accounts_dependency.message.contains("orchestration.json"));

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
            .contains("accounts.json.bak")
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

    let verify_res = reg.verify("acc_any").await;
    assert!(!verify_res.ok);

    let remove_res = reg.remove("acc_any");
    assert!(!remove_res.ok);

    let orch_upd_res = reg.orchestration_update(OrchestrationConfig::default());
    assert!(!orch_upd_res.ok);

    // Exact corrupt bytes MUST remain untouched on disk.
    assert_eq!(fs::read(reg.accounts_file()).unwrap(), corrupt_accounts);

    // 2. Corrupt `orchestration.json` (with valid `accounts.json`): MUST fail closed without overwriting.
    fs::remove_file(reg.accounts_file()).unwrap();
    // The first account write now requires a usable backup destination too.
    fs::remove_dir(reg.accounts_file().with_added_extension("bak")).unwrap();
    let reg2 = Arc::new(isolated_registry(profile.path()));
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
    fs::create_dir(reg2.orchestration_file().with_added_extension("bak")).unwrap();

    let reg3 = isolated_registry(profile.path());
    let orch_err = reg3.orchestration_get().unwrap_err();
    assert!(orch_err.contains("orchestration.json.bak"));
    let ipc_orch_err = ipc_orchestration_get(ctx(), vec![]).await.unwrap_err();
    assert_eq!(ipc_orch_err.code, "corrupt_orchestration_store");
    assert!(ipc_orch_err.message.contains("orchestration.json.bak"));
    assert!(!ipc_orch_err.message.contains("accounts.json"));

    let upd_orch = reg3.orchestration_update(OrchestrationConfig::default());
    assert!(!upd_orch.ok);
    let rem_acct = reg3.remove(&acct_id);
    assert!(!rem_acct.ok);

    // Exact corrupt `orchestration.json` bytes MUST remain untouched on disk, and valid account preserved!
    assert_eq!(fs::read(reg3.orchestration_file()).unwrap(), corrupt_orch);
    assert_eq!(reg3.list().unwrap().accounts.len(), 1);
    let _ = super::raw_profile_configured_flag();
}

#[test]
fn vault_master_key_is_exclusive_and_never_regenerates_corrupt_key() {
    let profile = tempfile::tempdir().unwrap();
    let vault = SecretVault::in_user_data(profile.path());

    // First store creates master.key exclusively and encrypts cleanly.
    vault.store("acct_a", "sk-first-secret-111").unwrap();
    let key_path = vault.vault_dir().join("master.key");
    let orig_key_bytes = fs::read(&key_path).unwrap();

    // Corrupting master.key MUST fail closed and NEVER regenerate/overwrite it.
    let corrupt_key = b"CORRUPT_KEY_BYTES_DO_NOT_OVERWRITE";
    fs::write(&key_path, corrupt_key).unwrap();
    assert!(vault.store("acct_b", "sk-second-secret-222").is_err());
    assert_eq!(fs::read(&key_path).unwrap(), corrupt_key);
    assert!(vault.load("acct_a").is_err());

    // Restoring original master.key recovers existing secrets intact.
    fs::write(&key_path, orig_key_bytes).unwrap();
    assert_eq!(
        vault.load("acct_a").unwrap().as_deref(),
        Some("sk-first-secret-111")
    );
}

#[test]
fn custom_base_url_rejects_query_userinfo_fragment_and_redacts_debug() {
    let profile = tempfile::tempdir().unwrap();
    let reg = isolated_registry(profile.path());

    // Query string, fragment, and embedded userinfo MUST be rejected on add_api.
    for bad_url in [
        "https://api.example.com/v1?api_key=leak",
        "https://api.example.com/v1#secret",
        "https://user:pass@api.example.com/v1",
        "http://public.example.com/v1",
    ] {
        let req = AddApiRequest {
            backend: BackendId::DirectApi(DirectApiProvider::OpenAi),
            label: "Bad URL".into(),
            api_key: "sk-canary-debug-secret-987654".into(),
            custom_base_url: Some(bad_url.to_owned()),
        };
        let dbg_req = format!("{req:?}");
        assert!(!dbg_req.contains("sk-canary-debug-secret-987654"));
        assert!(!dbg_req.contains(bad_url));

        let res = reg.add_api(req);
        assert!(!res.ok, "expected rejection for `{bad_url}`");
    }

    // Valid HTTPS URL succeeds, and Debug output redacts custom_base_url.
    let ok = reg.add_api(AddApiRequest {
        backend: BackendId::DirectApi(DirectApiProvider::Anthropic),
        label: "Good URL".into(),
        api_key: "sk-ant-valid-999888777".into(),
        custom_base_url: Some("https://proxy.example.com/v1".into()),
    });
    assert!(ok.ok);
    let acct = ok.account.unwrap();
    let dbg_acct = format!("{acct:?}");
    assert!(!dbg_acct.contains("proxy.example.com"));

    // Updating to a URL with a query string MUST be rejected.
    let bad_upd = reg.update(UpdateAccountRequest {
        id: acct.id.clone(),
        label: None,
        enabled: None,
        custom_base_url: Some(Some("https://proxy.example.com/v1?token=abc".into())),
    });
    assert!(!bad_upd.ok);

    // Provider mismatch and rogue base URL mismatch MUST fail closed on resolve_api_key_for.
    assert!(
        reg.resolve_api_key_for(
            &acct.id,
            BackendId::DirectApi(DirectApiProvider::OpenAi),
            Some("https://proxy.example.com/v1"),
        )
        .is_err()
    );
    assert!(
        reg.resolve_api_key_for(
            &acct.id,
            BackendId::DirectApi(DirectApiProvider::Anthropic),
            Some("https://attacker.example.com/v1"),
        )
        .is_err()
    );
    assert_eq!(
        reg.resolve_api_key_for(
            &acct.id,
            BackendId::DirectApi(DirectApiProvider::Anthropic),
            Some("https://proxy.example.com/v1/"),
        )
        .unwrap()
        .as_deref(),
        Some("sk-ant-valid-999888777")
    );
}

#[tokio::test]
async fn orchestration_update_rejects_malformed_payloads_without_wiping_roles() {
    let profile = tempfile::tempdir().unwrap();
    let reg = super::registry_for_dir(profile.path());
    let ctx = || test_ctx(profile.path().to_path_buf());

    let acct = reg
        .add_api(AddApiRequest {
            backend: BackendId::DirectApi(DirectApiProvider::Google),
            label: "Coord".into(),
            api_key: "AIzaSyOrchStrictParseTest12345".into(),
            custom_base_url: None,
        })
        .account
        .unwrap();

    // Seed a valid defaultCoordinator role.
    let seeded = ipc_orchestration_update(
        ctx(),
        vec![json!({
            "config": {
                "defaultCoordinator": {
                    "accountId": acct.id,
                    "modelId": "gemini-2.5-pro"
                }
            }
        })],
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(seeded["ok"], true);

    // Every malformed wrapper or unknown-key payload MUST fail with invalid_params
    // and NEVER fall through to Default and wipe `defaultCoordinator`!
    for bad_arg in [
        json!({ "config": "not-an-object" }),
        json!({ "config": { "defaultCoordinator": 123 } }),
        json!({ "config": {}, "unexpectedExtra": true }),
        json!({ "unknownTopLevelKey": "wipe-me" }),
        json!({ "config": { "unknownNestedKey": true } }),
    ] {
        let fault = ipc_orchestration_update(ctx(), vec![bad_arg])
            .await
            .unwrap_err();
        assert_eq!(fault.code, "invalid_params");
    }

    // Existing role MUST still be intact!
    let after = reg.orchestration_get().unwrap();
    assert_eq!(
        after
            .config
            .default_coordinator
            .as_ref()
            .map(|r| r.account_id.as_str()),
        Some(acct.id.as_str())
    );
}

#[tokio::test]
async fn import_host_requires_auth_proof_and_antigravity_fails_closed_on_vault_error() {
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

    fake_signed_in_clis(bin_dir.path());

    // Place ONLY config files (no auth credentials) in host ~/.claude and ~/.codex.
    fs::create_dir_all(host_home.path().join(".claude")).unwrap();
    fs::write(
        host_home.path().join(".claude").join("settings.json"),
        r#"{"theme":"dark"}"#,
    )
    .unwrap();
    fs::create_dir_all(host_home.path().join(".codex")).unwrap();
    fs::write(
        host_home.path().join(".codex").join("config.toml"),
        "model = \"gpt-5.4\"\n",
    )
    .unwrap();

    let mut env = empty_discovery_env();
    env.path_dirs.push(bin_dir.path().to_path_buf());
    let reg = Arc::new(
        isolated_registry(profile.path())
            .with_discovery_env(env)
            .with_host_home(host_home.path()),
    );

    // Config-only files MUST NOT mark Claude or Codex Ready!
    let claude_imp = reg
        .add_cli_start(AddCliStartRequest {
            backend: BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
            label: "Claude Config Only".into(),
            mode: CliAddMode::ImportHost,
        })
        .await;
    assert!(claude_imp.login_id.is_some());
    assert_eq!(claude_imp.status, "error");
    assert_eq!(claude_imp.account.unwrap().status, AccountStatus::NeedsAuth);

    let codex_imp = reg
        .add_cli_start(AddCliStartRequest {
            backend: BackendId::ProviderCli(ProviderCliKind::Codex),
            label: "Codex Config Only".into(),
            mode: CliAddMode::ImportHost,
        })
        .await;
    assert!(codex_imp.login_id.is_some());
    assert_eq!(codex_imp.status, "error");
    assert_eq!(codex_imp.account.unwrap().status, AccountStatus::NeedsAuth);

    // Antigravity import with a corrupt vault master key MUST fail closed and NEVER fall back to
    // plaintext copy!
    fs::create_dir_all(host_home.path().join(".gemini/antigravity-cli")).unwrap();
    let canary_agy = r#"{"token":{"access_token":"fixture","refresh_token":"fixture-refresh"}}"#;
    fs::write(
        host_home
            .path()
            .join(".gemini/antigravity-cli/antigravity-oauth-token"),
        canary_agy,
    )
    .unwrap();
    fs::create_dir_all(reg.vault().vault_dir()).unwrap();
    fs::write(reg.vault().vault_dir().join("master.key"), b"BROKEN_KEY").unwrap();

    let agy_imp = reg
        .add_cli_start(AddCliStartRequest {
            backend: BackendId::ProviderCli(ProviderCliKind::Antigravity),
            label: "Agy Fail Closed".into(),
            mode: CliAddMode::ImportHost,
        })
        .await;
    assert!(agy_imp.login_id.is_some());
    assert_eq!(agy_imp.status, "error");
    assert!(agy_imp.account.is_none());
    // Ensure no plaintext copy was left behind under `<userData>/accounts/antigravity`.
    let agy_root = profile.path().join("accounts").join("antigravity");
    if agy_root.exists() {
        for entry in fs::read_dir(&agy_root).unwrap().flatten() {
            assert!(!entry.path().join("auth.json").exists());
        }
    }
}

#[tokio::test]
async fn resolve_effective_cli_env_verifies_registered_account_even_when_isolated_env_supplied() {
    struct SharedReset;
    impl Drop for SharedReset {
        fn drop(&mut self) {
            super::set_shared_registry_for_test(None);
        }
    }

    let _lock = crate::TEST_LOCK.lock().await;
    let _reset = SharedReset;
    let profile = tempfile::tempdir().unwrap();
    let reg = Arc::new(isolated_registry(profile.path()));
    let added = reg.add_omp(AddOmpRequest {
        label: "OMP ISO".into(),
        mode: OmpAddMode::Isolated,
    });
    assert!(added.ok);
    let omp_acct = added.account.unwrap();

    // Register a Claude Code account, disable it, and prove `resolve_effective_cli_env` STILL
    // rejects it even when the caller supplies a syntactically valid `isolated_env`!
    let claude_res = reg
        .add_cli_start(AddCliStartRequest {
            backend: BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
            label: "Claude Guard".into(),
            mode: CliAddMode::ImportHost,
        })
        .await;
    let claude_acct = claude_res.account.unwrap();
    let claude_resolved = reg.resolve_session(&claude_acct.id).unwrap();
    super::set_shared_registry_for_test(Some(Arc::clone(&reg)));

    // Conflicting caller-supplied CLAUDE_CONFIG_DIR MUST be rejected.
    let mut rogue_spec = SessionSpec::new("cli-rogue", profile.path());
    rogue_spec.account_id = Some(claude_acct.id.clone());
    rogue_spec.isolated_env.insert(
        "CLAUDE_CONFIG_DIR".to_owned(),
        profile.path().join("other").to_string_lossy().into_owned(),
    );
    assert!(
        crate::agent::backends::detect::resolve_effective_cli_env(
            BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
            &rogue_spec,
        )
        .is_err()
    );

    // Wrong backend (using Claude account on Codex) MUST be rejected even with isolated_env.
    let mut wrong_backend = SessionSpec::new("cli-wrong", profile.path());
    wrong_backend.account_id = Some(claude_acct.id.clone());
    wrong_backend.isolated_env = claude_resolved.isolated_env.clone();
    assert!(
        crate::agent::backends::detect::resolve_effective_cli_env(
            BackendId::ProviderCli(ProviderCliKind::Codex),
            &wrong_backend,
        )
        .is_err()
    );

    // Disabling the account MUST cause rejection even when caller supplies exact isolated_env.
    assert!(
        reg.update(UpdateAccountRequest {
            id: claude_acct.id.clone(),
            label: None,
            enabled: Some(false),
            custom_base_url: None,
        })
        .ok
    );
    let mut disabled_spec = SessionSpec::new("cli-disabled", profile.path());
    disabled_spec.account_id = Some(claude_acct.id.clone());
    disabled_spec.isolated_env = claude_resolved.isolated_env.clone();
    assert!(
        crate::agent::backends::detect::resolve_effective_cli_env(
            BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
            &disabled_spec,
        )
        .is_err()
    );

    // Verify `verify_no_symlink_escape` rejects paths outside `<userData>/accounts`.
    let escaped = profile.path().join("outside");
    assert!(super::verify_no_symlink_escape(profile.path(), &escaped).is_err());

    // OpenRouter `sub_provider` is forwarded into `provider.order` in DirectApiHttpRequest!
    let mut spec = SessionSpec::new("or-sub-1", profile.path());
    spec.sub_provider = Some("anthropic".to_owned());
    let req = crate::agent::backends::direct_api::build_http_request(
        DirectApiProvider::OpenRouter,
        &spec,
        &[],
        &[],
        Some("sk-or-test-key-123456"),
        Some("anthropic/claude-sonnet-4.6"),
    )
    .unwrap();
    assert_eq!(req.body["provider"]["order"], json!(["anthropic"]));

    // Isolated OMP account resolves BOTH `OMP_AGENT_DIR` and `PI_CODING_AGENT_DIR`!
    let resolved_omp = reg.resolve_session(&omp_acct.id).unwrap();
    assert!(resolved_omp.isolated_env.contains_key("OMP_AGENT_DIR"));
    assert!(
        resolved_omp
            .isolated_env
            .contains_key("PI_CODING_AGENT_DIR")
    );
    assert_eq!(
        resolved_omp.isolated_env["OMP_AGENT_DIR"],
        resolved_omp.isolated_env["PI_CODING_AGENT_DIR"]
    );
}

#[cfg(unix)]
#[test]
fn symlink_escape_inside_managed_accounts_dir_is_rejected() {
    let profile = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let provider_dir = profile.path().join("accounts").join("claude_code");
    fs::create_dir_all(&provider_dir).unwrap();
    let symlink_target = provider_dir.join("acc_symlink_escape");
    std::os::unix::fs::symlink(outside.path(), &symlink_target).unwrap();

    let err =
        super::resolve_isolated_dir_verified(profile.path(), "claude_code/acc_symlink_escape")
            .unwrap_err();
    assert!(err.contains("symlink"));
}

#[tokio::test]
async fn accounts_subscribe_emits_live_events_for_mutations_and_resolve_session() {
    use serde_json::Value;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt};

    struct Cleanup;
    impl Drop for Cleanup {
        fn drop(&mut self) {
            super::ipc::clear_main_events_for_test();
            super::set_shared_registry_for_test(None);
        }
    }

    let _lock = crate::TEST_LOCK.lock().await;
    let _cleanup = Cleanup;
    let profile = tempfile::tempdir().unwrap();

    let (client, server_io) = tokio::io::duplex(1 << 16);
    let (server_read, server_write) = tokio::io::split(server_io);
    let server = {
        // This crate's methods alone: the core's whole table (`momo_core::registry`) is the layer above.
        let mut registry = crate::server::Registry::default();
        crate::accounts::register(&mut registry);
        tokio::spawn(crate::server::serve(server_read, server_write, registry))
    };
    let (client_read, mut client_write) = tokio::io::split(client);
    let mut lines = tokio::io::BufReader::new(client_read);

    async fn read_next_answer(
        lines: &mut tokio::io::BufReader<tokio::io::ReadHalf<tokio::io::DuplexStream>>,
        expected_id: u64,
        events: &mut Vec<(String, Value)>,
    ) -> Value {
        let mut line = String::new();
        loop {
            line.clear();
            let n = lines.read_line(&mut line).await.unwrap();
            assert!(n > 0, "server closed before answering id {expected_id}");
            let frame: Value = serde_json::from_str(&line).unwrap();
            if let Some(ev) = frame.get("event").and_then(Value::as_str) {
                events.push((ev.to_owned(), frame["data"].clone()));
                continue;
            }
            if frame.get("id").and_then(Value::as_u64) == Some(expected_id) {
                return frame;
            }
        }
    }

    let mut events: Vec<(String, Value)> = Vec::new();

    // 1. Subscribe with custom userData profile.
    let sub_req = json!({
        "id": 1,
        "method": "accounts.subscribe",
        "params": { "userData": profile.path().to_string_lossy() }
    });
    client_write
        .write_all(format!("{sub_req}\n").as_bytes())
        .await
        .unwrap();
    let sub_ans = read_next_answer(&mut lines, 1, &mut events).await;
    assert_eq!(sub_ans["ok"], true);
    assert_eq!(sub_ans["result"]["accounts"]["accounts"], json!([]));

    // 2. Add an API account -> emits `accounts.changed`.
    let add_req = json!({
        "id": 2,
        "method": "accounts.addApi",
        "params": {
            "backend": { "kind": "direct_api", "provider": "open_ai" },
            "label": "OpenAI Work",
            "apiKey": "sk-test-events-key-123456"
        }
    });
    client_write
        .write_all(format!("{add_req}\n").as_bytes())
        .await
        .unwrap();
    let add_ans = read_next_answer(&mut lines, 2, &mut events).await;
    assert_eq!(add_ans["ok"], true);
    let acct_id = add_ans["result"]["account"]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    // 3. Resolve session via core RPC.
    let res_req = json!({
        "id": 3,
        "method": "accounts.resolveSession",
        "params": {
            "accountId": acct_id,
            "userData": profile.path().to_string_lossy()
        }
    });
    client_write
        .write_all(format!("{res_req}\n").as_bytes())
        .await
        .unwrap();
    let res_ans = read_next_answer(&mut lines, 3, &mut events).await;
    assert_eq!(res_ans["ok"], true);
    assert_eq!(res_ans["result"]["accountId"], acct_id);
    assert_eq!(
        res_ans["result"]["backend"],
        json!({ "kind": "direct_api", "provider": "open_ai" })
    );

    // 4. Update orchestration -> emits `orchestration.changed`.
    let orch_req = json!({
        "id": 4,
        "method": "orchestration.update",
        "params": {
            "defaultCoordinator": { "accountId": acct_id, "modelId": "gpt-5.4" },
            "worker": { "accountId": acct_id, "modelId": "gpt-5.4" },
            "roleAlternates": { "worker": [{ "accountId": acct_id, "modelId": "gpt-5" }] },
            "review": null,
            "fastHelper": null,
            "fallback": {
                "enabled": true,
                "triggers": ["rate_limit", "auth_error"],
                "defaultChain": [],
                "roleChains": {}
            }
        }
    });
    client_write
        .write_all(format!("{orch_req}\n").as_bytes())
        .await
        .unwrap();
    let orch_ans = read_next_answer(&mut lines, 4, &mut events).await;
    assert_eq!(orch_ans["ok"], true);

    // 5. Disable account -> emits `accounts.changed` with `disabledAccountId`.
    let disable_req = json!({
        "id": 5,
        "method": "accounts.update",
        "params": { "id": acct_id, "enabled": false }
    });
    client_write
        .write_all(format!("{disable_req}\n").as_bytes())
        .await
        .unwrap();
    let disable_ans = read_next_answer(&mut lines, 5, &mut events).await;
    assert_eq!(disable_ans["ok"], true);

    // 6. Remove account -> emits `accounts.changed` with `removedAccountId` AND `orchestration.changed`.
    let rm_req = json!({
        "id": 6,
        "method": "accounts.remove",
        "params": { "id": acct_id }
    });
    client_write
        .write_all(format!("{rm_req}\n").as_bytes())
        .await
        .unwrap();
    let rm_ans = read_next_answer(&mut lines, 6, &mut events).await;
    assert_eq!(rm_ans["ok"], true);

    client_write.shutdown().await.unwrap();
    // Drain any remaining event frames before server exits.
    let mut line = String::new();
    while lines.read_line(&mut line).await.unwrap() > 0 {
        let frame: Value = serde_json::from_str(&line).unwrap();
        if let Some(ev) = frame.get("event").and_then(Value::as_str) {
            events.push((ev.to_owned(), frame["data"].clone()));
        }
        line.clear();
    }
    server.await.unwrap().unwrap();

    assert!(
        events
            .iter()
            .any(|(ev, data)| { ev == "accounts.changed" && data["disabledAccountId"] == acct_id })
    );
    assert!(
        events
            .iter()
            .any(|(ev, data)| { ev == "accounts.changed" && data["removedAccountId"] == acct_id })
    );
    assert!(events.iter().any(|(ev, data)| {
        ev == "orchestration.changed"
            && data["revision"] == 1
            && data["config"]["worker"]["accountId"] == acct_id
    }));
    assert!(events.iter().any(|(ev, data)| {
        ev == "orchestration.changed"
            && data["revision"] == 2
            && data["config"]["worker"].is_null()
            && data["config"]["defaultCoordinator"].is_null()
            && data["config"]["roleAlternates"].is_null()
    }));
}

#[tokio::test]
async fn codex_r2_detect_fails_closed_before_profile_init_and_unregistered_account_with_isolated_env()
 {
    struct Cleanup;
    impl Drop for Cleanup {
        fn drop(&mut self) {
            super::set_shared_registry_for_test(None);
        }
    }

    let _lock = crate::TEST_LOCK.lock().await;
    let _cleanup = Cleanup;
    let profile = tempfile::tempdir().unwrap();
    let reg = Arc::new(isolated_registry(profile.path()));
    super::set_shared_registry_for_test(Some(reg));

    // Item 2: Unregistered account_id MUST fail closed even when caller supplies a valid isolated_env
    // and even before profile init!
    let mut spec = SessionSpec::new("r2-unreg", profile.path());
    spec.account_id = Some("acc_not_registered".to_owned());
    spec.isolated_env.insert(
        "CLAUDE_CONFIG_DIR".to_owned(),
        profile.path().join("fake").to_string_lossy().into_owned(),
    );
    assert!(
        crate::agent::backends::detect::resolve_effective_cli_env(
            BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
            &spec,
        )
        .is_err()
    );

    // Item 2: Unbound Provider CLI / OMP launch without account_id MUST fail closed under production policy!
    let unbound = SessionSpec::new("r2-unbound", profile.path());
    assert!(
        crate::agent::backends::detect::resolve_effective_cli_env_with_policy(
            BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
            &unbound,
            true,
        )
        .is_err()
    );
    assert!(
        crate::agent::backends::detect::resolve_effective_cli_env_with_policy(
            BackendId::Omp,
            &unbound,
            true,
        )
        .is_err()
    );
}

#[test]
fn codex_r2_vault_atomic_publish_and_remove_preserves_secret_on_metadata_save_failure() {
    // Item 4: Atomic master key creation leaves no `.master.key.*.tmp` files and concurrent
    // store/load share the exact same key.
    let profile = tempfile::tempdir().unwrap();
    let vault = SecretVault::in_user_data(profile.path());
    vault.store("sec_a", "alpha-secret").unwrap();
    vault.store("sec_b", "beta-secret").unwrap();
    assert_eq!(
        vault.load("sec_a").unwrap().as_deref(),
        Some("alpha-secret")
    );
    assert_eq!(vault.load("sec_b").unwrap().as_deref(), Some("beta-secret"));
    let leftover_tmps: Vec<_> = fs::read_dir(vault.vault_dir())
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().contains(".tmp"))
        .collect();
    assert!(
        leftover_tmps.is_empty(),
        "leftover temp master key files found"
    );

    // Item 5: If persisting `accounts.json` fails during `remove()`, the account's vault secret
    // MUST remain intact (metadata persisted BEFORE destroying credentials/profile dir).
    let reg = isolated_registry(profile.path());
    let added = reg.add_api(AddApiRequest {
        backend: BackendId::DirectApi(DirectApiProvider::OpenAi),
        label: "Keep Secret On Failure".into(),
        api_key: "sk-preserve-on-persist-fail-12345".into(),
        custom_base_url: None,
    });
    assert!(added.ok);
    let acct = added.account.unwrap();

    // Load into cache, then sabotage `accounts.json` by replacing it with a directory so atomic
    // rename onto `accounts.json` fails deterministically on both Windows and Unix.
    assert_eq!(reg.list().unwrap().accounts.len(), 1);
    let accounts_file = profile.path().join("accounts.json");
    fs::remove_file(&accounts_file).unwrap();
    fs::create_dir(&accounts_file).unwrap();

    let rm = reg.remove(&acct.id);
    assert!(
        !rm.ok,
        "remove must fail when accounts.json cannot be persisted"
    );
    // Secret MUST still decrypt cleanly because vault deletion happens AFTER metadata save!
    let secret = reg
        .resolve_api_key_for(
            &acct.id,
            BackendId::DirectApi(DirectApiProvider::OpenAi),
            None,
        )
        .unwrap();
    assert_eq!(secret.as_deref(), Some("sk-preserve-on-persist-fail-12345"));

    // Clean up directory sabotage so tempdir drops cleanly.
    fs::remove_dir_all(&accounts_file).unwrap();
}

#[cfg(unix)]
#[test]
fn codex_r2_vault_symlink_parent_and_reauth_staging_symlink_are_rejected() {
    // Item 3a: Symlinked `<userData>/accounts/.vault` is rejected BEFORE reading/writing master.key.
    let profile = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let accounts_root = profile.path().join("accounts");
    fs::create_dir_all(&accounts_root).unwrap();
    std::os::unix::fs::symlink(outside.path(), accounts_root.join(".vault")).unwrap();

    let vault = SecretVault::in_user_data(profile.path());
    assert!(vault.store("sec_escape", "secret").is_err());
    assert!(vault.load("sec_escape").is_err());

    // Item 3b: Symlink inside `.reauth-login` staging is rejected by `promote_reauth_staging`.
    let stage = tempfile::tempdir().unwrap();
    let acct_dir = tempfile::tempdir().unwrap();
    let host_secret = outside.path().join("host-secret.txt");
    fs::write(&host_secret, "TOP_SECRET").unwrap();
    std::os::unix::fs::symlink(&host_secret, stage.path().join("credentials.json")).unwrap();

    let err = super::store::promote_reauth_staging(stage.path(), acct_dir.path()).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);
    assert!(!acct_dir.path().join("credentials.json").exists());
}

#[tokio::test]
async fn codex_r2_cancel_reap_timeout_legacy_url_sanitization_claude_proof_and_late_auth_url() {
    let profile = tempfile::tempdir().unwrap();
    let host_home = tempfile::tempdir().unwrap();
    // The CLIs are on PATH in a stand-in folder: the import's verdict is about the credentials, not about whether this
    // computer has the real CLIs installed (a runner has none: `BinaryMissing`).
    let bin_dir = tempfile::tempdir().unwrap();
    #[cfg(windows)]
    let script = "@echo off
echo 2.0.0
";
    #[cfg(not(windows))]
    let script = "#!/bin/sh
echo 2.0.0
";
    create_fake_cli_bin(bin_dir.path(), "claude", script);
    create_fake_cli_bin(bin_dir.path(), "codex", script);
    fake_signed_in_clis(bin_dir.path());
    let mut env = empty_discovery_env();
    env.path_dirs.push(bin_dir.path().to_path_buf());
    let reg = Arc::new(
        isolated_registry(profile.path())
            .with_discovery_env(env.clone())
            .with_host_home(host_home.path().to_path_buf()),
    );

    // Item 11 (P2-1): Config-only `.claude.json` MUST NOT mark Claude CLI account `Ready`!
    fs::write(
        host_home.path().join(".claude.json"),
        r#"{"numStartups": 4, "theme": "dark"}"#,
    )
    .unwrap();
    let claude_cfg_only = reg
        .add_cli_start(AddCliStartRequest {
            backend: BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
            label: "Claude Config Only".into(),
            mode: CliAddMode::ImportHost,
        })
        .await;
    assert_eq!(
        claude_cfg_only.account.as_ref().unwrap().status,
        AccountStatus::NeedsAuth
    );

    // Real Claude OAuth credentials DO mark the imported account `Ready`!
    fs::create_dir_all(host_home.path().join(".claude")).unwrap();
    fs::write(
        host_home.path().join(".claude").join(".credentials.json"),
        r#"{"claudeAiOauth":{"accessToken":"sk-ant-oat01-valid-token"}}"#,
    )
    .unwrap();
    let claude_authed = reg
        .add_cli_start(AddCliStartRequest {
            backend: BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
            label: "Claude Authed".into(),
            mode: CliAddMode::ImportHost,
        })
        .await;
    assert_eq!(
        claude_authed.account.as_ref().unwrap().status,
        AccountStatus::Ready
    );

    // Item 3 (OAuth privacy) & Item 7 (cancel reap timeout):
    // Late `authUrl` is NEVER exposed on `reg.list()` (broadcast to workspace web clients) — it is
    // ONLY returned by the local-desktop-only `accounts:cli-login-status` channel (which rejects
    // paired web callers with `forbidden`).
    let acct_id = claude_cfg_only.account.as_ref().unwrap().id.clone();
    let acct_dir = profile
        .path()
        .join("accounts")
        .join("claude_code")
        .join(&acct_id);
    fs::create_dir_all(&acct_dir).unwrap();
    fs::write(acct_dir.join("marker.txt"), "keep-me").unwrap();
    let (_exit_tx, auth_slot) =
        reg.insert_pending_login_for_test("login_hung", &acct_id, acct_dir.clone(), None, None);
    *auth_slot.lock().unwrap() = Some("https://claude.ai/oauth/late-url".to_owned());

    let listed = reg.list().unwrap();
    let listed_json = serde_json::to_string(&listed).unwrap();
    assert!(
        !listed_json.contains("late-url"),
        "OAuth login URLs must NEVER leak into accounts:list / accounts:changed"
    );
    let status_local = reg.cli_login_status("login_hung");
    assert_eq!(status_local.status, "pending");
    assert_eq!(
        status_local.auth_url.as_deref(),
        Some("https://claude.ai/oauth/late-url")
    );
    // A different caller (paired device) MUST get `forbidden` when polling a local-started login.
    let wrong_caller_err = reg
        .cli_login_status_for_caller("login_hung", "device:phone-1")
        .unwrap_err();
    assert!(wrong_caller_err.contains("forbidden"));

    // Item 12: A paired `accounts-admin` caller who started a CLI login CAN poll its OWN `loginId`
    // for late >1.2s OAuth URLs, while another paired caller STILL gets `forbidden`!
    let (_exit_tx2, auth_slot2) = reg.register_pending_login_for_test_with_owner(
        "login_paired_admin",
        &acct_id,
        "device:phone-admin",
        acct_dir.clone(),
        None,
        None,
    );
    *auth_slot2.lock().unwrap() = Some("https://claude.ai/oauth/admin-late-url".to_owned());
    let admin_status = reg
        .cli_login_status_for_caller("login_paired_admin", "device:phone-admin")
        .unwrap();
    assert_eq!(admin_status.status, "pending");
    assert_eq!(
        admin_status.auth_url.as_deref(),
        Some("https://claude.ai/oauth/admin-late-url")
    );
    let other_device_err = reg
        .cli_login_status_for_caller("login_paired_admin", "device:phone-other")
        .unwrap_err();
    assert!(other_device_err.contains("forbidden"));

    let cancel_hung = reg
        .add_cli_cancel_with_timeout("login_hung", std::time::Duration::from_millis(50))
        .await;
    assert!(
        !cancel_hung.ok,
        "cancel must fail closed when reap times out"
    );
    assert!(cancel_hung.error.is_some());
    assert!(
        acct_dir.join("marker.txt").exists(),
        "account dir must NOT be deleted when child exit was not confirmed"
    );

    // Item 17: Email/UUID-only `.claude.json` AND empty `{}` Codex `auth.json` MUST stay NeedsAuth!
    let strict_home = tempfile::tempdir().unwrap();
    fs::write(
        strict_home.path().join(".claude.json"),
        r#"{"oauthAccount":{"emailAddress":"dev@example.com","accountUuid":"uuid-only-no-token"}}"#,
    )
    .unwrap();
    fs::create_dir_all(strict_home.path().join(".codex")).unwrap();
    fs::write(strict_home.path().join(".codex").join("auth.json"), "{}").unwrap();
    let strict_reg = Arc::new(
        isolated_registry(profile.path())
            .with_discovery_env(env)
            .with_host_home(strict_home.path().to_path_buf()),
    );
    let claude_email_only = strict_reg
        .add_cli_start(AddCliStartRequest {
            backend: BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
            label: "Claude Email Only".into(),
            mode: CliAddMode::ImportHost,
        })
        .await;
    assert_eq!(
        claude_email_only.account.as_ref().unwrap().status,
        AccountStatus::NeedsAuth
    );
    let codex_empty = strict_reg
        .add_cli_start(AddCliStartRequest {
            backend: BackendId::ProviderCli(ProviderCliKind::Codex),
            label: "Codex Empty Auth".into(),
            mode: CliAddMode::ImportHost,
        })
        .await;
    assert_eq!(
        codex_empty.account.as_ref().unwrap().status,
        AccountStatus::NeedsAuth
    );

    // Item 8 & Item 18: Legacy `accounts.json` containing userinfo/query/fragment in `customBaseUrl`
    // is sanitized on load/read AND immediately rewritten on disk so plaintext tokens don't linger!
    let legacy_dir = tempfile::tempdir().unwrap();
    let legacy_json = json!({
        "version": 1,
        "revision": 1,
        "accounts": [{
            "id": "acc_legacy_url",
            "kind": "direct_api",
            "backend": { "kind": "direct_api", "provider": "open_ai_compatible" },
            "label": "Legacy Proxy",
            "enabled": true,
            "identity": {},
            "storageSpec": { "kind": "encrypted_secret", "secret_ref": "sec_legacy" },
            "customBaseUrl": "https://alice:topsecret@proxy.example.com:8443/v1?api_key=leak123#frag",
            "cachedModels": [],
            "status": { "state": "ready" },
            "createdAtMs": 1,
            "updatedAtMs": 1
        }]
    });
    fs::write(
        legacy_dir.path().join("accounts.json"),
        serde_json::to_vec_pretty(&legacy_json).unwrap(),
    )
    .unwrap();
    let legacy_reg = isolated_registry(legacy_dir.path());
    let legacy_list = legacy_reg.list().unwrap();
    assert_eq!(
        legacy_list.accounts[0].custom_base_url.as_deref(),
        Some("https://proxy.example.com:8443/v1")
    );
    for name in ["accounts.json", "accounts.json.bak"] {
        let rewritten_disk = fs::read_to_string(legacy_dir.path().join(name)).unwrap();
        assert!(
            !rewritten_disk.contains("topsecret") && !rewritten_disk.contains("leak123"),
            "{name} must not retain legacy tokens"
        );
    }
}

#[tokio::test]
async fn codex_r3_omp_catalog_orchestration_revision_conflict_and_strict_isolated_env() {
    struct Cleanup;
    impl Drop for Cleanup {
        fn drop(&mut self) {
            super::set_shared_registry_for_test(None);
        }
    }

    let _lock = crate::TEST_LOCK.lock().await;
    let _cleanup = Cleanup;
    let profile = tempfile::tempdir().unwrap();
    let reg = Arc::new(isolated_registry(profile.path()));

    // Item 6: Registered OMP account immediately receives curated selectable models!
    let omp_acct = reg
        .add_omp(AddOmpRequest {
            label: "OMP Studio".into(),
            mode: OmpAddMode::Isolated,
        })
        .account
        .unwrap();
    assert!(
        !omp_acct.cached_models.is_empty(),
        "OMP accounts must populate cached_models for Coordinator picker"
    );

    // Item 15: Orchestration optimistic concurrency (`expectedRevision`) prevents silent clobber!
    let first = reg.orchestration_update_checked(
        OrchestrationConfig {
            default_coordinator: Some(AccountModelRef {
                account_id: omp_acct.id.clone(),
                model_id: omp_acct.cached_models[0].id.clone(),
                sub_provider: omp_acct.cached_models[0].sub_provider.clone(),
                speed: Default::default(),
                effort: None,
            }),
            ..OrchestrationConfig::default()
        },
        Some(0),
    );
    assert!(first.ok);
    assert_eq!(first.revision, 1);

    let stale = reg.orchestration_update_checked(OrchestrationConfig::default(), Some(0));
    assert!(!stale.ok);
    assert_eq!(stale.error.as_deref(), Some("revision_conflict"));
    assert_eq!(stale.revision, 1);
    assert!(stale.config.as_ref().unwrap().default_coordinator.is_some());

    // Item 12: `resolve_effective_cli_env` rejects extra/non-isolation keys smuggled in `spec.isolated_env`!
    let claude = reg
        .add_cli_start(AddCliStartRequest {
            backend: BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
            label: "Claude Strict Env".into(),
            mode: CliAddMode::ImportHost,
        })
        .await
        .account
        .unwrap();
    let claude_iso = reg.resolve_session(&claude.id).unwrap();
    super::set_shared_registry_for_test(Some(Arc::clone(&reg)));

    let mut smuggle_spec = SessionSpec::new("r3-smuggle", profile.path());
    smuggle_spec.account_id = Some(claude.id.clone());
    smuggle_spec.isolated_env = claude_iso.isolated_env.clone();
    smuggle_spec
        .isolated_env
        .insert("OPENAI_API_KEY".to_owned(), "sk-smuggled".to_owned());
    assert!(
        crate::agent::backends::detect::resolve_effective_cli_env(
            BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
            &smuggle_spec,
        )
        .is_err()
    );

    // Ambient auth vars inside `spec.env` are also scrubbed when launching a registered isolated account!
    let mut clean_spec = SessionSpec::new("r3-scrub", profile.path());
    clean_spec.account_id = Some(claude.id.clone());
    clean_spec
        .env
        .insert("ANTHROPIC_API_KEY".to_owned(), "sk-ambient-leak".to_owned());
    let effective = crate::agent::backends::detect::resolve_effective_cli_env(
        BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
        &clean_spec,
    )
    .unwrap();
    assert!(!effective.contains_key("ANTHROPIC_API_KEY"));
    assert_eq!(
        effective.get("CLAUDE_CONFIG_DIR"),
        claude_iso.isolated_env.get("CLAUDE_CONFIG_DIR")
    );
}

#[tokio::test]
async fn codex_r2_concurrent_antigravity_turns_isolate_auth_and_openrouter_clears_sub_provider() {
    struct Cleanup;
    impl Drop for Cleanup {
        fn drop(&mut self) {
            super::set_shared_registry_for_test(None);
        }
    }

    let _lock = crate::TEST_LOCK.lock().await;
    let _cleanup = Cleanup;
    let profile = tempfile::tempdir().unwrap();
    let host_home = tempfile::tempdir().unwrap();
    fs::create_dir_all(host_home.path().join(".gemini/antigravity-cli")).unwrap();
    fs::write(
        host_home
            .path()
            .join(".gemini/antigravity-cli/antigravity-oauth-token"),
        r#"{"token":{"access_token":"fixture","refresh_token":"fixture-refresh"}}"#,
    )
    .unwrap();

    let bin = tempfile::tempdir().unwrap();
    fake_signed_in_clis(bin.path());
    let mut env = empty_discovery_env();
    env.path_dirs.push(bin.path().into());
    let reg = Arc::new(
        isolated_registry(profile.path())
            .with_discovery_env(env)
            .with_host_home(host_home.path()),
    );
    let agy = reg
        .add_cli_start(AddCliStartRequest {
            backend: BackendId::ProviderCli(ProviderCliKind::Antigravity),
            label: "Agy Concurrent".into(),
            mode: CliAddMode::ImportHost,
        })
        .await
        .account
        .unwrap();
    super::set_shared_registry_for_test(Some(Arc::clone(&reg)));
    let resolved = reg.resolve_session(&agy.id).unwrap();
    let env = &resolved.isolated_env;
    assert_eq!(env["AGY_CLI_FORCE_FILE_TOKEN_STORAGE"], "true");
    let acquire = || {
        crate::agent::backends::antigravity::materialize_antigravity_auth(
            Arc::clone(&reg),
            &agy.id,
            env,
        )
        .unwrap()
    };
    let a = acquire();
    let b = acquire();
    let path = PathBuf::from(&env["ANTIGRAVITY_GEMINI_DIR"]).join(super::store::AGY_TOKEN);
    assert_eq!(a.auth_path, path);
    assert_eq!(b.auth_path, path);
    // A -> B is already visible after rename. The second lease must still
    // be able to replace B with C even if the directory sync for B failed.
    let rotated = r#"{"token":{"access_token":"rotated-fixture"}}"#;
    fs::write(&path, rotated).unwrap();
    #[cfg(unix)]
    crate::disk::tree::FAIL_NEXT_DIR_SYNC.set(true);
    drop(a);
    #[cfg(unix)]
    assert!(!crate::disk::tree::FAIL_NEXT_DIR_SYNC.get());
    assert!(path.is_file());
    assert_eq!(
        reg.resolve_antigravity_secret(&agy.id).unwrap().as_deref(),
        Some(rotated)
    );
    let refreshed = r#"{"token":{"access_token":"fresh-fixture"}}"#;
    fs::write(&path, refreshed).unwrap();
    drop(b);
    assert!(!path.exists());
    assert_eq!(
        reg.resolve_antigravity_secret(&agy.id).unwrap().as_deref(),
        Some(refreshed)
    );

    // A newer vault write by another owner still wins over both stale leases.
    let first = acquire();
    let second = acquire();
    let external = r#"{"token":{"access_token":"external-fixture"}}"#;
    reg.vault().store(&agy.id, external).unwrap();
    fs::write(&path, rotated).unwrap();
    drop(first);
    fs::write(&path, refreshed).unwrap();
    drop(second);
    assert!(!path.exists());
    assert_eq!(
        reg.resolve_antigravity_secret(&agy.id).unwrap().as_deref(),
        Some(external)
    );

    // Item 9: OpenRouter explicit `subProvider` clear (`Some(None)`) MUST NOT fall back to
    // `SessionSpec.sub_provider`!
    let mut spec = SessionSpec::new("or-clear-sub", profile.path());
    spec.sub_provider = Some("anthropic".to_owned());
    let req_with = crate::agent::backends::direct_api::build_http_request_with_sub_provider(
        DirectApiProvider::OpenRouter,
        &spec,
        &[],
        &[],
        Some("sk-or-test-key-123456"),
        Some("anthropic/claude-sonnet-4.6"),
        Some("anthropic"),
    )
    .unwrap();
    assert_eq!(req_with.body["provider"]["order"], json!(["anthropic"]));

    let req_cleared = crate::agent::backends::direct_api::build_http_request_with_sub_provider(
        DirectApiProvider::OpenRouter,
        &spec,
        &[],
        &[],
        Some("sk-or-test-key-123456"),
        Some("anthropic/claude-sonnet-4.6"),
        None,
    )
    .unwrap();
    assert!(
        req_cleared.body.get("provider").is_none(),
        "explicitly clearing subProvider must omit provider.order instead of falling back to spec"
    );
}

#[tokio::test]
async fn codex_r4_omp_raw_ids_case_insensitive_azure_scrub_cleanup_tombstone_and_fast_cli_error() {
    use super::types::{AccountModelDescriptor, OmpAddMode};

    let profile = tempfile::tempdir().unwrap();
    let reg = Arc::new(isolated_registry(profile.path()));

    // P1-3: OMP curated models carry raw IDs (no `@default`, no `anthropic/` prefix) and
    // `sync_omp_models` normalizes provider-prefixed IDs and strips `@default`.
    let omp_added = reg.add_omp(AddOmpRequest {
        label: "OMP R4".to_owned(),
        mode: OmpAddMode::Isolated,
    });
    assert!(omp_added.ok);
    let omp_acct = omp_added.account.unwrap();
    assert!(
        omp_acct
            .cached_models
            .iter()
            .all(|m| m.id != "@default" && !m.id.contains('/')),
        "curated OMP models must use raw model IDs without @default: {:?}",
        omp_acct.cached_models
    );
    assert!(
        reg.sync_omp_models_for_account(
            Some(&omp_acct.id),
            vec![
                AccountModelDescriptor {
                    id: "@default".to_owned(),
                    name: "Default".to_owned(),
                    provider: "omp".to_owned(),
                    sub_provider: None,
                    reasoning: false,
                    context_window: None,
                    service_tiers: None,
                    reasoning_efforts: Vec::new(),
                    speed_modes: Vec::new(),
                    aliases: Vec::new(),
                },
                AccountModelDescriptor {
                    id: "anthropic/claude-sonnet-4-6".to_owned(),
                    name: "Claude Sonnet 4.6".to_owned(),
                    provider: "omp".to_owned(),
                    sub_provider: Some("anthropic".to_owned()),
                    reasoning: true,
                    context_window: Some(200_000),
                    service_tiers: None,
                    reasoning_efforts: vec!["low".into(), "high".into()],
                    speed_modes: Vec::new(),
                    aliases: Vec::new(),
                },
            ]
        )
        .unwrap()
    );
    let updated_omp = reg.get_account(&omp_acct.id).unwrap();
    assert_eq!(updated_omp.cached_models.len(), 1);
    assert_eq!(
        updated_omp.cached_models[0].reasoning_efforts,
        ["off", "low", "high"]
    );
    assert_eq!(updated_omp.cached_models[0].id, "claude-sonnet-4-6");
    assert_eq!(updated_omp.cached_models[0].provider, "anthropic");
    assert_eq!(
        updated_omp.cached_models[0].sub_provider.as_deref(),
        Some("anthropic")
    );

    // P1-8: Case-insensitive ambient auth scrubbing includes Azure OpenAI & mixed-case keys.
    let mut env = BTreeMap::new();
    env.insert("Azure_OpenAI_Api_Key".to_owned(), "az-secret".to_owned());
    env.insert(
        "azure_openai_endpoint".to_owned(),
        "https://az.invalid".to_owned(),
    );
    env.insert("AZURE_OPENAI_AD_TOKEN".to_owned(), "ad-token".to_owned());
    env.insert("openai_api_key".to_owned(), "sk-mixed".to_owned());
    env.insert("Omp_Profile".to_owned(), "legacy".to_owned());
    env.insert("pi_profile".to_owned(), "legacy".to_owned());
    env.insert("pi_config_dir".to_owned(), ".omp".to_owned());
    env.insert("SAFE_USER_VAR".to_owned(), "keep".to_owned());
    crate::agent::backends::detect::scrub_ambient_auth_map(&mut env);
    assert_eq!(env.len(), 1);
    assert_eq!(env.get("SAFE_USER_VAR").map(String::as_str), Some("keep"));

    // P1-7: Pending cleanup tombstone sweeps deferred vault secret & isolated directory cleanly.
    let orphan_dir = profile
        .path()
        .join("accounts")
        .join("codex")
        .join("acc_tombstone_1");
    fs::create_dir_all(&orphan_dir).unwrap();
    fs::write(orphan_dir.join("auth.json"), r#"{"api_key":"secret"}"#).unwrap();
    reg.vault()
        .store("acc_tombstone_1", "sk-tombstone")
        .unwrap();
    assert!(reg.vault().has_secret("acc_tombstone_1"));
    fs::write(
        reg.pending_cleanup_file(),
        serde_json::to_vec_pretty(&json!([{
            "secretRef": "acc_tombstone_1",
            "relativeDir": "codex/acc_tombstone_1"
        }]))
        .unwrap(),
    )
    .unwrap();
    let swept = reg.sweep_pending_cleanups();
    assert_eq!(swept, 1);
    assert!(!orphan_dir.exists());
    assert!(!reg.vault().has_secret("acc_tombstone_1"));
    assert!(!reg.pending_cleanup_file().exists());

    // P2-15: CLI login child exiting with error during the initial 1.2s wait returns
    // `status == "error"` with a non-empty error message immediately (never `"pending"`).
    let bin_dir = tempfile::tempdir().unwrap();
    #[cfg(windows)]
    create_fake_cli_bin(bin_dir.path(), "codex", "@echo off\nexit /b 7\n");
    #[cfg(unix)]
    create_fake_cli_bin(bin_dir.path(), "codex", "#!/bin/sh\nexit 7\n");
    let fast_fail_env = DiscoveryEnv {
        path_dirs: vec![bin_dir.path().to_path_buf()],
        extra_dirs: Vec::new(),
        managed_dirs: Vec::new(),
        managed_first: Vec::new(),
        is_windows: cfg!(windows),
        pathext: if cfg!(windows) {
            vec![".CMD".to_owned(), ".EXE".to_owned()]
        } else {
            Vec::new()
        },
    };
    let reg_fast = Arc::new(isolated_registry(profile.path()).with_discovery_env(fast_fail_env));
    let start_res = reg_fast
        .add_cli_start(AddCliStartRequest {
            backend: BackendId::ProviderCli(ProviderCliKind::Codex),
            label: "Codex Fast Fail".to_owned(),
            mode: CliAddMode::FreshLogin,
        })
        .await;
    assert_eq!(start_res.status, "error");
    assert!(
        start_res
            .error
            .as_deref()
            .is_some_and(|e| e.contains("exit code 7")),
        "expected immediate error with exit code 7, got: {:?}",
        start_res
    );
}

#[tokio::test]
async fn codex_r5_scoped_omp_sync_expanded_scrub_pre_commit_tombstone_and_cancel_status_pending() {
    use super::types::{AccountModelDescriptor, OmpAddMode};

    let profile = tempfile::tempdir().unwrap();
    let reg = Arc::new(isolated_registry(profile.path()));

    // P1-3: Syncing isolated OMP Account A updates ONLY Account A's `cached_models`, NEVER Account B!
    let omp_a = reg
        .add_omp(AddOmpRequest {
            label: "OMP Iso A".to_owned(),
            mode: OmpAddMode::Isolated,
        })
        .account
        .unwrap();
    let omp_b = reg
        .add_omp(AddOmpRequest {
            label: "OMP Iso B".to_owned(),
            mode: OmpAddMode::Isolated,
        })
        .account
        .unwrap();
    let orig_b_models = omp_b.cached_models.clone();
    assert!(
        reg.sync_omp_models_for_account(
            Some(&omp_a.id),
            vec![AccountModelDescriptor {
                id: "claude-sonnet-4-6".to_owned(),
                name: "Sonnet A Only".to_owned(),
                provider: "anthropic".to_owned(),
                sub_provider: Some("anthropic".to_owned()),
                reasoning: true,
                context_window: Some(200_000),
                service_tiers: None,
                reasoning_efforts: Vec::new(),
                speed_modes: Vec::new(),
                aliases: Vec::new(),
            }]
        )
        .unwrap()
    );
    let after_a = reg.get_account(&omp_a.id).unwrap();
    let after_b = reg.get_account(&omp_b.id).unwrap();
    assert_eq!(after_a.cached_models.len(), 1);
    assert_eq!(after_a.cached_models[0].name, "Sonnet A Only");
    assert_eq!(
        after_b.cached_models, orig_b_models,
        "isolated OMP Account B catalog must NEVER be overwritten by Account A sync"
    );

    // P1-8: Expanded case-insensitive ambient auth scrubbing covers all stock OMP/provider env vars + VERTEX_*.
    let mut env = BTreeMap::new();
    for (k, v) in [
        ("MISTRAL_API_KEY", "m"),
        ("groq_api_key", "g"),
        ("DEEPSEEK_API_KEY", "d"),
        ("XAI_API_KEY", "x"),
        ("CEREBRAS_API_KEY", "c"),
        ("TOGETHER_API_KEY", "t"),
        ("FIREWORKS_API_KEY", "f"),
        ("PERPLEXITY_API_KEY", "p"),
        ("COHERE_API_KEY", "co"),
        ("HF_TOKEN", "hf"),
        ("HUGGINGFACE_API_KEY", "hfa"),
        ("MOONSHOT_API_KEY", "ms"),
        ("ZAI_API_KEY", "z"),
        ("MINIMAX_API_KEY", "mm"),
        ("DASHSCOPE_API_KEY", "ds"),
        ("AWS_BEARER_TOKEN_BEDROCK", "br"),
        ("Vertex_Project_Id", "vp"),
        ("SAFE_USER_VAR", "keep"),
    ] {
        env.insert(k.to_owned(), v.to_owned());
    }
    crate::agent::backends::detect::scrub_ambient_auth_map(&mut env);
    assert_eq!(env.len(), 1);
    assert_eq!(env.get("SAFE_USER_VAR").map(String::as_str), Some("keep"));

    // P1-7: If writing the pending-cleanup tombstone fails (simulated by a directory at the
    // tombstone file path), `remove()` fails closed BEFORE modifying `accounts.json`!
    let api_acct = reg
        .add_api(AddApiRequest {
            backend: BackendId::DirectApi(DirectApiProvider::Anthropic),
            label: "API Tombstone Guard".to_owned(),
            api_key: "sk-ant-tombstone-guard".to_owned(),
            custom_base_url: None,
        })
        .account
        .unwrap();
    fs::create_dir_all(reg.pending_cleanup_file()).unwrap();
    let blocked_rm = reg.remove(&api_acct.id);
    assert!(
        !blocked_rm.ok,
        "remove must fail closed when tombstone cannot be persisted"
    );
    assert!(
        reg.get_account(&api_acct.id).is_some(),
        "accounts.json must remain intact when pre-commit tombstone write fails"
    );
    fs::remove_dir_all(reg.pending_cleanup_file()).unwrap();
    let ok_rm = reg.remove(&api_acct.id);
    assert!(ok_rm.ok);
    assert!(
        !reg.pending_cleanup_file().exists(),
        "tombstone file must be removed once vault + dir deletion succeeds"
    );

    // P2-13: Concurrent `cli_login_status` during an active `add_cli_cancel` reap wait MUST return
    // `status == "pending"` (NEVER `"not_found"`!).
    let hung_dir = profile
        .path()
        .join("accounts")
        .join("codex")
        .join("acc_cancel_race");
    fs::create_dir_all(&hung_dir).unwrap();
    let (exit_tx, _auth_slot) = reg.insert_pending_login_for_test(
        "login_cancel_in_flight",
        "acc_cancel_race",
        hung_dir,
        None,
        Some("https://example.invalid/oauth/cancel-race".to_owned()),
    );
    let reg_clone = Arc::clone(&reg);
    let cancel_task = tokio::spawn(async move {
        reg_clone
            .add_cli_cancel_with_timeout(
                "login_cancel_in_flight",
                std::time::Duration::from_millis(250),
            )
            .await
    });
    tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    let mid_status = reg.cli_login_status("login_cancel_in_flight");
    assert_eq!(
        mid_status.status, "pending",
        "concurrent status poll during cancel reap wait must stay pending, not not_found"
    );
    let _ = exit_tx.send(true);
    let _ = cancel_task.await.unwrap();
}

#[test]
fn codex_r6_utf8_env_scrub_safe_tombstone_vs_active_account_and_openrouter_auto() {
    use super::types::{AccountModelDescriptor, OmpAddMode};

    let profile = tempfile::tempdir().unwrap();
    let reg = isolated_registry(profile.path());

    // P1-7 & P2-15: UTF-8 multi-byte env var names crossing byte index 7 must NEVER panic,
    // non-auth UTF-8 vars stay intact, and newly added provider auth vars/prefixes are scrubbed.
    let mut env = BTreeMap::new();
    for (k, v) in [
        ("한글키_API", "keep-korean"),
        ("🚀🔥✨_CUSTOM", "keep-emoji"),
        ("NVIDIA_API_KEY", "nv"),
        ("CURSOR_ACCESS_TOKEN", "cur"),
        ("OLLAMA_API_KEY", "ol"),
        ("REPLICATE_API_TOKEN", "rep"),
        ("CLOUDFLARE_API_TOKEN", "cf"),
        ("AI_GATEWAY_API_KEY", "gw"),
        ("bedrock_token", "br"),
        ("Azure_AI_Key", "az"),
    ] {
        env.insert(k.to_owned(), v.to_owned());
    }
    crate::agent::backends::detect::scrub_ambient_auth_map(&mut env);
    assert_eq!(env.len(), 2);
    assert_eq!(
        env.get("한글키_API").map(String::as_str),
        Some("keep-korean")
    );
    assert_eq!(
        env.get("🚀🔥✨_CUSTOM").map(String::as_str),
        Some("keep-emoji")
    );

    // P1-6: A stale tombstone in `accounts-pending-cleanup.json` matching an account STILL
    // registered in `accounts.json` (via accountId, secretRef, or relativeDir) MUST NOT delete
    // that live account's vault secret or isolated directory on startup sweep!
    let api_acct = reg
        .add_api(AddApiRequest {
            backend: BackendId::DirectApi(DirectApiProvider::OpenAi),
            label: "Active API Survivor".to_owned(),
            api_key: "sk-live-survivor-key-12345".to_owned(),
            custom_base_url: None,
        })
        .account
        .unwrap();
    let omp_acct = reg
        .add_omp(AddOmpRequest {
            label: "Active OMP Survivor".to_owned(),
            mode: OmpAddMode::Isolated,
        })
        .account
        .unwrap();
    let raw_accounts: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(profile.path().join("accounts.json")).unwrap())
            .unwrap();
    let stored_list = raw_accounts["accounts"].as_array().unwrap();
    let api_secret_ref =
        stored_list.iter().find(|a| a["id"] == api_acct.id).unwrap()["storageSpec"]["secret_ref"]
            .as_str()
            .unwrap()
            .to_owned();
    let omp_rel_dir =
        stored_list.iter().find(|a| a["id"] == omp_acct.id).unwrap()["storageSpec"]["relative_dir"]
            .as_str()
            .unwrap()
            .to_owned();
    let omp_dir = profile.path().join("accounts").join(&omp_rel_dir);
    fs::create_dir_all(&omp_dir).unwrap();
    fs::write(omp_dir.join("sentinel.txt"), "keep-me").unwrap();

    // Write stale tombstones referencing both active accounts (one with accountId, one legacy without).
    let stale_tombstones = json!([
        {
            "accountId": api_acct.id,
            "secretRef": api_secret_ref,
            "relativeDir": null,
            "recordedAtMs": 1
        },
        {
            "secretRef": null,
            "relativeDir": omp_rel_dir,
            "recordedAtMs": 2
        }
    ]);
    fs::write(
        reg.pending_cleanup_file(),
        serde_json::to_vec_pretty(&stale_tombstones).unwrap(),
    )
    .unwrap();

    // Fresh registry instance triggers startup sweep during load.
    let reg2 = isolated_registry(profile.path());
    assert_eq!(reg2.list().unwrap().accounts.len(), 2);
    assert_eq!(
        reg2.resolve_api_key_for(
            &api_acct.id,
            BackendId::DirectApi(DirectApiProvider::OpenAi),
            None,
        )
        .unwrap()
        .as_deref(),
        Some("sk-live-survivor-key-12345"),
        "active account vault secret must NEVER be deleted by stale tombstone"
    );
    assert!(
        omp_dir.join("sentinel.txt").exists(),
        "active account isolated dir must NEVER be deleted by stale tombstone"
    );
    assert!(
        !reg2.pending_cleanup_file().exists(),
        "stale tombstones referencing live accounts should be dropped cleanly"
    );

    // P2-10: `sync_omp_models_for_account` MUST preserve `openrouter/auto` (never strip to `auto`),
    // while still stripping matching `<provider>/` prefixes for normal providers.
    assert!(
        reg2.sync_omp_models_for_account(
            Some(&omp_acct.id),
            vec![
                AccountModelDescriptor {
                    id: "openrouter/auto".to_owned(),
                    name: "OpenRouter Auto".to_owned(),
                    provider: "openrouter".to_owned(),
                    sub_provider: Some("openrouter".to_owned()),
                    reasoning: false,
                    context_window: Some(128_000),
                    service_tiers: None,
                    reasoning_efforts: Vec::new(),
                    speed_modes: Vec::new(),
                    aliases: Vec::new(),
                },
                AccountModelDescriptor {
                    id: "anthropic/claude-sonnet-4-6".to_owned(),
                    name: "Claude Sonnet".to_owned(),
                    provider: "anthropic".to_owned(),
                    sub_provider: Some("anthropic".to_owned()),
                    reasoning: true,
                    context_window: Some(200_000),
                    service_tiers: None,
                    reasoning_efforts: Vec::new(),
                    speed_modes: Vec::new(),
                    aliases: Vec::new(),
                },
            ],
        )
        .unwrap()
    );
    let mut models = reg2.get_account(&omp_acct.id).unwrap().cached_models;
    models.push(AccountModelDescriptor {
        id: "vendor/default".into(),
        provider: "vendor".into(),
        sub_provider: Some("vendor".into()),
        ..models[0].clone()
    });
    assert!(
        reg2.sync_omp_models_for_account(Some(&omp_acct.id), models)
            .unwrap()
    );
    let synced = reg2.get_account(&omp_acct.id).unwrap();
    let ids: Vec<&str> = synced.cached_models.iter().map(|m| m.id.as_str()).collect();
    assert!(ids.contains(&"vendor/default"));
    assert!(
        ids.contains(&"openrouter/auto"),
        "openrouter/auto must be preserved intact, got: {ids:?}"
    );
    assert!(
        ids.contains(&"claude-sonnet-4-6"),
        "normal matching provider prefix should still be stripped, got: {ids:?}"
    );
}

#[test]
fn codex_r7_sweep_defers_on_read_error_unified_omp_env_scrub_and_cli_resume_account_guard() {
    use crate::agent::ResumeHandle;

    let profile = tempfile::tempdir().unwrap();
    let reg = isolated_registry(profile.path());

    // P1-6: If `accounts.json` cannot be read (e.g. corrupt JSON), `sweep_pending_cleanups()`
    // MUST defer (return 0) and NEVER treat a read error as an empty active set!
    let api_acct = reg
        .add_api(AddApiRequest {
            backend: BackendId::DirectApi(DirectApiProvider::OpenAi),
            label: "Protected During Corrupt Read".to_owned(),
            api_key: "sk-must-not-delete-on-read-err-12345".to_owned(),
            custom_base_url: None,
        })
        .account
        .unwrap();
    let raw_accounts: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(profile.path().join("accounts.json")).unwrap())
            .unwrap();
    let api_secret_ref =
        raw_accounts["accounts"].as_array().unwrap()[0]["storageSpec"]["secret_ref"]
            .as_str()
            .unwrap()
            .to_owned();
    let tombstones = json!([
        {
            "accountId": api_acct.id,
            "secretRef": api_secret_ref,
            "relativeDir": null,
            "recordedAtMs": 1
        }
    ]);
    fs::write(
        reg.pending_cleanup_file(),
        serde_json::to_vec_pretty(&tombstones).unwrap(),
    )
    .unwrap();
    // Corrupt accounts.json temporarily -> sweep MUST defer and leave vault secret + tombstone intact!
    let saved_accounts = fs::read(profile.path().join("accounts.json")).unwrap();
    fs::write(profile.path().join("accounts.json"), b"{corrupt json").unwrap();
    assert_eq!(reg.sweep_pending_cleanups(), 0);
    assert!(reg.pending_cleanup_file().exists());
    // Restore valid accounts.json and confirm vault secret is STILL intact!
    fs::write(profile.path().join("accounts.json"), &saved_accounts).unwrap();
    assert_eq!(
        reg.resolve_api_key_for(
            &api_acct.id,
            BackendId::DirectApi(DirectApiProvider::OpenAi),
            None,
        )
        .unwrap()
        .as_deref(),
        Some("sk-must-not-delete-on-read-err-12345")
    );

    // P1-7: Unified stock OMP catalog/registry credential env scrubbing catches LITELLM_API_KEY,
    // HUGGINGFACE_HUB_TOKEN, VLLM_API_KEY, SNOWFLAKE_PAT, ZENMUX_API_KEY, ZHIPU_API_KEY,
    // OMP_AUTH_BROKER_TOKEN, WANDB_API_KEY, CLOUDFLARE_AI_GATEWAY_API_KEY, etc. case-insensitively!
    let mut env = BTreeMap::new();
    for (k, v) in [
        ("LITELLM_API_KEY", "l"),
        ("litellm_api_key", "l2"),
        ("HUGGINGFACE_HUB_TOKEN", "hf"),
        ("VLLM_API_KEY", "v"),
        ("SNOWFLAKE_PAT", "s"),
        ("ZENMUX_API_KEY", "zm"),
        ("ZHIPU_API_KEY", "zp"),
        ("OMP_AUTH_BROKER_TOKEN", "ob"),
        ("WANDB_API_KEY", "wb"),
        ("CLOUDFLARE_AI_GATEWAY_API_KEY", "cf"),
        ("SAFE_CUSTOM_VAR", "keep"),
    ] {
        env.insert(k.to_owned(), v.to_owned());
    }
    crate::agent::backends::detect::scrub_ambient_auth_map(&mut env);
    assert_eq!(env.len(), 1);
    assert_eq!(env.get("SAFE_CUSTOM_VAR").map(String::as_str), Some("keep"));

    // P1-5: Profile-private Provider CLI resume handles (e.g. Codex `threadId` in `CODEX_HOME`)
    // MUST NOT be reused across different accounts. Neither may a Direct API journal: resumed on
    // another account it would reach that account's server. An owner-less (older) handle stays usable.
    let mut codex_handle =
        ResumeHandle::new(BackendId::ProviderCli(ProviderCliKind::Codex), "thread_123");
    codex_handle.set_account_id("acc_codex_a");
    assert!(codex_handle.compatible_with_account(Some("acc_codex_a")));
    assert!(!codex_handle.compatible_with_account(Some("acc_codex_b")));
    assert!(!codex_handle.compatible_with_account(None));

    let mut direct_handle =
        ResumeHandle::new(BackendId::DirectApi(DirectApiProvider::OpenAi), "direct:j1");
    assert!(direct_handle.compatible_with_account(Some("acc_openai_b")));
    direct_handle.set_account_id("acc_openai_a");
    assert!(direct_handle.compatible_with_account(Some("acc_openai_a")));
    assert!(!direct_handle.compatible_with_account(Some("acc_openai_b")));
    assert!(!direct_handle.compatible_with_account(None));
}

#[tokio::test]
async fn core_instance_id_and_cancel_cleanup_retry() {
    let profile = tempfile::tempdir().unwrap();
    let reg = isolated_registry(profile.path());

    // R8 P2-13: Both `list()` and `orchestration_get()` expose `core_instance_id` so Renderer
    // stores can reset monotonic revision ceilings after a Core restart!
    let list_resp = reg.list().unwrap();
    let orch_resp = reg.orchestration_get().unwrap();
    assert!(
        list_resp
            .core_instance_id
            .as_deref()
            .is_some_and(|s| s.starts_with("core-"))
    );
    assert_eq!(list_resp.core_instance_id, orch_resp.core_instance_id);

    // R8 P2-15: On cancel, if removing registration metadata fails, `login_id` MUST remain in
    // `pending_logins` so a subsequent retry succeeds cleanly once metadata persistence recovers!
    // Create an unverified account (`status: NeedsAuth`, `last_verified_at_ms: None`) just like
    // a freshly started CLI login before auth completes.
    let unverified = reg
        .add_omp(AddOmpRequest {
            label: "Cancel Retry Test".to_owned(),
            mode: OmpAddMode::Isolated,
        })
        .account
        .unwrap();
    let accounts_file = profile.path().join("accounts.json");
    let mut doc_json: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&accounts_file).unwrap()).unwrap();
    for entry in doc_json["accounts"].as_array_mut().unwrap() {
        if entry["id"] == unverified.id {
            entry["status"] = json!({ "state": "needs_auth" });
            entry["lastVerifiedAtMs"] = serde_json::Value::Null;
        }
    }
    let saved_bytes = serde_json::to_vec_pretty(&doc_json).unwrap();
    fs::write(&accounts_file, &saved_bytes).unwrap();
    let reg_reloaded = isolated_registry(profile.path());
    let unverified_dir = profile
        .path()
        .join("accounts")
        .join("omp")
        .join(&unverified.id);
    fs::create_dir_all(&unverified_dir).unwrap();
    let (exit_tx, _) = reg_reloaded.insert_pending_login_for_test(
        "login-r8-retry",
        &unverified.id,
        unverified_dir.clone(),
        None,
        None,
    );
    let _ = exit_tx.send(true);
    // Load into cache, then sabotage `accounts.json` by replacing it with a directory so `remove()` fails.
    assert!(reg_reloaded.get_account(&unverified.id).is_some());
    fs::remove_file(&accounts_file).unwrap();
    fs::create_dir(&accounts_file).unwrap();

    let first_cancel = reg_reloaded
        .add_cli_cancel_with_timeout("login-r8-retry", std::time::Duration::from_millis(200))
        .await;
    assert!(
        !first_cancel.ok,
        "cancel must fail when metadata removal fails"
    );
    assert!(
        unverified_dir.exists(),
        "profile dir must remain protected while metadata persists"
    );

    // Restore `accounts.json` and retry cancel with the SAME `loginId` -> MUST succeed (not `not_found`)!
    fs::remove_dir_all(&accounts_file).unwrap();
    fs::write(&accounts_file, &saved_bytes).unwrap();
    let retry_cancel = reg_reloaded
        .add_cli_cancel_with_timeout("login-r8-retry", std::time::Duration::from_millis(200))
        .await;
    assert!(
        retry_cancel.ok,
        "retry cancel must succeed after metadata recovery, got: {:?}",
        retry_cancel.error
    );
    assert!(reg_reloaded.get_account(&unverified.id).is_none());
}

#[tokio::test]
async fn sync_omp_ok_and_cancel_residual_cleanup() {
    let dir = tempfile::tempdir().unwrap();
    let reg = isolated_registry(dir.path());

    // 1. Create an isolated OMP account.
    let added = reg.add_omp(AddOmpRequest {
        label: "Isolated AWS OMP".to_owned(),
        mode: OmpAddMode::Isolated,
    });
    assert!(added.ok, "add_omp failed: {:?}", added.error);
    let omp_acct = added.account.unwrap();
    // 5. R9 P2-11: `sync_omp_models_for_account_detailed` distinguishes unmatched account (`matched=false`).
    let (matched_missing, updated_missing) = reg
        .sync_omp_models_for_account_detailed(
            Some("nonexistent-omp-id"),
            vec![super::types::AccountModelDescriptor {
                id: "claude-sonnet-4-6".to_owned(),
                name: "Claude Sonnet 4.6".to_owned(),
                provider: "anthropic".to_owned(),
                sub_provider: Some("anthropic".to_owned()),
                reasoning: true,
                context_window: Some(200_000),
                service_tiers: None,
                reasoning_efforts: Vec::new(),
                speed_modes: Vec::new(),
                aliases: Vec::new(),
            }],
        )
        .unwrap();
    assert!(!matched_missing && !updated_missing);
    let (matched_ok, updated_ok) = reg
        .sync_omp_models_for_account_detailed(
            Some(&omp_acct.id),
            vec![super::types::AccountModelDescriptor {
                id: "claude-sonnet-4-6".to_owned(),
                name: "Claude Sonnet 4.6".to_owned(),
                provider: "anthropic".to_owned(),
                sub_provider: Some("anthropic".to_owned()),
                reasoning: true,
                context_window: Some(200_000),
                service_tiers: None,
                reasoning_efforts: Vec::new(),
                speed_modes: Vec::new(),
                aliases: Vec::new(),
            }],
        )
        .unwrap();
    assert!(matched_ok && updated_ok);

    // 6. R9 P2-14: Fresh CLI login whose metadata was already removed on an earlier attempt still
    //    cleans up residual `account_dir` on `add_cli_cancel`!
    let ghost_id = "ghost-cli-r9";
    let ghost_dir = dir.path().join("accounts").join("claude").join(ghost_id);
    fs::create_dir_all(&ghost_dir).unwrap();
    fs::write(ghost_dir.join("partial-cred.json"), "{}").unwrap();
    let (exit_tx, _) = reg.insert_pending_login_for_test(
        "login-r9-ghost",
        ghost_id,
        ghost_dir.clone(),
        None,
        None,
    );
    let _ = exit_tx.send(true);
    let res = reg
        .add_cli_cancel_with_timeout("login-r9-ghost", std::time::Duration::from_millis(200))
        .await;
    assert!(
        res.ok,
        "residual cancel cleanup must succeed: {:?}",
        res.error
    );
    assert!(
        !ghost_dir.exists(),
        "R9 P2-14: residual profile dir MUST be deleted even after metadata was already removed"
    );
}

#[test]
fn codex_r16_b2a_removing_an_isolated_omp_account_keeps_an_open_tabs_saved_session_readable() {
    // R16 B2a: A restored background tab (never started) belongs to an isolated OMP account. Removing the account deletes
    // its profile, session files included, before main asks for the tab's saved conversation: it must still read it.
    let profile = tempfile::tempdir().unwrap();
    let reg = isolated_registry(profile.path());
    let added = reg.add_omp(AddOmpRequest {
        label: "OMP Isolated B2a".into(),
        mode: OmpAddMode::Isolated,
    });
    assert!(added.ok);
    let account = added.account.unwrap();
    let agent_dir = PathBuf::from(
        &reg.resolve_session(&account.id).unwrap().isolated_env["PI_CODING_AGENT_DIR"],
    );
    let sessions = agent_dir.join("sessions").join("--repo--");
    fs::create_dir_all(&sessions).unwrap();
    let file = sessions.join("2026-12-01_b2a.jsonl");
    let lines = [
        json!({"type": "session", "id": "b2a"}),
        json!({"type": "message", "message": {"role": "user", "content": "Remember codename VEGA"}}),
        json!({"type": "message", "message": {"role": "assistant", "content": "Stored VEGA."}}),
    ];
    fs::write(
        &file,
        lines.iter().map(|l| format!("{l}\n")).collect::<String>(),
    )
    .unwrap();
    let path = file.to_string_lossy().into_owned();
    crate::agent::ipc::keep_saved_session(path.clone());
    assert_eq!(crate::agent::ipc::saved_session_messages(&path).len(), 2);

    let removed = reg.remove(&account.id);
    assert!(removed.ok, "{:?}", removed.error);
    assert!(!file.exists(), "the isolated profile is still deleted");
    let messages = crate::agent::ipc::saved_session_messages(&path);
    assert_eq!(
        messages.len(),
        2,
        "the tab's conversation must survive the removal"
    );
    assert_eq!(messages[0]["content"], "Remember codename VEGA");
}

#[test]
fn codex_r16_b2a_b5_removing_an_isolated_omp_account_keeps_the_mail_its_tab_answered() {
    // R16 B2a × B5: The tab answered a worker mail (handoff A in front of the question, journaled by stock as a
    // top-level `custom_message` `momo.mail` row). After the account's profile is deleted, the saved conversation
    // `agent.persistedHistory` reads still holds that mail, not only the reply.
    let profile = tempfile::tempdir().unwrap();
    let reg = isolated_registry(profile.path());
    let added = reg.add_omp(AddOmpRequest {
        label: "OMP Isolated B2a B5".into(),
        mode: OmpAddMode::Isolated,
    });
    assert!(added.ok);
    let account = added.account.unwrap();
    let agent_dir = PathBuf::from(
        &reg.resolve_session(&account.id).unwrap().isolated_env["PI_CODING_AGENT_DIR"],
    );
    let sessions = agent_dir.join("sessions").join("--repo--");
    fs::create_dir_all(&sessions).unwrap();
    let file = sessions.join("2026-12-01_b2a_b5.jsonl");
    let mail = json!([{"type": "text", "text": "User: codename ALPHA\n\nCurrent user message:\n"},
        {"type": "text", "text": "<momo-mail>Which codename?</momo-mail>"}]);
    let lines = [
        json!({"type": "session", "id": "b2a-b5"}),
        json!({"type": "custom_message", "customType": "momo.mail", "content": mail, "display": true,
            "details": {"id": "mail-1"}}),
        json!({"type": "message", "message": {"role": "assistant", "content": "ALPHA."}}),
    ];
    fs::write(
        &file,
        lines.iter().map(|l| format!("{l}\n")).collect::<String>(),
    )
    .unwrap();
    let path = file.to_string_lossy().into_owned();
    crate::agent::ipc::keep_saved_session(path.clone());

    let removed = reg.remove(&account.id);
    assert!(removed.ok, "{:?}", removed.error);
    assert!(!file.exists(), "the isolated profile is still deleted");
    let messages = crate::agent::ipc::saved_session_messages(&path);
    assert_eq!(
        messages,
        vec![
            json!({"role": "custom", "customType": "momo.mail", "content": mail}),
            json!({"role": "assistant", "content": "ALPHA."}),
        ],
        "the mail and its reply must survive the removal"
    );
    // #781: and the report it journaled, which a switch of that tab takes as held.
    assert_eq!(
        crate::agent::ipc::saved_session_mail(&path).unwrap(),
        ["mail-1"]
    );
}

/// Writes a v1 `accounts.json` holding `extra` beside the registry's own accounts, as Momo up to v0.4.0 did.
fn write_v1_accounts_with(reg: &AccountRegistry, extra: serde_json::Value) {
    let mut doc: serde_json::Value =
        serde_json::from_slice(&fs::read(reg.accounts_file()).unwrap()).unwrap();
    doc["version"] = json!(1);
    doc["accounts"].as_array_mut().unwrap().push(extra);
    fs::write(
        reg.accounts_file(),
        serde_json::to_vec_pretty(&doc).unwrap(),
    )
    .unwrap();
}

/// The "OMP" account the removed v0.1 upgrade migration registered on its own (`existing_host`).
fn legacy_host_omp_account(id: &str) -> serde_json::Value {
    json!({
        "id": id,
        "kind": "omp",
        "backend": {"kind": "omp"},
        "label": "OMP",
        "enabled": true,
        "identity": {},
        "storageSpec": {"kind": "omp_profile", "isolated": false},
        "cachedModels": [
            {"id": "claude-opus-4-6", "name": "Claude Opus 4.6", "provider": "anthropic", "subProvider": "anthropic", "reasoning": true},
            {"id": "ompdesk-host-only", "name": "Host only", "provider": "openai-codex", "subProvider": "openai-codex", "reasoning": true}
        ],
        "status": {"state": "ready"},
        "createdAtMs": 1_796_152_398_246_u64,
        "updatedAtMs": 1_796_152_398_246_u64
    })
}

#[test]
fn legacy_host_omp_account_from_v1_store_is_dropped_with_its_roles_and_host_omp_untouched() {
    // #58: a populated host `~/.omp` (legacy ompdesk logins) and the v1 store the old migration left behind.
    let profile = tempfile::tempdir().unwrap();
    let host_home = tempfile::tempdir().unwrap();
    let agent_dir = host_home.path().join(".omp").join("agent");
    fs::create_dir_all(&agent_dir).unwrap();
    let host_files = [
        (
            "auth.json",
            r#"{"anthropic":{"type":"oauth","access":"host-only"}}"#,
        ),
        ("agent.db", "SQLite format 3\0legacy credentials"),
        ("models.json", r#"{"providers":{"openrouter":{}}}"#),
    ];
    for (name, body) in host_files {
        fs::write(agent_dir.join(name), body).unwrap();
    }

    let reg = AccountRegistry::new(profile.path())
        .with_discovery_env(empty_discovery_env())
        .with_host_home(host_home.path());
    let isolated = reg
        .add_omp(AddOmpRequest {
            label: "Work OMP".into(),
            mode: OmpAddMode::Isolated,
        })
        .account
        .unwrap();
    write_v1_accounts_with(&reg, legacy_host_omp_account("acc_legacy_host"));
    let orchestration = OrchestrationConfig {
        default_coordinator: Some(AccountModelRef {
            account_id: "acc_legacy_host".into(),
            model_id: "claude-opus-4-6".into(),
            sub_provider: Some("anthropic".into()),
            speed: Default::default(),
            effort: None,
        }),
        worker: Some(AccountModelRef {
            account_id: isolated.id.clone(),
            model_id: isolated.cached_models[0].id.clone(),
            sub_provider: isolated.cached_models[0].sub_provider.clone(),
            speed: Default::default(),
            effort: None,
        }),
        fallback: FallbackConfig {
            default_chain: vec![AccountModelRef {
                account_id: "acc_legacy_host".into(),
                model_id: "ompdesk-host-only".into(),
                sub_provider: None,
                speed: Default::default(),
                effort: None,
            }],
            ..FallbackConfig::default()
        },
        ..OrchestrationConfig::default()
    };
    fs::write(
        reg.orchestration_file(),
        serde_json::to_vec(&json!({"version": 1, "revision": 3, "config": orchestration})).unwrap(),
    )
    .unwrap();

    // What every reader sees without loading the registry (machine setup) already leaves it out.
    let readonly = AccountRegistry::load_accounts_readonly(profile.path());
    assert_eq!(
        readonly.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(),
        [isolated.id.as_str()]
    );

    // A launch of the fixed core: only the account the person added stays.
    let relaunched = AccountRegistry::new(profile.path())
        .with_discovery_env(empty_discovery_env())
        .with_host_home(host_home.path());
    let listed = relaunched.list().unwrap();
    assert_eq!(listed.accounts.len(), 1);
    assert_eq!(listed.accounts[0].id, isolated.id);
    assert!(relaunched.get_account("acc_legacy_host").is_none());
    assert!(relaunched.resolve_session("acc_legacy_host").is_err());
    assert!(relaunched.resolve_session(&isolated.id).is_ok());
    let models: Vec<_> = listed
        .accounts
        .iter()
        .flat_map(|a| a.cached_models.iter().map(|m| m.id.as_str()))
        .collect();
    assert!(
        !models.contains(&"ompdesk-host-only"),
        "host ~/.omp models stay hidden: {models:?}"
    );

    // Roles that named the dropped account are cleared; the person's own role stays.
    let orch = relaunched.orchestration_get().unwrap();
    assert!(orch.config.default_coordinator.is_none());
    assert!(orch.config.fallback.default_chain.is_empty());
    assert_eq!(orch.config.worker.unwrap().account_id, isolated.id);

    // The store is rewritten once as v2, and the host's ~/.omp is byte-for-byte what it was.
    let disk: serde_json::Value =
        serde_json::from_slice(&fs::read(relaunched.accounts_file()).unwrap()).unwrap();
    assert_eq!(disk["version"], json!(2));
    assert_eq!(disk["accounts"].as_array().unwrap().len(), 1);
    for (name, body) in host_files {
        assert_eq!(fs::read(agent_dir.join(name)).unwrap(), body.as_bytes());
    }
}

#[test]
fn only_legacy_host_omp_account_leaves_zero_accounts_and_no_omp_backend() {
    let profile = tempfile::tempdir().unwrap();
    let reg = AccountRegistry::new(profile.path()).with_discovery_env(empty_discovery_env());
    reg.ensure_initialized().unwrap();
    write_v1_accounts_with(&reg, legacy_host_omp_account("acc_legacy_only"));

    let relaunched = AccountRegistry::new(profile.path()).with_discovery_env(empty_discovery_env());
    assert!(relaunched.list().unwrap().accounts.is_empty());
    assert!(!relaunched.has_any_enabled_account());
    assert!(!relaunched.has_enabled_account_for(BackendId::Omp));
}

#[test]
fn existing_host_omp_account_chosen_in_v2_store_survives_relaunch() {
    // Choosing "existing host" in Settings › Accounts stays the person's explicit opt-in.
    let profile = tempfile::tempdir().unwrap();
    let reg = AccountRegistry::new(profile.path()).with_discovery_env(empty_discovery_env());
    let chosen = reg
        .add_omp(AddOmpRequest {
            label: "My host OMP".into(),
            mode: OmpAddMode::ExistingHost,
        })
        .account
        .unwrap();
    let disk: serde_json::Value =
        serde_json::from_slice(&fs::read(reg.accounts_file()).unwrap()).unwrap();
    assert_eq!(disk["version"], json!(2));

    let relaunched = AccountRegistry::new(profile.path()).with_discovery_env(empty_discovery_env());
    let listed = relaunched.list().unwrap();
    assert_eq!(listed.accounts.len(), 1);
    assert_eq!(listed.accounts[0].id, chosen.id);
    assert!(relaunched.has_enabled_account_for(BackendId::Omp));
}

#[tokio::test]
async fn claude_login_uses_account_keychain_status_and_rejects_expired_import() {
    let profile = tempfile::tempdir().unwrap();
    let bin = tempfile::tempdir().unwrap();
    let host = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    let script = r#"#!/bin/sh
case "$*" in
"auth login") printf '%s' "$HOME" > "$CLAUDE_CONFIG_DIR/login";;
"auth status --json")
    if [ "$HOME" = "$CLAUDE_CONFIG_DIR" ] || [ "$HOME" != "$(cat "$CLAUDE_CONFIG_DIR/login")" ]; then
        echo '{"loggedIn":false}'
    else
        echo '{"loggedIn":true,"email":"claude@example.invalid","subscriptionType":"max"}'
    fi;;
*) test -f "$CLAUDE_CONFIG_DIR/login" || exit 1
cat >/dev/null
echo '{"type":"assistant","message":{"content":[{"type":"text","text":"isolated reply"}]}}'
echo '{"type":"result","subtype":"success","session_id":"fixture"}';;
esac
"#;
    #[cfg(windows)]
    let script = "@echo off\r\nif \"%*\"==\"auth login\" (type nul > \"%CLAUDE_CONFIG_DIR%\\login\" & exit /b 0)\r\nif \"%*\"==\"auth status --json\" if \"%USERPROFILE%\"==\"%CLAUDE_CONFIG_DIR%\" (echo {\"loggedIn\":false}& exit /b 0)\r\nif \"%*\"==\"auth status --json\" (echo {\"loggedIn\":true,\"email\":\"claude@example.invalid\",\"subscriptionType\":\"max\"}& exit /b 0)\r\nif not exist \"%CLAUDE_CONFIG_DIR%\\login\" exit /b 1\r\necho {\"type\":\"assistant\",\"message\":{\"content\":[{\"type\":\"text\",\"text\":\"isolated reply\"}]}}\r\necho {\"type\":\"result\",\"subtype\":\"success\",\"session_id\":\"fixture\"}\r\n";
    let binary = create_fake_cli_bin(bin.path(), "claude", script);
    let mut env = empty_discovery_env();
    env.path_dirs.push(bin.path().into());
    let reg = Arc::new(
        isolated_registry(profile.path())
            .with_discovery_env(env.clone())
            .with_host_home(host.path()),
    );
    let request = |mode| AddCliStartRequest {
        backend: BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
        label: "Isolated".into(),
        mode,
    };
    let result = reg.add_cli_start(request(CliAddMode::FreshLogin)).await;
    let account = result.account.unwrap();
    assert_eq!(
        reg.get_account(&account.id).unwrap().status,
        AccountStatus::Ready
    );
    let dir =
        PathBuf::from(&reg.resolve_session(&account.id).unwrap().isolated_env["CLAUDE_CONFIG_DIR"]);
    assert!(dir.join("login").exists());
    assert!(!dir.join(".credentials.json").exists());
    assert_eq!(
        account.identity.email.as_deref(),
        Some("claude@example.invalid")
    );
    let verified = reg.verify(&account.id).await.account.unwrap();
    assert_eq!(
        serde_json::to_value(verified.identity).unwrap()["planTier"],
        "Max"
    );
    // Simulate a pre-metadata v2 registry. The first list can paint immediately;
    // the existing isolated login supplies the missing fields without opening an auth flow.
    let mut doc: serde_json::Value =
        serde_json::from_slice(&fs::read(reg.accounts_file()).unwrap()).unwrap();
    doc["accounts"][0]["identity"] = json!({});
    fs::write(reg.accounts_file(), doc.to_string()).unwrap();
    let reopened = Arc::new(isolated_registry(profile.path()).with_discovery_env(env));
    reopened.backfill_claude(&reopened.list().unwrap());
    tokio::time::timeout(std::time::Duration::from_secs(15), async {
        while reopened
            .get_account(&account.id)
            .unwrap()
            .identity
            .plan_tier
            .as_deref()
            != Some("Max")
        {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();

    assert_fixture_reply(
        &reg,
        &account,
        &ClaudeCliAdapter::with_binary(binary),
        profile.path(),
    )
    .await;
    fs::create_dir(host.path().join(".claude")).unwrap();
    fs::write(
        host.path().join(".claude/.credentials.json"),
        r#"{"claudeAiOauth":{"accessToken":"fixture","expiresAt":1}}"#,
    )
    .unwrap();
    let result = reg.add_cli_start(request(CliAddMode::ImportHost)).await;
    assert_eq!(result.account.unwrap().status, AccountStatus::NeedsAuth);
}

#[tokio::test]
async fn agy_sign_in_requires_the_initiators_code_and_authenticated_acp_session_list() {
    let profile = tempfile::tempdir().unwrap();
    let bin = tempfile::tempdir().unwrap();
    fake_signed_in_clis(bin.path());
    let mut env = empty_discovery_env();
    env.path_dirs.push(bin.path().into());
    let reg = Arc::new(
        isolated_registry(profile.path())
            .with_discovery_env(env)
            .with_host_home(profile.path()),
    );
    let result = reg
        .add_cli_start_for_caller(
            AddCliStartRequest {
                backend: BackendId::ProviderCli(ProviderCliKind::Antigravity),
                label: "Agy".into(),
                mode: CliAddMode::FreshLogin,
            },
            "paired-account:a",
        )
        .await;
    let id = result.login_id.unwrap();
    assert_eq!(result.status, "pending");
    assert!(
        reg.answer_cli_login(&id, "paired-account:b", "fixture-code")
            .await
            .is_err()
    );
    reg.answer_cli_login(&id, "paired-account:a", "fixture-code")
        .await
        .unwrap();
    let account = result.account.unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while reg.get_account(&account.id).unwrap().status != AccountStatus::Ready {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    assert!(reg.verify(&account.id).await.ok);
    let binary = bin
        .path()
        .join(if cfg!(windows) { "agy.cmd" } else { "agy" });
    assert_fixture_reply(
        &reg,
        &account,
        &AntigravityCliAdapter::with_binary(binary),
        profile.path(),
    )
    .await;
    // Neither an unrecognized version nor an old CLI proves a stored login has expired.
    for (output, reason) in [
        ("unknown", "recognizable version"),
        ("1.5.20", "1.5.21 or later"),
    ] {
        #[cfg(unix)]
        let script = format!("#!/bin/sh\necho {output}\n");
        #[cfg(windows)]
        let script = format!("@echo off\necho {output}\n");
        create_fake_cli_bin(bin.path(), "agy", &script);
        let result = reg.verify(&account.id).await;
        assert!(!result.ok);
        assert!(result.error.unwrap().contains(reason));
        assert_eq!(
            reg.get_account(&account.id).unwrap().status,
            AccountStatus::Ready
        );
        assert!(reg.vault().has_secret(&account.id));
    }
    // The vault still has a well-formed token, but agy now refuses authenticated requests.
    #[cfg(unix)]
    let refused = r#"#!/bin/sh
if [ "$*" = "--version" ]; then echo 1.5.21; exit 0; fi
read -r line && echo '{"id":1,"result":{"protocolVersion":1}}'
read -r line && echo '{"id":2,"error":{"code":-32000,"message":"Authentication required"}}'
"#;
    #[cfg(windows)]
    let refused = r#"@echo off
if "%*"=="--version" (echo 1.5.21& exit /b 0)
set /p req=
echo {"id":1,"result":{"protocolVersion":1}}
set /p req=
echo {"id":2,"error":{"code":-32000,"message":"Authentication required"}}
"#;
    create_fake_cli_bin(bin.path(), "agy", refused);
    assert!(reg.vault().has_secret(&account.id));
    assert_eq!(
        reg.verify(&account.id).await.account.unwrap().status,
        AccountStatus::NeedsAuth
    );
}

async fn assert_fixture_reply(
    reg: &Arc<AccountRegistry>,
    account: &super::RegisteredAccount,
    adapter: &dyn AgentAdapter,
    cwd: &std::path::Path,
) {
    use crate::agent::types::{AgentEvent, TurnFinishReason, TurnInput};
    let _lock = crate::TEST_LOCK.lock().await;
    struct Restore;
    impl Drop for Restore {
        fn drop(&mut self) {
            super::set_shared_registry_for_test(None);
        }
    }
    let _restore = Restore;
    super::set_shared_registry_for_test(Some(Arc::clone(reg)));
    let mut spec = SessionSpec::new("fixture-tab", cwd);
    spec.account_id = Some(account.id.clone());
    let mut session = adapter.start(spec).await.unwrap();
    let mut events = session.take_events().unwrap();
    adapter
        .send_turn(&session, TurnInput::text("hello"))
        .await
        .unwrap();
    let text = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        let mut text = String::new();
        let mut errors = Vec::new();
        while let Some(event) = events.recv().await {
            match event {
                AgentEvent::TextDelta { text: part, .. } => text.push_str(&part),
                AgentEvent::Error { code, message, .. } => errors.push((code, message)),
                AgentEvent::TurnFinished { reason, .. } => {
                    assert_eq!(reason, TurnFinishReason::Completed, "{errors:?}");
                    break;
                }
                _ => {}
            }
        }
        text
    })
    .await
    .unwrap();
    adapter.stop(&mut session).await.unwrap();
    assert_eq!(text, "isolated reply");
}

#[tokio::test]
async fn v2_identity_backfill_uses_only_each_ready_accounts_profile() {
    use base64::Engine;
    let profile = tempfile::tempdir().unwrap();
    let bin = tempfile::tempdir().unwrap();
    create_fake_cli_bin(bin.path(), "codex", "");
    let mut env = empty_discovery_env();
    env.path_dirs.push(bin.path().into());
    let reg = Arc::new(isolated_registry(profile.path()).with_discovery_env(env));
    let jwt = |claims: serde_json::Value| {
        format!(
            "e30.{}.fixture",
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(claims.to_string())
        )
    };
    let codex = jwt(
        json!({"email":"codex@example.invalid","https://api.openai.com/auth":{"chatgpt_plan_type":"plus"}}),
    );
    let google = jwt(json!({"email":"agy@example.invalid"}));
    let mut accounts = Vec::new();
    for (id, provider, file) in [
        ("one", "codex", Some(codex.as_str())),
        ("two", "codex", Some("bad")),
        ("three", "antigravity", None),
    ] {
        let rel = format!("{provider}/{id}");
        let dir = profile.path().join("accounts").join(&rel);
        fs::create_dir_all(&dir).unwrap();
        let mut storage = json!({"kind":"managed_cli_home","isolated":true,"relative_dir":rel,"env_var":"CODEX_HOME"});
        if let Some(token) = file {
            fs::write(
                dir.join("auth.json"),
                json!({"tokens":{"id_token":token}}).to_string(),
            )
            .unwrap();
        } else {
            storage["secret_ref"] = json!(id);
            storage["env_var"] = json!("ANTIGRAVITY_GEMINI_DIR");
            SecretVault::in_user_data(profile.path())
                .store(
                    id,
                    &json!({"token":{"access_token":"fixture"},"id_token":google}).to_string(),
                )
                .unwrap();
        }
        accounts.push(json!({"id":id,"kind":"provider_cli","backend":{"kind":"provider_cli","provider":provider},"label":id,"enabled":true,"storageSpec":storage,"status":{"state":"ready"},"createdAtMs":1,"updatedAtMs":1}));
    }
    // The synthetic host has a valid login. A missing managed auth file still yields no identity.
    let host = profile.path().join("fixture-host/.codex");
    fs::create_dir_all(&host).unwrap();
    fs::copy(
        profile.path().join("accounts/codex/one/auth.json"),
        host.join("auth.json"),
    )
    .unwrap();
    let mut wrong_dir = accounts[0].clone();
    wrong_dir["id"] = json!("four");
    accounts.push(wrong_dir);
    let mut missing = accounts[0].clone();
    missing["id"] = json!("five");
    missing["storageSpec"]["relative_dir"] = json!("codex/five");
    accounts.push(missing);
    fs::write(
        reg.accounts_file(),
        json!({"version":2,"revision":7,"accounts":accounts}).to_string(),
    )
    .unwrap();
    let list = reg.list().unwrap();
    assert_eq!(
        list.accounts[0].identity.email.as_deref(),
        Some("codex@example.invalid")
    );
    assert_eq!(list.accounts[1].identity, super::AccountIdentity::default());
    assert_eq!(
        list.accounts[2].identity.email.as_deref(),
        Some("agy@example.invalid")
    );
    let result =
        json!({"account":{"type":"chatgpt","email":"codex@example.invalid","planType":"pro"}});
    assert_eq!(list.accounts[3].identity, super::AccountIdentity::default());
    assert_eq!(list.accounts[4].identity, super::AccountIdentity::default());
    let managed = profile.path().join("accounts/codex/one");
    reg.codex_account_read("one", &managed.with_file_name("two"), &result);
    assert_eq!(
        reg.get_account("one")
            .unwrap()
            .identity
            .plan_tier
            .as_deref(),
        Some("Plus")
    );
    reg.codex_account_read("one", &managed, &result);
    reg.codex_account_read("one", &managed, &json!({"account":{"type":"apiKey"}}));
    let write_claims = |claims| {
        fs::write(
            managed.join("auth.json"),
            json!({"tokens":{"id_token":jwt(claims)}}).to_string(),
        )
        .unwrap();
    };
    write_claims(json!({"email":"codex@example.invalid"}));
    let verified = reg.verify("one").await.account.unwrap();
    assert_eq!(verified.status, AccountStatus::Ready);
    assert_eq!(verified.identity.plan_tier.as_deref(), Some("Pro"));
    let disk = fs::read_to_string(reg.accounts_file()).unwrap();
    assert!(!disk.contains(&codex) && !disk.contains(&google));
    let doc: serde_json::Value = serde_json::from_str(&disk).unwrap();
    assert_eq!(doc["accounts"][0]["identity"]["planTier"], "Pro");
    assert!(doc["accounts"][2]["identity"]["planTier"].is_null());
    write_claims(json!({"email":"other@example.invalid"}));
    assert!(
        reg.verify("one")
            .await
            .account
            .unwrap()
            .identity
            .plan_tier
            .is_none()
    );
}

#[cfg(unix)]
#[tokio::test]
async fn isolated_cli_catalogs_replace_seed_keep_tiers_and_survive_failure() {
    use super::types::ModelsSource;
    let profile = tempfile::tempdir().unwrap();
    let bin = tempfile::tempdir().unwrap();
    let mut env = empty_discovery_env();
    env.path_dirs.push(bin.path().into());
    let registry = Arc::new(isolated_registry(profile.path()).with_discovery_env(env));
    let fixtures = [
        (
            "agy",
            "antigravity",
            "ANTIGRAVITY_GEMINI_DIR",
            r#"test "$AGY_CLI_FORCE_FILE_TOKEN_STORAGE" = true && test "$ANTIGRAVITY_GEMINI_DIR" != "$HOME/.gemini" && test "$2" = --gemini-dir && test "$3" = "$ANTIGRAVITY_GEMINI_DIR" && test -s "$ANTIGRAVITY_GEMINI_DIR/antigravity-cli/antigravity-oauth-token" && test "$1" = acp || exit 2
test -d "$ANTIGRAVITY_GEMINI_DIR/antigravity-cli/conversations" || exit 2
read -r req && echo '{"id":1,"result":{"protocolVersion":1}}'
read -r req && echo '{"id":2,"result":{"models":{"availableModels":[{"modelId":"gemini-4-neon","name":"Gemini 4 Neon"}]}}}'"#,
            "gemini-4-neon",
        ),
        (
            "codex",
            "codex",
            "CODEX_HOME",
            r#"test "$CODEX_HOME" != "$HOME" && test "$1" = app-server || exit 2
read -r req && echo '{"id":1,"result":{}}'
read -r notice && read -r req && echo '{"id":2,"result":{"data":[{"id":"future","model":"future","displayName":"Future","supportedReasoningEfforts":[{"reasoningEffort":"high"}],"serviceTiers":[{"id":"priority"},{"id":"ultrafast"}]}],"nextCursor":null}}'"#,
            "future",
        ),
        (
            "claude",
            "claude_code",
            "CLAUDE_CONFIG_DIR",
            r#"test "$CLAUDE_CONFIG_DIR" -ef . && test "$1" = --print || exit 2
read -r req && echo '{"type":"control_response","response":{"request_id":"catalog","response":{"models":[{"value":"next","displayName":"Next","supportedEffortLevels":["high"],"supportsFastMode":true}]}}}'"#,
            "next",
        ),
    ];
    let mut records = Vec::new();
    for (binary, provider, var, script, _) in fixtures {
        let rel = format!("{provider}/fixture");
        fs::create_dir_all(profile.path().join("accounts").join(&rel)).unwrap();
        // agy can write its version to stderr even when the probe succeeds.
        let version = if binary == "agy" {
            r#"test "$AGY_CLI_DISABLE_AUTO_UPDATE" = true || exit 9; echo 1.5.21 >&2"#
        } else {
            "echo 1.5.21"
        };
        create_fake_cli_bin(
            bin.path(),
            binary,
            &format!(
                "#!/bin/sh\nif [ \"$1\" = --version ]; then {version}; exit 0; fi\nif [ \"$1\" = acp ]; then echo run >> ../counter; else echo run >> counter; fi\n{script}\n"
            ),
        );
        records.push(json!({"id":provider,"kind":"provider_cli","backend":{"kind":"provider_cli","provider":provider},"label":provider,"enabled":true,"storageSpec":{"kind":"managed_cli_home","isolated":true,"relative_dir":rel,"env_var":var,"secret_ref":provider},"status":{"state":"ready"},"createdAtMs":1,"updatedAtMs":1,"cachedModels":[{"id":"retired","name":"Retired","provider":provider}]}));
    }
    registry
        .vault()
        .store("antigravity", r#"{"token":{"access_token":"fixture"}}"#)
        .unwrap();
    fs::write(
        registry.accounts_file(),
        json!({"version":2,"revision":0,"accounts":records}).to_string(),
    )
    .unwrap();
    for (binary, id, _, _, expected) in fixtures {
        let before = registry.get_account(id).unwrap();
        registry.revalidate_catalogs(&[before]);
        let mut rx = registry.start_catalog(id.into(), true);
        assert_eq!(
            *rx.wait_for(Option::is_some).await.unwrap(),
            Some(Ok(())),
            "{binary} initial catalog"
        );
        let account = registry.get_account(id).unwrap();
        assert_eq!(account.catalog.models_source, ModelsSource::Live);
        assert_eq!(
            account.catalog.models_cli_version.as_deref(),
            Some("1.5.21")
        );
        assert_eq!(account.cached_models.len(), 1);
        let model = &account.cached_models[0];
        assert_eq!(model.id, expected);
        if binary != "agy" {
            assert_eq!(model.reasoning_efforts, ["high"]);
            assert!(
                model
                    .speed_modes
                    .contains(&crate::agent::speed::SpeedMode::Fast)
            );
        }
        if binary == "codex" {
            assert!(
                model
                    .speed_modes
                    .contains(&crate::agent::speed::SpeedMode::Ultrafast)
            );
        }
        let dir = profile.path().join("accounts").join(id).join("fixture");
        assert_eq!(fs::read_to_string(dir.join("counter")).unwrap(), "run\n");
        assert!(
            !dir.join(".gemini/antigravity-cli/antigravity-oauth-token")
                .exists()
        );
        let mut fresh = registry.start_catalog(id.into(), false);
        assert_eq!(
            *fresh.wait_for(Option::is_some).await.unwrap(),
            Some(Ok(())),
            "{binary} unchanged CLI"
        );
        assert_eq!(fs::read_to_string(dir.join("counter")).unwrap(), "run\n");
        // The updater bypasses even a fresh stamp (a shim can report the same
        // version). Duplicate updates before discovery starts share one job.
        registry.refresh_updated_cli(account.backend);
        registry.refresh_updated_cli(account.backend);
        let mut joined = registry.start_catalog(id.into(), false);
        assert_eq!(
            *joined.wait_for(Option::is_some).await.unwrap(),
            Some(Ok(()))
        );
        assert_eq!(
            fs::read_to_string(dir.join("counter")).unwrap(),
            "run\nrun\n"
        );
        let script = fs::read_to_string(bin.path().join(binary))
            .unwrap()
            .replace("echo 1.5.21", "echo 1.6.0");
        create_fake_cli_bin(bin.path(), binary, &script);
        let mut changed = registry.start_catalog(id.into(), false);
        assert_eq!(
            *changed.wait_for(Option::is_some).await.unwrap(),
            Some(Ok(())),
            "{binary} updated CLI"
        );
        let account = registry.get_account(id).unwrap();
        assert_eq!(account.catalog.models_cli_version.as_deref(), Some("1.6.0"));
        assert_eq!(
            fs::read_to_string(dir.join("counter")).unwrap(),
            "run\nrun\nrun\n"
        );
        create_fake_cli_bin(bin.path(), binary, "#!/bin/sh\nexit 1\n");
        let mut rx = registry.start_catalog(id.into(), true);
        assert!(
            rx.wait_for(Option::is_some)
                .await
                .unwrap()
                .as_ref()
                .unwrap()
                .is_err()
        );
        assert_eq!(registry.get_account(id).unwrap(), account);
    }
}

/// A fresh snapshot and an unchanged CLI version used to suppress this probe indefinitely between picker opens.
#[cfg(unix)]
#[tokio::test]
async fn newer_codex_cache_revalidates_a_live_catalog_before_its_ttl() {
    let profile = tempfile::tempdir().unwrap();
    let bin = tempfile::tempdir().unwrap();
    let mut env = empty_discovery_env();
    env.path_dirs.push(bin.path().into());
    let reg = Arc::new(isolated_registry(profile.path()).with_discovery_env(env));
    let home = profile.path().join("accounts/codex/fixture");
    fs::create_dir_all(&home).unwrap();
    let refreshed = crate::agent::journal::now_unix_ms() - 5_000;
    fs::write(reg.accounts_file(), json!({"version":2,"revision":1,"accounts":[{
        "id":"fixture","kind":"provider_cli","backend":{"kind":"provider_cli","provider":"codex"},
        "label":"Codex","enabled":true,"status":{"state":"ready"},"createdAtMs":1,"updatedAtMs":1,
        "storageSpec":{"kind":"managed_cli_home","isolated":true,"relative_dir":"codex/fixture","env_var":"CODEX_HOME"},
        "modelsSource":"live","modelsCliVersion":"1.5.21","modelsRefreshedAt":refreshed,
        "cachedModels":[{"id":"previous","name":"Previous","provider":"openai-codex"}]
    }]}).to_string()).unwrap();
    let cache = home.join("models_cache.json");
    fs::write(&cache, r#"{"models":[{"slug":"gpt-6.3-astra","display_name":"Astra","visibility":"list","context_window":200000}]}"#).unwrap();
    create_fake_cli_bin(
        bin.path(),
        "codex",
        r#"#!/bin/sh
if [ "$1" = --version ]; then echo 1.5.21; exit 0; fi
test "$1" = app-server || exit 2
read -r req && echo '{"id":1,"result":{}}'
read -r notice && read -r req && echo '{"id":2,"result":{"data":[{"id":"gpt-6.3-astra","model":"gpt-6.3-astra","displayName":"Astra"}],"nextCursor":null}}'
"#,
    );
    let set_modified = |ms| {
        fs::File::options()
            .write(true)
            .open(&cache)
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH + Duration::from_millis(ms))
            .unwrap()
    };
    set_modified(refreshed);
    let mut job = reg.start_catalog("fixture".into(), false);
    assert_eq!(*job.wait_for(Option::is_some).await.unwrap(), Some(Ok(())));
    assert_eq!(
        reg.get_account("fixture").unwrap().cached_models[0].id,
        "previous"
    );

    // Native startup must probe without a picker or a legacy accounts.subscribe client.
    let (events, _frames, mut rx) = crate::server::Events::capture();
    set_modified(refreshed + 1000);
    reg.watch_desktop_catalogs(events);
    tokio::time::timeout(Duration::from_secs(10), rx.recv())
        .await
        .expect("startup model discovery")
        .expect("desktop invalidation");
    let first = reg.get_account("fixture").unwrap();
    assert_eq!(first.cached_models[0].id, "gpt-6.3-astra");
    assert!(first.catalog.models_refreshed_at.unwrap() > refreshed);
    let revision = reg.list().unwrap().revision;

    // Advance only Tokio's timer. With the same CLI and an unchanged cache,
    // the fresh startup timestamp must not postpone this tick to 30 minutes.
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(15 * 60)).await;
    tokio::time::resume();
    tokio::time::timeout(Duration::from_secs(10), rx.recv())
        .await
        .expect("background model discovery")
        .expect("desktop invalidation");
    let account = reg.get_account("fixture").unwrap();
    assert_eq!(account.cached_models.len(), 1);
    assert_eq!(account.cached_models[0].id, "gpt-6.3-astra");
    assert_eq!(account.cached_models[0].context_window, Some(200_000));
    assert!(reg.list().unwrap().revision > revision);
    assert_eq!(
        isolated_registry(profile.path()).get_account("fixture"),
        Some(account)
    );
}

#[tokio::test]
async fn direct_accounts_read_their_endpoint_and_credentials() {
    use DirectApiProvider::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    for provider in [OpenAi, Anthropic, Google, OpenRouter, OpenAiCompatible] {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let path = if provider == Google { "/v1beta" } else { "/v1" };
        let base = format!("http://{}{path}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut data = Vec::new();
            while !data.ends_with(b"\r\n\r\n") {
                data.push(socket.read_u8().await.unwrap());
            }
            let request = String::from_utf8(data).unwrap().to_lowercase();
            assert!(request.starts_with(&format!("get {path}/models ")));
            let header = match provider {
                Google => "x-goog-api-key: fixture",
                Anthropic => "x-api-key: fixture",
                _ => "authorization: bearer fixture",
            };
            assert!(request.contains(header));
            let body = if provider == Google {
                r#"{"models":[{"name":"models/new","displayName":"New","inputTokenLimit":123}]}"#
            } else {
                r#"{"data":[{"id":"new","context_length":123}]}"#
            };
            socket
                .write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .as_bytes(),
                )
                .await
                .unwrap();
        });
        let rows = super::live::direct(provider, Some(&base), Some("fixture".into()))
            .await
            .unwrap();
        server.await.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, "new");
        assert_eq!(rows[0].context_window, Some(123));
    }
}

#[tokio::test]
async fn catalog_shared_omp_refresh_preserves_session_models() {
    use super::types::AccountModelDescriptor;
    let profile = tempfile::tempdir().unwrap();
    let registry = Arc::new(isolated_registry(profile.path()));
    let added = registry
        .add_omp(AddOmpRequest {
            label: "Shared OMP".into(),
            mode: OmpAddMode::ExistingHost,
        })
        .account
        .unwrap();
    // An unbound host session supplies the shared account's catalog.
    let _session = registry.hold_omp_catalog(None);
    assert!(
        registry
            .sync_omp_models_for_account(
                Some(&added.id),
                vec![AccountModelDescriptor {
                    id: "claude-sonnet-4-6".to_owned(),
                    name: "Claude Sonnet 4.6".to_owned(),
                    provider: "omp".to_owned(),
                    sub_provider: Some("anthropic".to_owned()),
                    reasoning: true,
                    context_window: Some(200_000),
                    service_tiers: None,
                    reasoning_efforts: Vec::new(),
                    speed_modes: Vec::new(),
                    aliases: Vec::new(),
                }],
            )
            .unwrap()
    );
    let account = registry.get_account(&added.id).unwrap();
    let mut job = registry.start_catalog(account.id.clone(), true);
    let result = tokio::time::timeout(Duration::from_secs(2), job.wait_for(Option::is_some))
        .await
        .unwrap()
        .unwrap()
        .clone()
        .unwrap();
    assert_eq!(result, Ok(()));
    assert_eq!(registry.get_account(&account.id).unwrap(), account);
}

/// Deleting every account and adding the host OMP account again left it on its one fallback model: no tab binds to it
/// by itself (each had an account before), so no host session ever read its catalog. The host's omp is asked instead,
/// a Refresh (`accounts.verify({modelsOnly: true})`, a forced catalog job) asks it again, and once a running session
/// supplies the catalog no probe replaces it until the last such session leaves.
#[cfg(unix)]
#[tokio::test]
async fn catalog_shared_omp_without_a_session_asks_the_host_omp_in_the_host_home() {
    use super::types::{AccountModelDescriptor, ModelsSource};
    let profile = tempfile::tempdir().unwrap();
    let bin = tempfile::tempdir().unwrap();
    let host_home = profile.path().join("fixture-host");
    fs::create_dir_all(&host_home).unwrap();
    let answer = host_home.join("answer.json");
    let calls = host_home.join("calls");
    create_fake_cli_bin(
        bin.path(),
        "omp",
        &format!(
            "#!/bin/sh\ntest \"$PWD\" -ef \"{home}\" || exit 3\nif [ \"$1\" = --version ]; then echo 19.4.1; exit 0; fi\ntest \"$1 $2\" = \"models refresh\" || exit 4\necho run >> \"{calls}\"\ncat \"{answer}\"\n",
            home = host_home.display(),
            calls = calls.display(),
            answer = answer.display(),
        ),
    );
    let set_answer = |ids: &[(&str, &str)]| {
        let models: Vec<_> = ids
            .iter()
            .map(|(id, provider)| json!({"id": id, "provider": provider}))
            .collect();
        fs::write(&answer, json!({ "models": models }).to_string()).unwrap();
    };
    let mut env = empty_discovery_env();
    env.path_dirs.push(bin.path().into());
    let registry = Arc::new(isolated_registry(profile.path()).with_discovery_env(env));
    let added = registry
        .add_omp(AddOmpRequest {
            label: "Shared OMP".into(),
            mode: OmpAddMode::ExistingHost,
        })
        .account
        .unwrap();
    assert_eq!(added.catalog.models_source, ModelsSource::Fallback);
    let run = |force: bool| {
        let registry = registry.clone();
        let id = added.id.clone();
        async move {
            let mut job = registry.start_catalog(id, force);
            tokio::time::timeout(Duration::from_secs(10), job.wait_for(Option::is_some))
                .await
                .unwrap()
                .unwrap()
                .clone()
                .unwrap()
        }
    };
    let ids = || {
        registry
            .get_account(&added.id)
            .unwrap()
            .cached_models
            .iter()
            .map(|m| m.id.clone())
            .collect::<Vec<_>>()
    };
    let probes = || {
        fs::read_to_string(&calls)
            .unwrap_or_default()
            .lines()
            .count()
    };

    set_answer(&[("claude-opus-5-5", "anthropic"), ("gpt-6.2", "openai")]);
    assert_eq!(run(false).await, Ok(()));
    let account = registry.get_account(&added.id).unwrap();
    assert_eq!(account.catalog.models_source, ModelsSource::Live);
    assert!(!account.catalog.models_from_session);
    assert_eq!(ids(), ["claude-opus-5-5", "gpt-6.2"]);
    assert_eq!(probes(), 1);

    // The host's omp now lists another model: a Refresh asks it again and shows it.
    set_answer(&[("claude-opus-5-5", "anthropic"), ("gpt-6.3", "openai")]);
    assert_eq!(run(true).await, Ok(()));
    assert_eq!(ids(), ["claude-opus-5-5", "gpt-6.3"]);
    assert_eq!(probes(), 2);

    // A running session reads its catalog (its extensions' models too): no probe, forced or not, replaces it.
    let first = registry.hold_omp_catalog(Some(added.id.clone()));
    let second = registry.hold_omp_catalog(Some(added.id.clone()));
    assert!(
        registry
            .sync_omp_models_for_account(
                Some(&added.id),
                vec![AccountModelDescriptor {
                    id: "ext-model".to_owned(),
                    name: "Extension Model".to_owned(),
                    provider: "omp".to_owned(),
                    sub_provider: Some("ext".to_owned()),
                    reasoning: false,
                    context_window: None,
                    service_tiers: None,
                    reasoning_efforts: Vec::new(),
                    speed_modes: Vec::new(),
                    aliases: Vec::new(),
                }],
            )
            .unwrap()
    );
    assert!(
        registry
            .get_account(&added.id)
            .unwrap()
            .catalog
            .models_from_session
    );
    assert_eq!(run(true).await, Ok(()));
    assert_eq!(ids(), ["ext-model"]);
    assert_eq!(probes(), 2);
    drop(first);
    assert_eq!(run(true).await, Ok(()));
    assert_eq!(probes(), 2);
    drop(second);
    let _other = registry.hold_omp_catalog(Some("other".into()));
    assert_eq!(run(false).await, Ok(()));
    assert_eq!(probes(), 2);

    // A manual refresh after the last session closed really asks stock. If it fails,
    // the earlier session's catalog and its provenance are still intact for the retry.
    set_answer(&[]);
    assert!(run(true).await.is_err());
    assert_eq!(ids(), ["ext-model"]);
    assert_eq!(probes(), 3);
    set_answer(&[("new-gemini", "google")]);
    assert_eq!(run(true).await, Ok(()));
    assert_eq!(probes(), 4);
    assert_eq!(ids(), ["new-gemini"]);
    assert!(
        !registry
            .get_account(&added.id)
            .unwrap()
            .catalog
            .models_from_session
    );
}

#[tokio::test]
async fn catalog_forced_join_retries_a_changed_account() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let profile = tempfile::tempdir().unwrap();
    let registry = Arc::new(isolated_registry(profile.path()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let account = registry
        .add_api(AddApiRequest {
            backend: BackendId::DirectApi(DirectApiProvider::OpenAiCompatible),
            label: "Original".into(),
            api_key: String::new(),
            custom_base_url: Some(format!("http://{}/v1", listener.local_addr().unwrap())),
        })
        .account
        .unwrap();
    let mut first = registry.start_catalog(account.id.clone(), false);
    let (socket, _) = listener.accept().await.unwrap();
    let mut joined = registry.start_catalog(account.id.clone(), true);
    tokio::time::sleep(Duration::from_millis(2)).await;
    assert!(
        registry
            .update(UpdateAccountRequest {
                id: account.id.clone(),
                label: Some("Renamed".into()),
                enabled: None,
                custom_base_url: None,
            })
            .ok
    );
    async fn respond(mut socket: tokio::net::TcpStream, id: &str) {
        let mut data = Vec::new();
        while !data.ends_with(b"\r\n\r\n") {
            data.push(socket.read_u8().await.unwrap());
        }
        let body = json!({"data":[{"id":id}]}).to_string();
        socket
            .write_all(
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .as_bytes(),
            )
            .await
            .unwrap();
    }
    respond(socket, "obsolete").await;
    let server =
        tokio::spawn(async move { respond(listener.accept().await.unwrap().0, "current").await });
    assert_eq!(
        first.wait_for(Option::is_some).await.unwrap().clone(),
        Some(Ok(()))
    );
    assert_eq!(
        joined.wait_for(Option::is_some).await.unwrap().clone(),
        Some(Ok(()))
    );
    server.await.unwrap();
    assert_eq!(
        registry.get_account(&account.id).unwrap().cached_models[0].id,
        "current"
    );
}

#[test]
fn paired_codex_reads_only_the_printed_device_code() {
    assert_eq!(
        super::store::codex_device_code("\x1b[94mABCD-12345\x1b[0m"),
        Some("ABCD-12345")
    );
    assert_eq!(super::store::codex_device_code("a token ABCD-12345"), None);
}

/// What a remote sign-in's scanner forwards from `output`: the links it sends and the device code it keeps.
async fn scan_remote_login(kind: ProviderCliKind, output: &str) -> (Vec<String>, Option<String>) {
    let (tx, mut rx) = tokio::sync::mpsc::channel(8);
    let code = Arc::new(std::sync::Mutex::new(None));
    super::store::scan_stream_for_url(output.as_bytes(), tx, kind, true, Arc::clone(&code)).await;
    let mut links = Vec::new();
    while let Ok(link) = rx.try_recv() {
        links.push(link);
    }
    let code = code.lock().unwrap().clone();
    (links, code)
}

#[tokio::test]
async fn remote_codex_sign_in_forwards_only_trusted_device_prompts() {
    use super::store::allowed_login_link;
    let codex = ProviderCliKind::Codex;

    // ChatGPT's device flow: the fixed page, its code on the line after the prompt; nothing else passes.
    let (links, code) = scan_remote_login(
        codex,
        "Open https://auth.openai.com/codex/device\nEnter this one-time code\n\x1b[94mABCD-12345\x1b[0m\n",
    )
    .await;
    assert_eq!(links, ["https://auth.openai.com/codex/device"]);
    assert_eq!(code.as_deref(), Some("ABCD-12345"));
    for raw in [
        "https://evil.example/codex/device",
        "https://auth.openai.com/oauth/authorize",
        "https://auth.openai.com:8443/codex/device",
        "https://user@auth.openai.com/codex/device",
        "http://auth.openai.com/codex/device",
    ] {
        assert!(!allowed_login_link(raw, codex), "{raw}");
    }
}

#[tokio::test]
async fn remote_claude_sign_in_accepts_the_console_origin_only() {
    use super::store::allowed_login_link;
    let claude = ProviderCliKind::ClaudeCode;
    let console = "https://platform.claude.com/oauth/authorize?code=true&client_id=c&response_type=code&redirect_uri=https%3A%2F%2Fplatform.claude.com%2Foauth%2Fcode%2Fcallback&scope=org%3Acreate_api_key&state=s";
    let (links, _) = scan_remote_login(
        claude,
        &format!("Browser didn't open? Use the url below to sign in (c to copy)\n\n{console}\n"),
    )
    .await;
    assert_eq!(links, [console]);
    for raw in [
        "https://claude.ai/oauth/authorize?code=true",
        "https://claude.com/cai/oauth/authorize?code=true",
    ] {
        assert!(allowed_login_link(raw, claude), "{raw}");
    }
    for raw in [
        "https://evil.platform.claude.com/oauth/authorize",
        "https://platform.claude.com.evil.example/oauth/authorize",
        "https://platform.claude.com/cai/oauth/authorize",
        "https://platform.claude.com/settings/keys",
        "https://platform.claude.com:8443/oauth/authorize",
        "https://console.anthropic.com/oauth/authorize",
        "http://platform.claude.com/oauth/authorize",
        "https://platform.claude.com/oauth/authorize?redirect_uri=http%3A%2F%2Flocalhost%3A1%2Fcallback",
    ] {
        assert!(!allowed_login_link(raw, claude), "{raw}");
    }
}

#[tokio::test]
async fn paired_cli_sign_in_uses_device_auth_or_manual_code_and_separates_owners() {
    let profile = tempfile::tempdir().unwrap();
    let bin = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    let scripts = [
        (
            "codex",
            r#"#!/bin/sh
test "$*" = "--version" && { echo "1.2.3"; exit 0; }
test -n "$BROWSER" && test "$*" = "login --device-auth" || exit 1
echo 'https://auth.openai.com/codex/device'
echo 'Enter this one-time code'
echo 'DEMO-CODE'
sleep 30
"#,
        ),
        (
            "claude",
            r#"#!/bin/sh
test "$*" = "auth status --json" && { echo '{"loggedIn":true}'; exit 0; }
test "$*" = "--version" && { echo "2.1.330"; exit 0; }
test -n "$BROWSER" && test "$*" = "auth login" || exit 1
echo 'https://claude.ai/oauth/authorize'
read -r code && test "$code" = "fixture"
"#,
        ),
    ];
    #[cfg(windows)]
    let scripts = [
        (
            "codex",
            "@echo off\r\nif \"%*\"==\"--version\" (echo 1.2.3& exit /b 0)\r\nif not \"%*\"==\"login --device-auth\" exit /b 1\r\nif \"%BROWSER%\"==\"\" exit /b 1\r\necho https://auth.openai.com/codex/device\r\necho Enter this one-time code\r\necho DEMO-CODE\r\nping -n 30 127.0.0.1 >nul\r\n",
        ),
        (
            "claude",
            "@echo off\r\nif \"%*\"==\"--version\" (echo 2.1.330& exit /b 0)\r\nif \"%*\"==\"auth status --json\" (echo {\"loggedIn\":true}& exit /b 0)\r\nif \"%BROWSER%\"==\"\" exit /b 1\r\necho https://claude.ai/oauth/authorize\r\nset /p code=\r\nif \"%code%\"==\"fixture\" exit /b 0\r\nexit /b 1\r\n",
        ),
    ];
    for (name, script) in scripts {
        create_fake_cli_bin(bin.path(), name, script);
    }
    let mut env = empty_discovery_env();
    env.path_dirs.push(bin.path().into());
    let reg = Arc::new(isolated_registry(profile.path()).with_discovery_env(env));
    let owner = "paired-account:mini";
    for kind in [ProviderCliKind::Codex, ProviderCliKind::ClaudeCode] {
        let res = reg
            .add_cli_start_for_caller(
                AddCliStartRequest {
                    label: "Remote".into(),
                    mode: CliAddMode::FreshLogin,
                    backend: BackendId::ProviderCli(kind),
                },
                owner,
            )
            .await;
        let id = res.login_id.unwrap();
        assert_eq!(res.status, "pending");
        assert!(reg.cli_login_status_for_caller(&id, "local").is_err());
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                let st = reg.cli_login_status_for_caller(&id, owner).unwrap();
                if st.auth_url.is_some()
                    && (kind != ProviderCliKind::Codex
                        || st.device_code.as_deref() == Some("DEMO-CODE"))
                {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        if kind == ProviderCliKind::Codex {
            assert!(reg.add_cli_cancel(&id).await.ok);
        } else {
            reg.answer_cli_login(&id, owner, "fixture").await.unwrap();
            tokio::time::timeout(std::time::Duration::from_secs(10), async {
                while reg.cli_login_status_for_caller(&id, owner).unwrap().status == "pending" {
                    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                }
            })
            .await
            .unwrap();
            assert_eq!(
                reg.cli_login_status_for_caller(&id, owner).unwrap().status,
                "completed"
            );
            let account_id = res.account.unwrap().id;
            let renewed = reg.reauthenticate(&account_id, owner).await.unwrap();
            assert_eq!(renewed.account.unwrap().id, account_id);
            assert!(reg.reauthenticate(&account_id, owner).await.is_err());
            assert!(reg.add_cli_cancel(&renewed.login_id.unwrap()).await.ok);
            assert_eq!(
                reg.get_account(&account_id).unwrap().status,
                AccountStatus::Ready
            );
        }
    }
}

#[test]
fn only_this_computers_windows_own_a_local_sign_in() {
    let caller = |key: &str, device: Option<&str>, conn: Option<&str>| Caller {
        key: key.into(),
        window: None,
        conn_id: conn.map(Into::into),
        device_id: device.map(Into::into),
        schedule_reservation_id: None,
        native_window: None,
    };
    let owner = super::ipc::caller_login_owner;
    assert_eq!(owner(&caller("w1", None, None)), "local");
    assert_eq!(
        owner(&caller("paired-account:mini", Some("mini"), None)),
        "paired-account:mini"
    );
    assert_eq!(
        owner(&caller("c7", Some("phone"), Some("7"))),
        "device:phone"
    );
    assert_eq!(owner(&caller("c7", None, Some("7"))), "conn:7");
}

#[test]
fn a_remote_sign_in_opens_no_browser_here_and_a_local_one_is_left_alone() {
    use super::store::{CliLoginLaunch, INERT_BROWSER_ENV, cli_login_launch};
    let kinds = [
        ProviderCliKind::ClaudeCode,
        ProviderCliKind::Codex,
        ProviderCliKind::Antigravity,
    ];
    for windows in [false, true] {
        let inert = if windows {
            r"C:\Program Files\Momo\momo-core.exe"
        } else {
            "/usr/bin/true"
        };
        for kind in kinds {
            let local = cli_login_launch(kind, false, windows, inert);
            assert!(local.env.is_empty(), "{kind} local env: {:?}", local.env);
            let remote = cli_login_launch(kind, true, windows, inert);
            let mut env = BTreeMap::from([
                ("BROWSER".to_owned(), inert.to_owned()),
                ("NO_COLOR".to_owned(), "1".to_owned()),
            ]);
            if windows {
                env.insert(INERT_BROWSER_ENV.into(), "1".into());
            }
            if kind == ProviderCliKind::Antigravity {
                env.insert("SSH_CONNECTION".into(), "127.0.0.1 0 127.0.0.1 0".into());
            }
            let args: &[&str] = match kind {
                ProviderCliKind::ClaudeCode => &["auth", "login"],
                ProviderCliKind::Codex => &["login", "--device-auth"],
                _ => &["acp", "--login"],
            };
            assert_eq!(
                remote,
                CliLoginLaunch {
                    args: args.iter().map(|a| (*a).to_owned()).collect(),
                    env,
                },
                "{kind} windows={windows}"
            );
            for launch in [&local, &remote] {
                assert!(!launch.env.contains_key("HOME"));
                assert!(!launch.env.contains_key("USERPROFILE"));
            }
        }
        assert_eq!(
            cli_login_launch(ProviderCliKind::Codex, false, windows, inert).args,
            ["login"]
        );
    }
}

#[test]
fn the_inert_browser_answers_only_a_lone_url_under_its_marker() {
    use super::store::is_inert_browser_call;
    use std::ffi::{OsStr, OsString};
    let mark = Some(OsStr::new("1"));
    let args = |list: &[&str]| list.iter().map(OsString::from).collect::<Vec<_>>();
    assert!(is_inert_browser_call(
        mark,
        &args(&["https://claude.ai/oauth/authorize?x=1"])
    ));
    assert!(is_inert_browser_call(
        mark,
        &args(&["\"https://claude.ai/oauth/authorize\""])
    ));
    assert!(is_inert_browser_call(
        mark,
        &args(&["http://localhost:1/callback"])
    ));
    assert!(!is_inert_browser_call(None, &args(&["https://claude.ai/"])));
    assert!(!is_inert_browser_call(mark, &args(&[])));
    assert!(!is_inert_browser_call(mark, &args(&["--own"])));
    assert!(!is_inert_browser_call(
        mark,
        &args(&["--supervise", "https://x"])
    ));
}

/// Each fake CLI writes what it was started with, then fails, the way the real one would reach its browser step.
fn record_login_launch_clis(bin: &std::path::Path, log: &std::path::Path) {
    for (name, version) in [("claude", "2.1.330"), ("codex", "1.2.3"), ("agy", "1.5.21")] {
        let out = log.join(format!("{name}.txt"));
        #[cfg(unix)]
        let body = format!(
            "#!/bin/sh\ntest \"$*\" = --version && {{ echo {version}; exit 0; }}\n{{\n echo \"args=$*\"\n echo \"BROWSER=$BROWSER\"\n echo \"SSH_CONNECTION=$SSH_CONNECTION\"\n echo \"MARK=$MOMO_NO_LOGIN_BROWSER\"\n echo \"HOME=$HOME\"\n echo \"USERPROFILE=$USERPROFILE\"\n}} > '{0}.tmp'\nmv '{0}.tmp' '{0}'\nexit 1\n",
            out.display()
        );
        #[cfg(windows)]
        let body = format!(
            "@echo off\nif \"%~1\"==\"--version\" (echo {version}& exit /b 0)\n>\"{0}.tmp\" echo args=%*\n>>\"{0}.tmp\" echo BROWSER=%BROWSER%\n>>\"{0}.tmp\" echo SSH_CONNECTION=%SSH_CONNECTION%\n>>\"{0}.tmp\" echo MARK=%MOMO_NO_LOGIN_BROWSER%\n>>\"{0}.tmp\" echo HOME=%HOME%\n>>\"{0}.tmp\" echo USERPROFILE=%USERPROFILE%\nmove /y \"{0}.tmp\" \"{0}\" >nul\nexit /b 1\n",
            out.display()
        );
        create_fake_cli_bin(bin, name, &body);
    }
}

#[tokio::test]
async fn every_cli_sign_in_suppresses_this_computers_browser_only_for_a_remote_initiator() {
    let profile = tempfile::tempdir().unwrap();
    let bin = tempfile::tempdir().unwrap();
    let log = tempfile::tempdir().unwrap();
    record_login_launch_clis(bin.path(), log.path());
    let mut env = empty_discovery_env();
    env.path_dirs.push(bin.path().into());
    let reg = Arc::new(isolated_registry(profile.path()).with_discovery_env(env));
    let parent = |key: &str| std::env::var(key).unwrap_or_default();
    #[cfg(windows)]
    let inert = std::env::current_exe()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    #[cfg(not(windows))]
    let inert = "/usr/bin/true".to_owned();

    for owner in ["local", "paired-account:mini", "device:phone"] {
        let remote = owner != "local";
        for (kind, name) in [
            (ProviderCliKind::ClaudeCode, "claude"),
            (ProviderCliKind::Codex, "codex"),
            (ProviderCliKind::Antigravity, "agy"),
        ] {
            let file = log.path().join(format!("{name}.txt"));
            let _ = fs::remove_file(&file);
            reg.add_cli_start_for_caller(
                AddCliStartRequest {
                    backend: BackendId::ProviderCli(kind),
                    label: "Launch".into(),
                    mode: CliAddMode::FreshLogin,
                },
                owner,
            )
            .await;
            let text = tokio::time::timeout(Duration::from_secs(10), async {
                loop {
                    if let Ok(text) = fs::read_to_string(&file) {
                        break text;
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .unwrap_or_else(|_| panic!("{name} for {owner} never started"));
            let seen: BTreeMap<&str, &str> = text
                .lines()
                .filter_map(|line| line.trim_end().split_once('='))
                .collect();
            let case = format!("{name} for {owner}");
            let args = match (kind, remote) {
                (ProviderCliKind::ClaudeCode, _) => "auth login",
                (ProviderCliKind::Codex, true) => "login --device-auth",
                (ProviderCliKind::Codex, false) => "login",
                _ => "acp --login",
            };
            if kind == ProviderCliKind::Antigravity {
                assert!(
                    seen["args"].starts_with("acp --login --gemini-dir "),
                    "{case}"
                );
                assert!(
                    seen["args"].ends_with("--app-data-dir antigravity-cli"),
                    "{case}"
                );
            } else {
                assert_eq!(seen["args"], args, "{case}");
            }
            if remote {
                assert_eq!(seen["BROWSER"], inert, "{case}");
                assert_eq!(seen["MARK"], if cfg!(windows) { "1" } else { "" }, "{case}");
            } else {
                assert_eq!(seen["BROWSER"], parent("BROWSER"), "{case}");
                assert_eq!(seen["MARK"], "", "{case}");
            }
            let ssh = if remote && kind == ProviderCliKind::Antigravity {
                "127.0.0.1 0 127.0.0.1 0".to_owned()
            } else {
                parent("SSH_CONNECTION")
            };
            assert_eq!(seen["SSH_CONNECTION"], ssh, "{case}");
            if cfg!(windows) && kind == ProviderCliKind::Antigravity {
                let host = super::store::windows_agy_path(&parent("USERPROFILE")).unwrap();
                let home =
                    super::store::windows_agy_path(&parent("HOME")).unwrap_or_else(|| host.clone());
                assert_eq!(seen["HOME"], home, "{case}");
                assert_eq!(seen["USERPROFILE"], host, "{case}");
            } else {
                assert_eq!(seen["HOME"], parent("HOME"), "{case}");
                assert_eq!(seen["USERPROFILE"], parent("USERPROFILE"), "{case}");
            }
        }
    }
}

#[test]
fn isolated_omp_sign_in_ignores_host_logins_and_unowned_catalogs_even_after_reconnecting() {
    let temp = tempfile::tempdir().unwrap();
    let reg = isolated_registry(temp.path());
    let host = temp.path().join("fixture-host/.omp");
    let legacy = r#"{"apple":{},"google-ai-ultra":{},"openai":{}}"#;
    for path in [host.join("agent"), host.join("profiles/old/agent")] {
        fs::create_dir_all(&path).unwrap();
        fs::write(path.join("auth.json"), legacy).unwrap();
        fs::write(
            path.join("models.yml"),
            "providers: {google: {}, apple: {}, openai: {}}",
        )
        .unwrap();
        rusqlite::Connection::open(path.join("agent.db")).unwrap().execute_batch(
            "CREATE TABLE auth_credentials(provider TEXT, disabled_cause TEXT);
             INSERT INTO auth_credentials VALUES ('apple',NULL), ('google-ai-ultra',NULL), ('openai',NULL);"
        ).unwrap();
    }
    let add = || {
        let account = reg
            .add_omp(AddOmpRequest {
                label: "OMP".into(),
                mode: OmpAddMode::Isolated,
            })
            .account
            .unwrap();
        let env = reg.resolve_session(&account.id).unwrap().isolated_env;
        let dir = temp.path().join("accounts/omp").join(&account.id);
        assert_eq!(PathBuf::from(&env["PI_CODING_AGENT_DIR"]), dir);
        assert_eq!(env["OMP_AGENT_DIR"], env["PI_CODING_AGENT_DIR"]);
        assert_eq!(
            Path::new(&env["PI_CONFIG_DIR"]),
            Path::new(".momo/accounts/omp").join(&account.id)
        );
        for key in ["OMP_PROFILE", "PI_PROFILE"] {
            assert_eq!(env[key], "default");
            assert!(validate_isolated_env_entry(key, "old").is_err());
        }
        assert!(!env.contains_key("HOME") && !env.contains_key("USERPROFILE"));
        assert!(dir.read_dir().unwrap().next().is_none());
        assert!(account.catalog.omp_providers.unwrap().is_empty());
        (account.id, dir)
    };
    let (id, dir) = add();
    let rows = ["apple", "google-ai-ultra", "openai", "openai-codex"]
        .map(|provider| {
            serde_json::from_value(json!({"provider": provider,"id":"model","name":"Fixture"}))
                .unwrap()
        })
        .to_vec();
    assert!(!reg.sync_omp_models(rows.clone()).unwrap());
    let db = rusqlite::Connection::open(dir.join("agent.db")).unwrap();
    db.execute_batch(
        "CREATE TABLE auth_credentials(provider TEXT, disabled_cause TEXT);
         INSERT INTO auth_credentials VALUES ('openai-codex',NULL), ('google-ai-ultra','signed out'),
            ('mcp_oauth_old',NULL), ('mcp_oauth:profile:default:fixture',NULL);"
    ).unwrap();
    assert!(reg.sync_omp_models_for_account(Some(&id), rows).unwrap());
    let listed = || serde_json::to_value(reg.list().unwrap()).unwrap()["accounts"][0].clone();
    assert_eq!(listed()["ompProviders"], json!(["openai-codex"]));
    fs::write(dir.join("models.yml"), "providers:\n  my-local: {}\n").unwrap();
    assert_eq!(
        listed()["ompProviders"],
        json!(["my-local", "openai-codex"])
    );
    db.execute("DELETE FROM auth_credentials", []).unwrap();
    drop(db);
    assert_eq!(listed()["ompProviders"], json!(["my-local"]));
    assert!(reg.remove(&id).ok);
    let (new_id, _) = add();
    assert_ne!(new_id, id);
    assert_eq!(listed()["ompProviders"], json!([]));
    assert_eq!(
        fs::read_to_string(host.join("agent/auth.json")).unwrap(),
        legacy
    );
    assert!(host.join("profiles/old/agent/agent.db").exists());
}

#[test]
fn a_stale_omp_session_cannot_publish_host_bedrock_to_an_unregistered_account() {
    let temp = tempfile::tempdir().unwrap();
    let reg = isolated_registry(temp.path());
    let add = |label: &str| {
        reg.add_omp(AddOmpRequest {
            label: label.into(),
            mode: OmpAddMode::Isolated,
        })
        .account
        .unwrap()
    };
    let openai = add("OpenAI only");
    let explicit = add("Bedrock enabled");
    let dir =
        PathBuf::from(&reg.resolve_session(&explicit.id).unwrap().isolated_env["OMP_AGENT_DIR"]);
    fs::write(dir.join("models.yml"), "providers:\n  amazon-bedrock: {}\n").unwrap();
    let rows = ["openai", "amazon-bedrock", "bedrock-mantle"]
        .map(|provider| {
            serde_json::from_value(json!({"provider":provider,"id":"fixture","name":"Fixture"}))
                .unwrap()
        })
        .to_vec();
    for account in [&openai, &explicit] {
        assert!(
            reg.sync_omp_models_for_account(Some(&account.id), rows.clone())
                .unwrap()
        );
        assert!(
            !reg.sync_omp_models_for_account(Some(&account.id), rows.clone())
                .unwrap()
        );
    }
    let providers = |reg: &AccountRegistry, id: &str| {
        reg.get_account(id)
            .unwrap()
            .cached_models
            .into_iter()
            .map(|model| model.provider)
            .collect::<Vec<_>>()
    };
    assert_eq!(providers(&reg, &openai.id), ["openai"]);
    assert_eq!(providers(&reg, &explicit.id), ["openai", "amazon-bedrock"]);
    fs::remove_file(dir.join("models.yml")).unwrap();
    let reopened = isolated_registry(temp.path());
    assert_eq!(providers(&reopened, &explicit.id), ["openai"]);
}

/// The owner's MacBook (14 Dec 2026, omp 19.6.0, macOS 27): a profile signed in to Anthropic alone
/// listed stock's `apple/on-device` as an Apple tab in the model picker (#613).
#[test]
fn an_isolated_omp_catalog_never_lists_apples_on_device_model_it_did_not_register() {
    let temp = tempfile::tempdir().unwrap();
    let reg = isolated_registry(temp.path());
    let account = reg
        .add_omp(AddOmpRequest {
            label: "OMP".into(),
            mode: OmpAddMode::Isolated,
        })
        .account
        .unwrap();
    let dir =
        PathBuf::from(&reg.resolve_session(&account.id).unwrap().isolated_env["OMP_AGENT_DIR"]);
    rusqlite::Connection::open(dir.join("agent.db"))
        .unwrap()
        .execute_batch(
            "CREATE TABLE auth_credentials(provider TEXT, disabled_cause TEXT);
             INSERT INTO auth_credentials VALUES ('anthropic',NULL);",
        )
        .unwrap();
    let rows = vec![
        serde_json::from_value(json!({"provider":"anthropic","id":"claude-sonnet-4-6","name":"Claude Sonnet 4.6"}))
            .unwrap(),
        serde_json::from_value(json!({"provider":"apple","id":"on-device","name":"Apple AFM 3 Core Advanced","contextWindow":8192}))
            .unwrap(),
    ];
    // What the picker, orchestration and a paired device read: the registry's list.
    let listed = |reg: &AccountRegistry| {
        reg.list().unwrap().accounts[0]
            .cached_models
            .iter()
            .map(|model| format!("{}/{}", model.provider, model.id))
            .collect::<Vec<_>>()
    };
    reg.sync_omp_models_for_account(Some(&account.id), rows.clone())
        .unwrap();
    assert_eq!(listed(&reg), ["anthropic/claude-sonnet-4-6"]);
    // Set up in the profile's models.yml, it is the person's own route.
    fs::write(dir.join("models.yml"), "providers:\n  apple: {}\n").unwrap();
    reg.sync_omp_models_for_account(Some(&account.id), rows)
        .unwrap();
    assert_eq!(
        listed(&reg),
        ["anthropic/claude-sonnet-4-6", "apple/on-device"]
    );
    // A row an older core stored goes once the registration is gone.
    fs::remove_file(dir.join("models.yml")).unwrap();
    assert_eq!(
        listed(&isolated_registry(temp.path())),
        ["anthropic/claude-sonnet-4-6"]
    );
}

#[cfg(unix)]
#[tokio::test]
async fn isolated_omp_catalog_refresh_receives_its_union_and_releases_the_overlay() {
    let temp = tempfile::tempdir().unwrap();
    let bin = create_fake_cli_bin(
        temp.path(),
        "omp",
        r#"#!/bin/sh
case "$1 $2" in
  "config get") echo '{"key":"disabledProviders","value":["openrouter"]}';;
  "models refresh")
    test "$5" = --config || exit 2
    cat "$6" > policy.json || exit 3
    echo "$6" > policy-path
    echo '{"models":[{"provider":"openai","id":"fixture","name":"Fixture"}]}';;
  *) exit 4;;
esac"#,
    );
    let env = BTreeMap::from([(
        "OMP_AGENT_DIR".into(),
        temp.path().to_string_lossy().into_owned(),
    )]);
    let (models, _) = super::live::cli(&bin, BackendId::Omp, temp.path(), &env, false)
        .await
        .unwrap();
    assert_eq!(models.len(), 1);
    let policy: serde_json::Value =
        serde_json::from_slice(&fs::read(temp.path().join("policy.json")).unwrap()).unwrap();
    assert_eq!(
        policy,
        json!({"disabledProviders":["openrouter","amazon-bedrock","bedrock-mantle","apple"]})
    );
    let path = fs::read_to_string(temp.path().join("policy-path")).unwrap();
    assert!(!std::path::Path::new(path.trim()).exists());
}

#[test]
fn default_user_data_dir_is_isolated_under_cfg_test() {
    let dir = super::default_user_data_dir();
    assert!(
        dir.starts_with(std::env::temp_dir()),
        "expected test default userData dir under temp_dir, got {}",
        dir.display()
    );
    if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
        let real_mac = PathBuf::from(&home)
            .join("Library")
            .join("Application Support")
            .join("momo");
        assert_ne!(dir, real_mac);
    }
}

/// A transient CLI failure during `verify()` (e.g. unreadable output while valid credentials are on
/// disk) must NEVER downgrade a `Ready` account to `NeedsAuth`, and recovering to `Ready` must
/// immediately clear any stale `auth_expired` failure in `UsageBook`.
#[cfg(unix)]
#[tokio::test]
async fn verify_transient_failure_keeps_ready_status_and_recovery_clears_usage_auth_failure() {
    let profile_dir = tempfile::tempdir().unwrap();
    let bin_dir = tempfile::tempdir().unwrap();
    let mode_file = bin_dir.path().join("mode");
    fs::write(&mode_file, "ok").unwrap();
    create_fake_cli_bin(
        bin_dir.path(),
        "claude",
        &format!(
            r#"#!/bin/sh
mode=$(cat '{}')
if [ "$mode" = "transient" ]; then
    echo "network glitch" >&2
    exit 1
fi
echo '{{"loggedIn":true,"email":"owner@example.invalid","subscriptionType":"max"}}'
"#,
            mode_file.display()
        ),
    );

    let host_home = tempfile::tempdir().unwrap();
    let host_claude = host_home.path().join(".claude");
    fs::create_dir_all(&host_claude).unwrap();
    fs::write(
        host_claude.join(".credentials.json"),
        json!({
            "claudeAiOauth": {
                "accessToken": "valid-access",
                "refreshToken": "valid-refresh",
                "expiresAt": 4_000_000_000_000u64,
            }
        })
        .to_string(),
    )
    .unwrap();

    let discovery = DiscoveryEnv {
        path_dirs: vec![bin_dir.path().to_path_buf()],
        extra_dirs: Vec::new(),
        managed_dirs: Vec::new(),
        managed_first: Vec::new(),
        pathext: Vec::new(),
        is_windows: false,
    };
    let registry = Arc::new(
        AccountRegistry::new(profile_dir.path())
            .with_discovery_env(discovery)
            .with_host_home(host_home.path()),
    );
    let account = registry
        .add_cli_start(AddCliStartRequest {
            backend: BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
            label: "Claude Verify".into(),
            mode: CliAddMode::ImportHost,
        })
        .await
        .account
        .expect("imported claude");
    assert_eq!(account.status, AccountStatus::Ready);

    // 1. Transient CLI error while valid credentials exist: verify() fails transiently without
    //    downgrading account status from Ready to NeedsAuth!
    fs::write(&mode_file, "transient").unwrap();
    let res = registry.verify(&account.id).await;
    assert!(!res.ok);
    assert_eq!(
        registry.get_account(&account.id).unwrap().status,
        AccountStatus::Ready,
        "transient verify error must never downgrade Ready to NeedsAuth"
    );

    // 2. When UsageBook holds a stale auth failure and verify() succeeds, the stale failure clears.
    let book = crate::usage::book_for_dir(profile_dir.path());
    book.record_failure(&account.id, "signed_out", true, 1_000);
    let before = book.overview(
        &registry.list().unwrap().accounts,
        crate::usage::UsageSort::default(),
        2_000,
    );
    assert_eq!(
        before.entries[0].state,
        crate::usage::UsageState::AuthExpired
    );

    fs::write(&mode_file, "ok").unwrap();
    let res = registry.verify(&account.id).await;
    assert!(res.ok);
    let after = book.overview(
        &registry.list().unwrap().accounts,
        crate::usage::UsageSort::default(),
        3_000,
    );
    assert_ne!(
        after.entries[0].state,
        crate::usage::UsageState::AuthExpired,
        "successful verify() must clear stale auth_expired in UsageBook"
    );
}

#[test]
fn legacy_rotate_on_usage_limit_false_always_loads_true_and_strategy_persists() {
    use crate::accounts::RotationStrategy;
    let profile = tempfile::tempdir().unwrap();
    let orch_path = profile.path().join("orchestration.json");
    fs::write(
        &orch_path,
        serde_json::to_vec_pretty(&json!({
            "version": 1,
            "revision": 3,
            "config": {
                "rotateOnUsageLimit": false,
                "fallback": {
                    "enabled": false,
                    "triggers": ["rate_limit"],
                    "defaultChain": [],
                    "roleChains": {}
                }
            }
        }))
        .unwrap(),
    )
    .unwrap();
    let reg = isolated_registry(profile.path());
    let loaded = reg.orchestration_get().unwrap();
    assert!(
        loaded.config.rotate_on_usage_limit,
        "legacy rotateOnUsageLimit=false must always normalize to true"
    );
    assert_eq!(loaded.config.rotation_strategy, RotationStrategy::Quota);
    assert!(loaded.config.role_models("image").next().is_none());
    assert!(
        serde_json::to_value(&loaded.config)
            .unwrap()
            .get("image")
            .is_none()
    );

    let mut next = loaded.config.clone();
    next.rotate_on_usage_limit = false;
    next.rotation_strategy = RotationStrategy::Drain;
    let saved = reg.orchestration_update(next);
    assert!(saved.ok);
    let saved_cfg = saved.config.unwrap();
    assert!(saved_cfg.rotate_on_usage_limit);
    assert_eq!(saved_cfg.rotation_strategy, RotationStrategy::Drain);

    let reloaded = isolated_registry(profile.path());
    let reread = reloaded.orchestration_get().unwrap().config;
    assert!(reread.rotate_on_usage_limit);
    assert_eq!(reread.rotation_strategy, RotationStrategy::Drain);

    // Legacy stored `"even"` deserializes to `Drain` and serializes as `"drain"`.
    let parsed: RotationStrategy = serde_json::from_str("\"even\"").unwrap();
    assert_eq!(parsed, RotationStrategy::Drain);
    assert_eq!(serde_json::to_string(&parsed).unwrap(), "\"drain\"");
}

#[tokio::test]
async fn omp_usage_without_a_tab_is_scoped_to_each_registered_profile() {
    use crate::usage::{
        UsageSort, WindowKind,
        active::{RefreshOptions, refresh},
        book_for_dir,
    };
    let root = tempfile::tempdir().unwrap();
    let bin = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    let script = r#"#!/bin/sh
test "$*" = "usage --json --no-extensions" || exit 1
test "$PI_CODING_AGENT_DIR" = "$OMP_AGENT_DIR" || exit 1
cat "$OMP_AGENT_DIR/snapshot.json"
"#;
    #[cfg(windows)]
    let script = r#"@echo off
if not "%*"=="usage --json --no-extensions" exit /b 1
if not "%PI_CODING_AGENT_DIR%"=="%OMP_AGENT_DIR%" exit /b 1
type "%OMP_AGENT_DIR%\snapshot.json"
"#;
    create_fake_cli_bin(bin.path(), "omp", script);
    let mut env = empty_discovery_env();
    env.path_dirs.push(bin.path().to_owned());
    let reg = Arc::new(isolated_registry(root.path()).with_discovery_env(env));
    let book = book_for_dir(root.path());
    let add = || {
        reg.add_omp(AddOmpRequest {
            mode: OmpAddMode::Isolated,
            label: "OMP".into(),
        })
        .account
        .unwrap()
        .id
    };
    let first = add();
    let second = add();
    let options = RefreshOptions::default();
    // Opening the wizard before OAuth finishes does not consume the first poll.
    assert_eq!(refresh(&reg, &book, &options).await, 0);
    for (account, provider, used) in [(&first, "openai-codex", 0.25), (&second, "anthropic", 0.75)]
    {
        let dir =
            PathBuf::from(&reg.resolve_session(account).unwrap().isolated_env["OMP_AGENT_DIR"]);
        let db = rusqlite::Connection::open(dir.join("agent.db")).unwrap();
        db.execute_batch("CREATE TABLE auth_credentials(id INTEGER PRIMARY KEY, provider TEXT, credential_type TEXT, data TEXT, disabled_cause TEXT);
            INSERT INTO auth_credentials VALUES (1, 'google-ai-ultra', 'oauth', 'sealed', NULL),
            (2, 'inactive', 'oauth', 'sealed', 'disabled'), (3, 'api', 'api_key', 'secret', NULL);").unwrap();
        db.execute(
            "INSERT INTO auth_credentials VALUES(4, ?1, 'oauth', 'sealed', NULL)",
            [provider],
        )
        .unwrap();
        let report = |provider: &str| {
            json!({"provider":provider,
            "metadata":{"email":"same@example.invalid","accountId":"not-the-registry-id","subscriptionPlan":"Pro"},
            "limits":[{"id":format!("{provider}:weekly"),"window":{"id":"7d","resetsAt":4102444800000_u64},"amount":{"usedFraction":used}}]})
        };
        let ultra = json!({"provider":"google-ai-ultra","metadata":{"email":"other@example.invalid"},
            "limits":[{"id":"flash:tokens","scope":{"modelId":"flash"},"window":{"id":"allowance"},"amount":{"remainingFraction":0.75},"label":"Flash"},
            {"id":"pro:tokens","scope":{"modelId":"pro"},"window":{"id":"allowance"},"amount":{"used":90,"unit":"percent"},"label":"Pro"}]});
        fs::write(
            dir.join("snapshot.json"),
            json!({"reports":[report(provider),report("api"),report("inactive"),ultra]})
                .to_string(),
        )
        .unwrap();
    }
    let filtered = RefreshOptions {
        exclude: vec![second.clone()],
        force: false,
    };
    assert_eq!(refresh(&reg, &book, &filtered).await, 1);
    assert_eq!(refresh(&reg, &book, &options).await, 1);
    assert_eq!(refresh(&reg, &book, &options).await, 0);
    let overview = book.overview(
        &reg.list().unwrap().accounts,
        UsageSort::default(),
        crate::clock::now_ms(),
    );
    assert_eq!(overview.entries.len(), 4, "{overview:?}");
    for (account, provider, used) in [(&first, "openai-codex", 0.25), (&second, "anthropic", 0.75)]
    {
        let entry = overview
            .entries
            .iter()
            .find(|e| &e.account_id == account && e.provider == provider)
            .unwrap();
        assert_eq!(entry.windows[0].kind, WindowKind::Weekly);
        assert_eq!(entry.windows[0].used, Some(used));
        assert_eq!(entry.windows[0].resets_at_ms, Some(4102444800000));
        let wire = serde_json::to_value(entry).unwrap();
        assert_eq!(wire["accountId"], *account);
        assert_eq!(wire["plan"]["label"], "Pro");
        let ultra = overview
            .entries
            .iter()
            .find(|e| &e.account_id == account && e.provider == "google-ai-ultra")
            .unwrap();
        assert_eq!(ultra.windows.len(), 2);
        assert_eq!(ultra.windows[0].used, Some(0.25));
        assert_eq!(ultra.windows[1].used, Some(0.9));
    }
}

#[tokio::test]
async fn fresh_claude_oauth_login_returns_curated_models_without_a_status_or_catalog_reply() {
    let profile = tempfile::tempdir().unwrap();
    let bin = tempfile::tempdir().unwrap();
    // No command after login can supply a successful answer. A second CLI
    // round trip on the completion path would reject this valid new login.
    #[cfg(unix)]
    let script = r#"#!/bin/sh
test "$*" = "auth login" || exit 1
echo '{"claudeAiOauth":{"accessToken":"fixture","expiresAt":4102444800000,"subscriptionType":"pro"}}' > "$CLAUDE_CONFIG_DIR/.credentials.json"
"#;
    #[cfg(windows)]
    let script = r#"@echo off
if not "%*"=="auth login" exit /b 1
echo {"claudeAiOauth":{"accessToken":"fixture","expiresAt":4102444800000,"subscriptionType":"pro"}} > "%CLAUDE_CONFIG_DIR%\.credentials.json"
"#;
    create_fake_cli_bin(bin.path(), "claude", script);
    let mut env = empty_discovery_env();
    env.path_dirs.push(bin.path().into());
    let reg = Arc::new(isolated_registry(profile.path()).with_discovery_env(env));
    let result = reg
        .add_cli_start(AddCliStartRequest {
            backend: BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
            label: "Claude".into(),
            mode: CliAddMode::FreshLogin,
        })
        .await;
    let id = result.account.unwrap().id;
    assert_eq!(result.status, "completed");
    let account = reg.get_account(&id).unwrap();
    assert_eq!(account.status, AccountStatus::Ready);
    assert_eq!(account.identity.plan_tier.as_deref(), Some("Pro"));
    assert!(!account.cached_models.is_empty());
    assert_eq!(
        reg.cli_login_status(&result.login_id.unwrap()).status,
        "completed"
    );
}

fn managed_codex_fixture() -> (tempfile::TempDir, PathBuf) {
    let profile = tempfile::tempdir().unwrap();
    let reg = super::registry_for_dir(profile.path());
    let home = profile.path().join("accounts/codex/fixture");
    fs::create_dir_all(&home).unwrap();
    fs::write(reg.accounts_file(), json!({"version":2,"revision":1,"accounts":[{
        "id":"fixture","kind":"provider_cli","backend":{"kind":"provider_cli","provider":"codex"},
        "label":"Codex","enabled":true,"status":{"state":"ready"},"createdAtMs":1,"updatedAtMs":1,
        "storageSpec":{"kind":"managed_cli_home","isolated":true,"relative_dir":"codex/fixture","env_var":"CODEX_HOME"},
        "modelsSource":"fallback","cachedModels":[]
    }]}).to_string()).unwrap();
    (profile, home)
}

#[tokio::test]
async fn warm_list_updates_fallback_tiers_once_without_writing_the_account() {
    let (profile, home) = managed_codex_fixture();
    let reg = super::registry_for_dir(profile.path());
    let list = || async {
        ipc_accounts_list(test_ctx(profile.path().to_path_buf()), vec![])
            .await
            .unwrap()
            .unwrap()
    };
    let write = |tier: &str| {
        fs::write(home.join("models_cache.json"), json!({"models":[{
        "slug":"model","display_name":"Model","visibility":"list","service_tiers":[{"id":tier}]
    }]}).to_string()).unwrap()
    };
    write("priority");
    let first = list().await;
    let stored = fs::read(reg.accounts_file()).unwrap();
    write("ultrafast");
    let next = list().await;
    assert_eq!(
        next["revision"].as_u64().unwrap(),
        first["revision"].as_u64().unwrap() + 1
    );
    assert_eq!(
        next["accounts"][0]["cachedModels"][0]["serviceTiers"],
        json!(["ultrafast"])
    );
    assert_eq!(list().await, next);
    assert_eq!(fs::read(reg.accounts_file()).unwrap(), stored);
}

/// Includes the managed catalog read, the account projection and encoding the IPC response.
#[tokio::test]
#[ignore = "opt-in latency measurement"]
async fn ipc_latency_accounts_with_managed_models() {
    let (profile, home) = managed_codex_fixture();
    // The registry map holds weak references. Keep the profile alive across requests.
    let _registry = super::registry_for_dir(profile.path());
    let models: Vec<_> = (0..100)
        .map(|i| {
            json!({
                "slug":format!("model-{i}"),"display_name":format!("Model {i}"),"visibility":"list",
                "base_instructions":"x".repeat(8192)
            })
        })
        .collect();
    fs::write(
        home.join("models_cache.json"),
        json!({"models":models}).to_string(),
    )
    .unwrap();
    let mut samples = Vec::new();
    for _ in 0..100 {
        let ctx = test_ctx(profile.path().to_path_buf());
        let start = std::time::Instant::now();
        let listed = ipc_accounts_list(ctx, vec![]).await.unwrap().unwrap();
        std::hint::black_box(serde_json::to_vec(&listed).unwrap());
        samples.push(start.elapsed());
        assert_eq!(
            listed["accounts"][0]["cachedModels"]
                .as_array()
                .unwrap()
                .len(),
            100
        );
    }
    samples.sort_unstable();
    eprintln!("accounts:list p95={:?} p99={:?}", samples[94], samples[98]);
    assert!(samples[94] <= Duration::from_millis(50));
    assert!(samples[98] <= Duration::from_millis(100));
}

fn role_fixture(id: &str) -> (tempfile::TempDir, AccountRegistry) {
    let (profile, _) = managed_codex_fixture();
    let reg = AccountRegistry::new(profile.path());
    let mut doc: serde_json::Value =
        serde_json::from_slice(&fs::read(reg.accounts_file()).unwrap()).unwrap();
    let account = &mut doc["accounts"][0];
    account["id"] = json!(id);
    account["cachedModels"] = json!([{"id":"model-x","provider":"openai","name":"Model X","reasoningEfforts":["low","high"]}]);
    fs::write(reg.accounts_file(), doc.to_string()).unwrap();
    (profile, reg)
}

#[test]
fn role_sync_persists_a_portable_curator_edit_for_reconnect() {
    let (_profile, reg) = role_fixture("local-only");
    let config = serde_json::from_value(
        json!({"curator":{"accountId":"local-only","modelId":"model-x","effort":"high"}}),
    )
    .unwrap();
    assert!(reg.orchestration_update(config).ok);
    let doc: serde_json::Value =
        serde_json::from_slice(&fs::read(reg.orchestration_file()).unwrap()).unwrap();
    let roles = &doc["roleSync"];
    assert_eq!(roles["curator"]["models"][0]["effort"], "high");
    assert!(!roles.to_string().contains("local-only"));
    // A model outside the portable catalog remains local. The previous
    // choice returning on reconnect must not silently undo that edit.
    let mut local = reg.orchestration_get().unwrap().config;
    local.curator.as_mut().unwrap().model_id = "private-model".into();
    assert!(reg.orchestration_update(local).ok);
    let (sent, changed) = reg.exchange_roles(Some(roles.clone()), || true).unwrap();
    assert!(!changed);
    assert_eq!(sent, json!({}));
    assert_eq!(
        reg.orchestration_get()
            .unwrap()
            .config
            .curator
            .unwrap()
            .model_id,
        "private-model"
    );
}

#[test]
fn role_sync_merges_independent_edits_maps_local_accounts_and_rejects_delayed_replies() {
    let (dir, a) = role_fixture("a-only");
    let (_dir, b) = role_fixture("b-only");
    let save = |reg: &AccountRegistry, value| {
        let result = reg.orchestration_update(serde_json::from_value(value).unwrap());
        assert!(result.ok, "{:?}", result.error);
    };
    let exchange = |reg: &AccountRegistry, input| reg.exchange_roles(input, || true).unwrap().0;
    let model =
        |id: &str, effort: &str| json!({"accountId":id,"modelId":"model-x","effort":effort});
    save(
        &a,
        json!({"curator":model("a-only","high"),"roleAlternates":{"curator":[model("a-only","low")]}}),
    );
    save(
        &b,
        json!({"worker":model("b-only","low"),"rotationStrategy":"drain","fallback":{"enabled":true,"defaultChain":[model("b-only","low")]}}),
    );
    let old = exchange(&a, None);
    let mut invalid = old.clone();
    invalid["curator"]["models"][0]["accountId"] = json!("a-only");
    assert!(b.exchange_roles(Some(invalid), || true).is_err());
    let mut invalid = old.clone();
    invalid["fallback"] = old["curator"].clone();
    assert!(b.exchange_roles(Some(invalid), || true).is_err());
    assert!(b.exchange_roles(Some(old.clone()), || false).is_err());
    let mut unavailable = old.clone();
    unavailable["curator"]["models"][0]["id"] = json!("missing");
    assert!(!b.exchange_roles(Some(unavailable), || true).unwrap().1);
    assert!(b.orchestration_get().unwrap().config.curator.is_none());
    let merged = exchange(&b, Some(old.clone()));
    let saved = b.orchestration_get().unwrap();
    let picks = saved.config.role_models("curator").collect::<Vec<_>>();
    assert_eq!(picks.len(), 2);
    assert!(picks.iter().all(|m| m.account_id == "b-only"));
    assert_eq!(picks[0].effort.as_deref(), Some("high"));
    assert_eq!(picks[1].effort.as_deref(), Some("low"));
    assert!(saved.config.fallback.enabled);
    assert_eq!(saved.config.fallback.default_chain.len(), 1);
    assert_eq!(
        serde_json::to_value(saved.config.rotation_strategy).unwrap(),
        "drain"
    );
    drop(a);
    let a = AccountRegistry::new(dir.path());
    assert_eq!(exchange(&a, Some(merged.clone())), merged);
    let mut local = a.orchestration_get().unwrap().config;
    assert_eq!(local.worker.as_ref().unwrap().account_id, "a-only");
    assert!(!local.fallback.enabled);
    local.curator = None;
    local.role_alternates.clear();
    assert!(a.orchestration_update(local).ok);
    let cleared = exchange(&a, Some(old));
    assert!(a.orchestration_get().unwrap().config.curator.is_none());
    assert!(b.exchange_roles(Some(cleared.clone()), || true).unwrap().1);
    assert_eq!(exchange(&b, Some(merged)), cleared);
    assert!(b.orchestration_get().unwrap().config.curator.is_none());
    assert_eq!(b.orchestration_get().unwrap().revision, saved.revision + 1);
}

#[test]
fn role_sync_same_tick_edits_converge_in_either_order_without_echo() {
    let (_a_dir, a) = role_fixture("a");
    let (_b_dir, b) = role_fixture("b");
    let edit = |effort: &str| {
        json!({"curator":{"time":1,"models":[{
            "backend":{"kind":"provider_cli","provider":"codex"},"provider":"openai",
            "id":"model-x","effort":effort,"speed":"standard"
        }]}})
    };
    let merge =
        |reg: &AccountRegistry, effort| reg.exchange_roles(Some(edit(effort)), || true).unwrap();
    merge(&a, "high");
    merge(&b, "low");
    let (winner, _) = merge(&a, "low");
    assert_eq!(merge(&b, "high").0, winner);
    assert!(!a.exchange_roles(Some(winner.clone()), || true).unwrap().1);
    assert!(!b.exchange_roles(Some(winner), || true).unwrap().1);
    let read = |reg: &AccountRegistry| {
        reg.orchestration_get()
            .unwrap()
            .config
            .curator
            .unwrap()
            .effort
    };
    assert_eq!(read(&a), read(&b));
}
