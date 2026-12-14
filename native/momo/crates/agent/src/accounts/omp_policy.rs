//! An isolated OMP account may use Bedrock or Apple's on-device model only after registering it.
//! Host AWS credentials remain available to its tools. Stock resolves project, profile and CLI
//! settings before we add the account restriction, because disabledProviders arrays replace each other.
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Write,
    path::Path,
    process::Stdio,
    sync::LazyLock,
    time::Duration,
};

use rusqlite::{Connection, OpenFlags};
use serde::Deserialize;
use tempfile::NamedTempFile;
use tokio::{io::AsyncReadExt, process::Command};

/// Stock offers these to every profile without its own setup: Bedrock through the host's AWS
/// credentials, and Apple's on-device model, which stock's model registry adds by itself on Apple
/// silicon (`#addImplicitDiscoverableProviders`) and lists as `apple/on-device` ("Apple AFM 3 Core
/// Advanced") whenever Apple Intelligence is on (#613). A profile serves one only once it registered
/// it. The renderer reads the same list for a paired host whose core predates an entry.
pub(super) fn registration_gated() -> &'static [&'static str] {
    static GATED: LazyLock<Vec<&'static str>> = LazyLock::new(|| {
        serde_json::from_str(include_str!("omp-registration-gated.json"))
            .expect("OMP registration-gated providers")
    });
    &GATED
}

/// Stock's available models include routes with no sign-in (e.g. Apple on-device).
/// Only this profile's provider names are evidence for Settings. Never read secret data.
pub(super) fn registered(dir: &Path) -> BTreeSet<String> {
    let mut registered = BTreeSet::new();
    let regular = |path: &Path| fs::symlink_metadata(path).is_ok_and(|m| m.is_file());
    let models = ["models.yml", "models.yaml"].map(|name| dir.join(name));
    if let Some(file) = models
        .iter()
        .find(|file| fs::symlink_metadata(file).is_ok())
        && regular(file)
        && let Some(providers) = fs::read_to_string(file)
            .ok()
            .and_then(|s| crate::yaml::parse(&s).ok())
            .and_then(|doc| doc.as_mapping()?.get_mapping("providers"))
    {
        for (key, value) in providers.iter() {
            if let (yaml_edit::YamlNode::Scalar(id), yaml_edit::YamlNode::Mapping(_)) = (key, value)
            {
                registered.insert(id.as_string());
            }
        }
    }
    // MCP OAuth credentials share the table. Their IDs can include server URLs, so
    // exclude both generations of stock isManagedMCPOAuthCredentialId at the source.
    if let Some(db) = profile_db(dir)
        && let Ok(mut query) = db.prepare(
            "SELECT DISTINCT provider FROM auth_credentials WHERE disabled_cause IS NULL
             AND provider NOT GLOB 'mcp_oauth_*' AND provider NOT GLOB 'mcp_oauth:*'",
        )
        && let Ok(rows) = query.query_map([], |row| row.get::<_, String>(0))
    {
        registered.extend(rows.flatten());
    }
    registered
}

pub(super) fn unregistered(dir: &Path) -> Vec<&'static str> {
    let active = registered(dir);
    registration_gated()
        .iter()
        .copied()
        .filter(|id| !active.contains(*id))
        .collect()
}

/// Only the profile's own regular files may participate in SQLite reads. Never
/// hold up account listing while a concurrent login has the database locked.
pub(crate) fn profile_db(dir: &Path) -> Option<Connection> {
    let path = dir.join("agent.db");
    if !fs::symlink_metadata(&path).is_ok_and(|m| m.is_file())
        || ["agent.db-wal", "agent.db-shm", "agent.db-journal"]
            .iter()
            .any(|name| fs::symlink_metadata(dir.join(name)).is_ok_and(|m| !m.is_file()))
    {
        return None;
    }
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    db.busy_timeout(Duration::ZERO).ok()?;
    Some(db)
}

pub const GET: [&str; 4] = ["config", "get", "disabledProviders", "--json"];

// Forward only stock's explicit config overlays. Its cwd and PI_CONFIG_FILES are already the
// request's own. A Windows cmd shim receives prequoted arguments.
pub fn config_args(args: &[String], shell: bool) -> Vec<String> {
    let mut selected = Vec::new();
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let raw = if shell { arg.trim_matches('"') } else { arg };
        if raw == "--" {
            break;
        }
        if raw == "--config" {
            selected.push(arg.clone());
            selected.extend(args.next().cloned());
        } else if raw.starts_with("--config=") {
            selected.push(arg.clone());
        }
    }
    selected
}

pub fn append(args: &mut Vec<String>, file: &Path, shell: bool) {
    let at = args
        .iter()
        .position(|arg| arg.trim_matches('"') == "--")
        .unwrap_or(args.len());
    let config = ["--config".to_owned(), file.to_string_lossy().into_owned()].map(|s| {
        if shell {
            crate::agent::backends::detect::quote_cmd_arg(&s)
        } else {
            s
        }
    });
    args.splice(at..at, config);
}

/// Catalog refreshes and the role adapter build the same raw argv. The tab lane receives an
/// already-quoted Windows shim command, so it builds its probe through its usual launcher.
pub async fn apply(
    spec: &mut crate::agent::backends::detect::CliCommandSpec,
    cwd: &Path,
    env: &BTreeMap<String, String>,
    dir: &Path,
) -> Result<Option<NamedTempFile>, String> {
    let mut get = spec.clone();
    get.args = GET.map(String::from).to_vec();
    get.args.extend(config_args(&spec.args, false));
    let probe =
        crate::agent::backends::detect::build_tokio_command(&get, Some(cwd), env, &["CLAUDECODE"]);
    let policy = overlay(dir, probe).await?;
    if let Some(file) = &policy {
        append(&mut spec.args, file.path(), false);
    }
    Ok(policy)
}

pub async fn overlay(dir: &Path, mut probe: Command) -> Result<Option<NamedTempFile>, String> {
    let missing = unregistered(dir);
    if missing.is_empty() {
        return Ok(None);
    }
    probe
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(unix)]
    crate::sys::own_group(probe.as_std_mut());
    let failure =
        || "Could not read the isolated OMP account's disabledProviders setting.".to_owned();
    let (mut child, mut tree) =
        crate::agent::backends::detect::spawn_managed_child(&mut probe, "OMP provider policy")
            .map_err(|_| failure())?;
    let mut stdout = child.stdout.take().ok_or_else(failure)?;
    let read = async {
        let mut bytes = Vec::new();
        let n = (&mut stdout)
            .take(64 * 1024 + 1)
            .read_to_end(&mut bytes)
            .await
            .ok()?;
        if n > 64 * 1024 || !child.wait().await.ok()?.success() {
            return None;
        }
        #[derive(Deserialize)]
        struct Setting {
            key: String,
            value: Vec<String>,
        }
        let setting: Setting = serde_json::from_slice(&bytes).ok()?;
        (setting.key == "disabledProviders").then_some(setting.value)
    };
    let answer = tokio::time::timeout(Duration::from_secs(15), read)
        .await
        .ok()
        .flatten();
    let Some(mut providers) = answer else {
        tree.terminate_and_wait(&mut child).await;
        return Err(failure());
    };
    tree.mark_reaped();
    for provider in missing {
        if !providers.iter().any(|id| id == provider) {
            providers.push(provider.into());
        }
    }
    let mut file = tempfile::Builder::new()
        .prefix("momo-omp-policy-")
        .suffix(".yml")
        .tempfile()
        .map_err(|_| "Could not create the isolated OMP settings overlay.")?;
    writeln!(
        file,
        "{}",
        serde_json::json!({"disabledProviders":providers})
    )
    .map_err(|_| "Could not write the isolated OMP settings overlay.")?;
    Ok(Some(file))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    #[test]
    fn registration_only_counts_account_local_providers_or_active_rows() {
        let dir = tempfile::tempdir().unwrap();
        let models = dir.path().join("models.yaml");
        fs::write(&models, "providers:\n  openai: {}\n").unwrap();
        assert_eq!(
            unregistered(dir.path()),
            ["amazon-bedrock", "bedrock-mantle", "apple"]
        );
        fs::write(&models, "providers:\n  bedrock-mantle: {}\n  apple: {}\n").unwrap();
        assert_eq!(unregistered(dir.path()), ["amazon-bedrock"]);
        let db = Connection::open(dir.path().join("agent.db")).unwrap();
        db.execute_batch("CREATE TABLE auth_credentials(provider TEXT, disabled_cause TEXT); INSERT INTO auth_credentials VALUES ('amazon-bedrock','signed out'), ('openai',NULL);").unwrap();
        assert_eq!(unregistered(dir.path()), ["amazon-bedrock"]);
        db.execute(
            "UPDATE auth_credentials SET disabled_cause=NULL WHERE provider='amazon-bedrock'",
            [],
        )
        .unwrap();
        assert!(unregistered(dir.path()).is_empty());
        fs::remove_file(models).unwrap();
        assert_eq!(unregistered(dir.path()), ["bedrock-mantle", "apple"]);
    }

    /// Stock lists `apple/on-device` ("Apple AFM 3 Core Advanced") with no sign-in on an Apple
    /// silicon Mac with Apple Intelligence on, unless `disabledProviders` names it (#613).
    #[test]
    fn apples_on_device_model_stays_off_until_the_profile_registers_it() {
        let dir = tempfile::tempdir().unwrap();
        assert!(unregistered(dir.path()).contains(&"apple"));
        let models = dir.path().join("models.yml");
        fs::write(&models, "providers:\n  apple: {}\n").unwrap();
        assert!(!unregistered(dir.path()).contains(&"apple"));
        fs::remove_file(models).unwrap();
        let db = Connection::open(dir.path().join("agent.db")).unwrap();
        db.execute_batch("CREATE TABLE auth_credentials(provider TEXT, disabled_cause TEXT); INSERT INTO auth_credentials VALUES ('apple','signed out');").unwrap();
        assert!(unregistered(dir.path()).contains(&"apple"));
        db.execute("UPDATE auth_credentials SET disabled_cause=NULL", [])
            .unwrap();
        assert!(!unregistered(dir.path()).contains(&"apple"));
    }

    #[test]
    fn only_pass_config_overlays_to_the_stock_settings_query() {
        let args = [
            "--mode",
            "rpc-ui",
            "--config",
            "a b",
            "--config=c",
            "--",
            "--config=d",
        ]
        .map(String::from);
        assert_eq!(config_args(&args, false), ["--config", "a b", "--config=c"]);
        let quoted = args.map(|arg| format!("\"{arg}\""));
        assert_eq!(
            config_args(&quoted, true),
            ["\"--config\"", "\"a b\"", "\"--config=c\""]
        );
    }

    // Requires installed stock omp and aws. All settings, credentials, roles and AWS endpoints
    // belong to the fixture. No provider inference or AWS service call is made.
    #[tokio::test]
    #[ignore = "requires installed stock omp and aws CLIs"]
    async fn stock_catalog_smol_and_aws_shell_use_the_isolated_account_policy() {
        use std::collections::BTreeMap;
        use tokio::io::AsyncWriteExt;
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("host");
        let registry =
            crate::accounts::AccountRegistry::new(home.join("momo")).with_host_home(&home);
        let added = registry
            .add_omp(crate::accounts::AddOmpRequest {
                label: "OMP".into(),
                mode: crate::accounts::OmpAddMode::Isolated,
            })
            .account
            .unwrap();
        let isolation = registry.resolve_session(&added.id).unwrap().isolated_env;
        let account = std::path::PathBuf::from(&isolation["OMP_AGENT_DIR"]);
        let old = home.join(".omp/profiles/old/agent");
        fs::create_dir_all(&old).unwrap();
        fs::write(home.join(".omp/.env"), "ANTHROPIC_API_KEY=host-only\n").unwrap();
        fs::write(
            old.join("models.yml"),
            "providers: {anthropic: {apiKey: old}}",
        )
        .unwrap();
        let project = temp.path().join("project");
        for dir in [&account, &project.join(".omp"), &home.join(".aws")] {
            fs::create_dir_all(dir).unwrap();
        }
        fs::write(
            home.join(".aws/credentials"),
            "[fixture]\naws_access_key_id=fixture\naws_secret_access_key=fixture\n",
        )
        .unwrap();
        fs::write(
            home.join(".aws/config"),
            "[profile fixture]\nregion=us-west-2\n",
        )
        .unwrap();
        fs::write(
            account.join("models.yml"),
            "providers:\n  openai:\n    apiKey: fixture\n    baseUrl: http://127.0.0.1:1/v1\n",
        )
        .unwrap();
        fs::write(
            project.join(".omp/config.yml"),
            "disabledProviders: [openrouter]\n",
        )
        .unwrap();
        let mut env: BTreeMap<_, _> = [
            "PATH",
            "SystemRoot",
            "ComSpec",
            "PATHEXT",
            "TMPDIR",
            "TEMP",
            "TMP",
        ]
        .into_iter()
        .filter_map(|k| std::env::var(k).ok().map(|v| (k.to_owned(), v)))
        .collect();
        for (key, value) in [
            ("HOME", home.clone()),
            ("USERPROFILE", home.clone()),
            ("APPDATA", home.join("roaming")),
            ("LOCALAPPDATA", home.join("local")),
            ("OMP_DAEMON_DIR", temp.path().join("daemon")),
        ] {
            env.insert(key.to_owned(), value.to_string_lossy().into_owned());
        }
        for (k, v) in [
            ("OMP_PROFILE", "old"),
            ("PI_PROFILE", "old"),
            ("AWS_PROFILE", "fixture"),
            ("AWS_REGION", "us-west-2"),
            ("AWS_EC2_METADATA_DISABLED", "true"),
            ("OMP_AUTH_ENCRYPT", "false"),
            ("OMP_DAEMON_IDLE_GRACE_MS", "0"),
            ("OTEL_SDK_DISABLED", "true"),
            ("HTTP_PROXY", "http://127.0.0.1:1"),
            ("HTTPS_PROXY", "http://127.0.0.1:1"),
            ("ALL_PROXY", "http://127.0.0.1:1"),
        ] {
            env.insert(k.into(), v.into());
        }
        env.extend(isolation);
        let command = |args: &[&str]| {
            let mut cmd = Command::new("omp");
            cmd.current_dir(&project)
                .env_clear()
                .envs(&env)
                .args(args)
                .kill_on_drop(true);
            cmd
        };
        let policy = overlay(&account, command(&GET)).await.unwrap().unwrap();
        let file = policy.path().to_str().unwrap();
        for (flags, available) in [(vec![], true), (vec!["--config", file], false)] {
            let output = command(&["models", "refresh", "--json", "--no-extensions"])
                .args(flags)
                .output()
                .await
                .unwrap();
            assert!(output.status.success());
            let answer: Value = serde_json::from_slice(&output.stdout).unwrap();
            let rows = answer["models"].as_array().unwrap();
            let has = |provider: &str| rows.iter().any(|row| row["provider"] == provider);
            assert!(has("openai"));
            assert!(!has("anthropic"));
            assert!(!old.join("agent.db").exists());
            assert!(!has("openrouter"));
            for provider in ["amazon-bedrock", "bedrock-mantle"] {
                assert_eq!(has(provider), available, "{provider}");
            }
            // Listed without the overlay only on an Apple silicon Mac with Apple Intelligence on.
            assert!(available || !has("apple"));
        }
        let mut child = command(&[
            "--mode",
            "rpc",
            "--no-session",
            "--no-extensions",
            "--model",
            "@smol",
            "--config",
            file,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        for request in [
            json!({"id":"role","type":"get_state"}),
            json!({"id":"shell","type":"bash","command":"bun -p \"JSON.stringify([process.env.HOME,process.env.AWS_PROFILE,process.env.AWS_REGION])\" && aws configure get region"}),
        ] {
            stdin
                .write_all(format!("{request}\n").as_bytes())
                .await
                .unwrap();
        }
        drop(stdin);
        let output = child.wait_with_output().await.unwrap();
        assert!(output.status.success());
        let rows: Vec<Value> = String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect();
        let answer = |id: &str| {
            rows.iter()
                .find(|row| row["id"] == id && row["success"] == true)
                .unwrap()
        };
        assert_eq!(answer("role")["data"]["model"]["provider"], "openai");
        let text = answer("shell")["data"]["output"].as_str().unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(text.lines().next().unwrap()).unwrap(),
            json!([home, "fixture", "us-west-2"])
        );
        assert_eq!(text.lines().last(), Some("us-west-2"));
    }
}
