//! Read a registered OMP profile without starting a chat. Stock owns OAuth refresh,
//! sealed credentials and provider-specific usage APIs. Never import a CLI login
//! or use an ambient provider key as the identity of an OMP account.
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::AsyncReadExt;

use super::{Hold, Outcome, RATE_LIMIT_HOLD_MS, Target, reset_ms, send_json};
use crate::accounts::{AccountRegistry, omp_policy};
use crate::agent::backends::detect::{
    CliCommandSpec, build_tokio_command, detect_cli_in, spawn_managed_child,
};
use crate::agent::cli_manager::versions::is_newer;
use crate::agent::types::BackendId;
use crate::tailscale::compare_versions;
use crate::usage::{
    Reading, UsageSource, UsageWindow, WindowKind, WindowStatus, normalize::stock_readings,
};

const GEMINI: &str = "google-gemini-cli";
const QUOTA: &str = "https://cloudcode-pa.googleapis.com/v1internal:retrieveUserQuota";
const ULTRA: &str = "google-ai-ultra";
/// The first omp whose Google AI Ultra reader asks Google's account-wide quota (`GET /v1alpha:getUsagePerUserQuota`).
/// Google answers the per-model query of older ones (`/v1alpha/models/<model>:getUsagePerUserQuota`) with an empty
/// `{}` for every plan model, so they report no usage for the provider at all (omp 19.5.1, 14 Dec 2026).
const ULTRA_USAGE_OMP: &str = "19.6.0";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Gemini {
    access: String,
    project_id: String,
    email: Option<String>,
    expires: Option<u64>,
}

#[derive(Default)]
struct Profile {
    providers: HashSet<String>,
    gemini: Vec<(i64, Gemini)>,
}

fn profile(dir: &Path) -> Option<Profile> {
    let db = omp_policy::profile_db(dir)?;
    // Only the legacy Gemini CLI route lacks a stock usage provider. Leave all
    // other credentials in stock, including every sealed value.
    let mut query = db.prepare(
        "SELECT id, provider, CASE WHEN provider = ?1 AND length(data) <= 65536 THEN data END
         FROM auth_credentials WHERE credential_type = 'oauth' AND disabled_cause IS NULL ORDER BY id"
    ).ok()?;
    let mut rows = query.query([GEMINI]).ok()?;
    let mut result = Profile::default();
    while let Some(row) = rows.next().ok()? {
        result.providers.insert(row.get(1).ok()?);
        if let Ok(raw) = row.get::<_, String>(2)
            && let Ok(credential) = serde_json::from_str::<Gemini>(&raw)
            && !credential.access.is_empty()
            && !credential.project_id.is_empty()
            && credential
                .expires
                .is_none_or(|t| t > crate::clock::now_ms())
        {
            result.gemini.push((row.get(0).ok()?, credential));
        }
    }
    Some(result)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Snapshot {
    reports: Vec<Value>,
    // Stock only lists accounts with an actual usage adapter here. A local
    // login without an endpoint is not a failed read.
    #[serde(default)]
    accounts_without_usage: Vec<Value>,
}

fn snapshot(bytes: &[u8], success: bool) -> Result<Snapshot, &'static str> {
    // A failure beside a usable report must never discard that report.
    match serde_json::from_slice::<Snapshot>(bytes) {
        Ok(snapshot) if success || !snapshot.reports.is_empty() => Ok(snapshot),
        _ if !success => Err("no_report"),
        _ => Err("unreadable"),
    }
}

/// The omp the profile's sessions run, in their environment and folder.
struct Omp {
    binary: PathBuf,
    is_windows: bool,
    env: BTreeMap<String, String>,
    cwd: PathBuf,
}

impl Omp {
    async fn find(
        registry: &AccountRegistry,
        target: &Target,
        dir: &Path,
    ) -> Result<Self, &'static str> {
        let mut env = target.env.clone();
        for key in ["PI_CODING_AGENT_DIR", "OMP_AGENT_DIR"] {
            env.insert(key.into(), dir.to_string_lossy().into_owned());
        }
        let (env, cwd, discovery) = registry
            .catalog_cli_env(BackendId::Omp, env)
            .await
            .map_err(|_| "credential")?;
        let binary = detect_cli_in(BackendId::Omp, &discovery)
            .binary_path
            .ok_or("binary_missing")?;
        Ok(Self {
            binary,
            is_windows: discovery.is_windows,
            env,
            cwd,
        })
    }

    fn command(&self, args: &[&str]) -> CliCommandSpec {
        let args = args.iter().map(|arg| (*arg).to_owned()).collect();
        CliCommandSpec::new(self.binary.clone(), args, self.is_windows)
    }

    /// `omp <args>` as a managed process tree, its stdout capped at `limit` bytes and bounded by `deadline`; the tree
    /// is ended whatever happens, so a Windows `.cmd` shim that hangs leaves no child behind.
    async fn run(
        &self,
        what: &str,
        args: &[&str],
        limit: u64,
        deadline: Duration,
    ) -> Result<Ran, &'static str> {
        let mut cmd = build_tokio_command(
            &self.command(args),
            Some(&self.cwd),
            &self.env,
            &["PI_PROFILE", "OMP_PROFILE", "CLAUDECODE"],
        );
        cmd.stderr(Stdio::null());
        let (mut child, mut tree) =
            spawn_managed_child(&mut cmd, what).map_err(|_| "binary_missing")?;
        drop(child.stdin.take());
        let result = tokio::time::timeout(deadline, async {
            let mut stdout = Vec::new();
            let size = child
                .stdout
                .take()
                .ok_or("no_report")?
                .take(limit + 1)
                .read_to_end(&mut stdout)
                .await
                .map_err(|_| "unreadable")?;
            if size as u64 > limit {
                return Err("no_report");
            }
            let success = child.wait().await.is_ok_and(|s| s.success());
            Ok(Ran { stdout, success })
        })
        .await
        .unwrap_or(Err("timeout"));
        tree.terminate_and_wait(&mut child).await;
        result
    }

    async fn usage(&self) -> Result<Snapshot, &'static str> {
        let args = ["usage", "--json", "--no-extensions"];
        let ran = self
            .run("OMP usage", &args, 8 * 1024 * 1024, super::READ_BOUND)
            .await?;
        snapshot(&ran.stdout, ran.success)
    }

    /// The omp's version, read only when a report is missing: its package's `package.json` when the launcher links one
    /// (no process), else what `omp --version` prints; unknown when neither says.
    async fn version(&self) -> Option<String> {
        if let Some(version) = momo_base::setup::omp::package_version(&self.binary).await
            && is_version(&version)
        {
            return Some(version);
        }
        let ran = self
            .run(
                "OMP version",
                &["--version"],
                64 * 1024,
                Duration::from_secs(10),
            )
            .await
            .ok()?;
        printed_version(&String::from_utf8_lossy(&ran.stdout))
    }
}

struct Ran {
    stdout: Vec<u8>,
    success: bool,
}

/// A dotted semver `compare_versions` can order (`19.6.0`, `19.6.0-beta.1`).
fn is_version(text: &str) -> bool {
    text.contains('.') && compare_versions(text, "0").is_some()
}

/// The version `omp --version` printed (`omp/19.6.0-beta.1`, prerelease kept): the line that starts with `omp/`, else
/// a line that is only a version. Other lines (Bun's warnings, a notice naming another tool's `1.3.4`) are never read.
fn printed_version(output: &str) -> Option<String> {
    let lines = output.lines().map(str::trim);
    lines
        .clone()
        .find_map(|line| {
            let version = line.strip_prefix("omp/")?.split_whitespace().next()?;
            is_version(version).then_some(version)
        })
        .or_else(|| lines.clone().find(|line| is_version(line)))
        .map(str::to_owned)
}

/// The profile's Google AI Ultra sign-in is the one reader that measured nothing: nothing else it holds went unread, so a
/// passing failure of another provider never stands for the whole account (#595).
fn only_ultra_unreported(providers: &HashSet<String>, snapshot: &Snapshot) -> bool {
    providers.contains(ULTRA)
        && snapshot.unreported(ULTRA)
        && !providers.contains(GEMINI)
        && !providers
            .iter()
            .any(|provider| provider != ULTRA && snapshot.unreported(provider))
}

/// Why a read that measured nothing failed; `None` when no sign-in of the profile has a usage reader.
fn unmeasured(
    providers: &HashSet<String>,
    snapshot: &Snapshot,
    omp_version: Option<&str>,
) -> Option<String> {
    if only_ultra_unreported(providers, snapshot)
        && omp_version.is_some_and(|installed| is_newer(ULTRA_USAGE_OMP, Some(installed)))
    {
        return Some(format!("omp_update:{ULTRA_USAGE_OMP}"));
    }
    (providers.contains(GEMINI)
        || providers
            .iter()
            .any(|provider| snapshot.unreported(provider)))
    .then(|| "no_report".to_owned())
}

impl Snapshot {
    /// Stock has a usage reader for `provider` but it reported nothing for the profile's sign-in.
    fn unreported(&self, provider: &str) -> bool {
        self.accounts_without_usage
            .iter()
            .any(|account| account["provider"].as_str() == Some(provider))
    }
}

fn gemini_windows(body: &Value) -> Vec<UsageWindow> {
    let mut windows: Vec<_> = body["buckets"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|bucket| {
            let name = bucket["modelId"].as_str()?.trim();
            let left = bucket["remainingFraction"].as_f64()?;
            if name.is_empty() || !(0.0..=1.0).contains(&left) {
                return None;
            }
            let used = 1.0 - left;
            Some(UsageWindow {
                id: name.to_owned(),
                label: name.to_owned(),
                kind: WindowKind::Model,
                used: Some(used),
                resets_at_ms: reset_ms(bucket.get("resetTime")),
                status: WindowStatus::from_used(used),
                duration_ms: None,
                group: None,
            })
        })
        .collect();
    crate::usage::normalize::dedupe_windows(&mut windows);
    windows
}

pub(super) async fn read(registry: &AccountRegistry, target: &Target) -> Outcome {
    let Some(dir) = target
        .env
        .get("OMP_AGENT_DIR")
        .map(std::path::PathBuf::from)
        .or_else(|| registry.effective_host_home().map(|h| h.join(".omp/agent")))
    else {
        return Outcome::Skipped;
    };
    let Some(profile) = profile(&dir) else {
        return Outcome::Skipped;
    };
    if profile.providers.is_empty() {
        return Outcome::Skipped;
    }

    let omp = Omp::find(registry, target, &dir).await;
    let reports = match &omp {
        Ok(omp) => omp.usage().await,
        Err(reason) => Err(*reason),
    };
    let mut readings = reports
        .as_ref()
        .map(|s| stock_readings(&s.reports))
        .unwrap_or_default();
    readings.retain(|r| profile.providers.contains(&r.provider) && !r.windows.is_empty());
    let mut hold = Hold::None;
    if !readings.iter().any(|r| r.provider == GEMINI) {
        for (id, credential) in profile.gemini {
            let auth = format!("Bearer {}", credential.access);
            let body = json!({"project": credential.project_id}).to_string();
            let Ok(answer) = send_json(
                &target.user_data,
                QUOTA,
                &[
                    ("Authorization", &auth),
                    ("Content-Type", "application/json"),
                ],
                Some(body.as_bytes()),
            )
            .await
            else {
                continue;
            };
            if answer.status == 429 {
                if readings.is_empty() {
                    return Outcome::rate_limited_for(answer.retry_after_ms);
                }
                hold = Hold::RateLimited(answer.retry_after_ms.unwrap_or(RATE_LIMIT_HOLD_MS));
                break;
            }
            if answer.status != 200 {
                continue;
            }
            let Ok(value) = serde_json::from_slice(&answer.body) else {
                continue;
            };
            let windows = gemini_windows(&value);
            if !windows.is_empty() {
                readings.push(Reading {
                    provider: GEMINI.into(),
                    credential: Some(credential.email.unwrap_or_else(|| format!("#{id}"))),
                    plan: None,
                    windows,
                    fetched_at_ms: crate::clock::now_ms(),
                    source: UsageSource::OmpStock,
                    credits: None,
                    active: false,
                });
            }
        }
    }
    if readings.is_empty() {
        let snapshot = match reports {
            Ok(snapshot) => snapshot,
            Err(reason) => return Outcome::failed(reason),
        };
        let version = match &omp {
            Ok(omp) if only_ultra_unreported(&profile.providers, &snapshot) => omp.version().await,
            _ => None,
        };
        if let Some(reason) = unmeasured(&profile.providers, &snapshot, version.as_deref()) {
            return Outcome::failed(reason);
        }
    }
    Outcome::Stock { readings, hold }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What omp 19.5.1 printed for an isolated Google AI Ultra profile on 14 Dec 2026, identity removed: exit 0, no
    /// report, the sign-in listed as having a reader that measured nothing (Google answered its per-model query `{}`).
    const ULTRA_UNREPORTED: &str = r#"{"generatedAt":1797189158962,"reports":[],"accountsWithoutUsage":[{"provider":"google-ai-ultra","type":"oauth"}],"disabledCredentials":[],"capacity":{}}"#;

    fn holding(providers: &[&str]) -> HashSet<String> {
        providers.iter().map(|p| (*p).to_owned()).collect()
    }

    #[test]
    fn an_unreported_ultra_sign_in_names_the_omp_that_reads_it() {
        let unreported = snapshot(ULTRA_UNREPORTED.as_bytes(), true).unwrap();
        let ultra = holding(&[ULTRA]);
        let reason = |version| unmeasured(&ultra, &unreported, version);
        assert_eq!(reason(Some("19.5.1")).as_deref(), Some("omp_update:19.6.0"));
        assert_eq!(
            reason(Some("19.4.11")).as_deref(),
            Some("omp_update:19.6.0")
        );
        // A prerelease of the reader's release came before it.
        assert_eq!(
            reason(Some("19.6.0-beta.1")).as_deref(),
            Some("omp_update:19.6.0")
        );
        // A current reader that still measured nothing failed for another reason.
        assert_eq!(reason(Some("19.6.0")).as_deref(), Some("no_report"));
        assert_eq!(reason(Some("20.0.0")).as_deref(), Some("no_report"));
        assert_eq!(reason(None).as_deref(), Some("no_report"));
        // A sign-in stock has no reader for is no failed read.
        let without = snapshot(br#"{"reports":[],"accountsWithoutUsage":[]}"#, true).unwrap();
        assert_eq!(unmeasured(&ultra, &without, Some("19.5.1")), None);
        assert_eq!(
            unmeasured(&holding(&["anthropic"]), &unreported, Some("19.5.1")),
            None
        );
        // Beside a sign-in stock does read, Ultra alone is still what the omp cannot measure.
        assert_eq!(
            unmeasured(&holding(&["anthropic", ULTRA]), &unreported, Some("19.5.1")).as_deref(),
            Some("omp_update:19.6.0")
        );
    }

    /// The omp Momo's updater moves to unasked is exactly the tested one (`src/shared/omp-tested.json`,
    /// `tools/omp` `pinned_target`): below the reader's release it held omp 19.6.0 as untested and every Ultra sign-in
    /// kept asking for an update Momo itself never made (#603).
    #[test]
    fn the_tested_omp_reads_google_ai_ultra_usage() {
        let pin: Value = serde_json::from_str(include_str!(
            "../../../../../../../src/shared/omp-tested.json"
        ))
        .unwrap();
        let tested = pin["version"].as_str().unwrap();
        assert!(is_version(tested), "{tested}");
        assert!(
            !is_newer(ULTRA_USAGE_OMP, Some(tested)),
            "tested omp {tested} is below {ULTRA_USAGE_OMP}"
        );
    }

    /// Another sign-in of the profile that missed its read too, or the Gemini CLI route Momo reads itself, means the
    /// read failed for more than the omp: it stays a passing `no_report`, which keeps the account's last figures and
    /// its place in rotation, never a lasting "update omp" (#595).
    #[test]
    fn ultra_names_the_omp_only_when_it_is_the_one_sign_in_left_unmeasured() {
        let both = snapshot(
            br#"{"reports":[],"accountsWithoutUsage":[{"provider":"anthropic","type":"oauth"},{"provider":"google-ai-ultra","type":"oauth"}]}"#,
            true,
        )
        .unwrap();
        assert_eq!(
            unmeasured(&holding(&["anthropic", ULTRA]), &both, Some("19.5.1")).as_deref(),
            Some("no_report")
        );
        let ultra = snapshot(ULTRA_UNREPORTED.as_bytes(), true).unwrap();
        assert_eq!(
            unmeasured(&holding(&[GEMINI, ULTRA]), &ultra, Some("19.5.1")).as_deref(),
            Some("no_report")
        );
        assert!(!only_ultra_unreported(
            &holding(&["anthropic", ULTRA]),
            &both
        ));
        assert!(only_ultra_unreported(
            &holding(&["anthropic", ULTRA]),
            &ultra
        ));
    }

    #[test]
    fn the_printed_version_is_the_omp_line_never_a_warning_beside_it() {
        let cases: &[(&str, Option<&str>)] = &[
            ("omp/19.5.1\n", Some("19.5.1")),
            ("omp/19.6.0-beta.1\r\n", Some("19.6.0-beta.1")),
            (
                "warn: bun 1.3.4 is older than 1.3.x\nomp/20.0.1\n",
                Some("20.0.1"),
            ),
            ("omp/19.5.1 darwin-arm64 bun-1.3.4\n", Some("19.5.1")),
            ("notice: 1.3.4 was found\n19.6.0\n", Some("19.6.0")),
            ("warn: bun 1.3.4 is older than 1.3.x\n", None),
            ("omp/unknown\n", None),
            ("", None),
        ];
        for (output, expected) in cases {
            assert_eq!(printed_version(output).as_deref(), *expected, "{output:?}");
        }
    }

    /// An isolated OMP profile signed in to `providers`, read by the stand-in `bin/omp` its registry finds on `PATH`.
    #[cfg(unix)]
    fn stand_in(providers: &[&str]) -> (tempfile::TempDir, AccountRegistry, Target) {
        use crate::accounts::{AddOmpRequest, OmpAddMode};
        use crate::agent::backends::detect::DiscoveryEnv;
        use crate::usage::active;
        let temp = tempfile::tempdir().unwrap();
        let bin = temp.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let registry = AccountRegistry::new(temp.path().join("momo"))
            .with_host_home(temp.path())
            .with_discovery_env(DiscoveryEnv {
                path_dirs: vec![bin],
                extra_dirs: Vec::new(),
                managed_dirs: Vec::new(),
                managed_first: Vec::new(),
                pathext: Vec::new(),
                is_windows: false,
            });
        registry
            .add_omp(AddOmpRequest {
                label: "OMP".into(),
                mode: OmpAddMode::Isolated,
            })
            .account
            .unwrap();
        let target = active::targets(&registry, &[], false).pop().unwrap();
        let dir = PathBuf::from(&target.env["OMP_AGENT_DIR"]);
        let db = rusqlite::Connection::open(dir.join("agent.db")).unwrap();
        db.execute_batch(
            "CREATE TABLE auth_credentials(id INTEGER PRIMARY KEY, provider TEXT, credential_type TEXT,
               data TEXT, disabled_cause TEXT);",
        )
        .unwrap();
        for provider in providers {
            db.execute(
                "INSERT INTO auth_credentials(provider, credential_type, data) VALUES(?1, 'oauth', 'sealed')",
                [provider],
            )
            .unwrap();
        }
        (temp, registry, target)
    }

    /// A stand-in omp at `path`: `--version` leaves `marker` and prints `version`, `usage` prints `usage`.
    #[cfg(unix)]
    fn write_omp(path: &Path, version: &str, usage: &str, marker: &Path) {
        use std::os::unix::fs::PermissionsExt;
        let json = path.with_extension("usage.json");
        std::fs::write(&json, usage).unwrap();
        std::fs::write(
            path,
            format!(
                "#!/bin/sh\n\
                 if [ \"$1\" = --version ]; then touch '{}'; printf '%s\\n' '{version}'; exit 0; fi\n\
                 if [ \"$*\" = 'usage --json --no-extensions' ]; then cat '{}'; exit 0; fi\n\
                 exit 2\n",
                marker.display(),
                json.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// The owner's failure end to end through a stand-in omp: the read asks its version only because the Google AI
    /// Ultra report is missing, and says which omp reads it instead of an unexplained failure. Bun's warnings beside
    /// the version, and a prerelease of the reader's release, never pass for it.
    #[cfg(unix)]
    #[tokio::test]
    async fn an_omp_older_than_the_ultra_reader_is_named_instead_of_a_failed_read() {
        let (temp, registry, target) = stand_in(&[ULTRA]);
        let omp = temp.path().join("bin/omp");
        let marker = temp.path().join("asked");
        let warning = "warn: bun 1.3.4 is older than 1.3.x";
        for (version, expected) in [
            (format!("{warning}\nomp/19.5.1"), "omp_update:19.6.0"),
            ("omp/19.6.0-beta.1".to_owned(), "omp_update:19.6.0"),
            ("omp/19.6.0".to_owned(), "no_report"),
            (format!("{warning}\nomp/20.0.1"), "no_report"),
        ] {
            let _ = std::fs::remove_file(&marker);
            write_omp(&omp, &version, ULTRA_UNREPORTED, &marker);
            assert_eq!(
                read(&registry, &target).await,
                Outcome::failed(expected),
                "{version}"
            );
            assert!(marker.exists(), "{version}: asked for its version");
        }
    }

    /// A launcher that links its package says its version without a process: the `package.json` beside the `dist`
    /// it runs, prerelease kept.
    #[cfg(unix)]
    #[tokio::test]
    async fn the_omp_package_names_its_version_without_running_it() {
        let (temp, registry, target) = stand_in(&[ULTRA]);
        let package = temp.path().join("pkg");
        std::fs::create_dir_all(package.join("dist")).unwrap();
        std::fs::write(
            package.join("package.json"),
            r#"{"name":"@oh-my-pi/pi-coding-agent","version":"19.6.0-beta.1"}"#,
        )
        .unwrap();
        let cli = package.join("dist/cli.js");
        let marker = temp.path().join("asked");
        write_omp(&cli, "omp/20.0.0", ULTRA_UNREPORTED, &marker);
        std::os::unix::fs::symlink(&cli, temp.path().join("bin/omp")).unwrap();
        assert_eq!(
            read(&registry, &target).await,
            Outcome::failed("omp_update:19.6.0")
        );
        assert!(!marker.exists(), "read the package, not `omp --version`");
    }

    /// A profile whose Anthropic sign-in missed its read beside Ultra failed for more than its omp: no version is
    /// asked, and the read stays a passing `no_report`.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_mixed_profile_that_missed_more_than_ultra_is_a_passing_miss() {
        let (temp, registry, target) = stand_in(&["anthropic", ULTRA]);
        let marker = temp.path().join("asked");
        write_omp(
            &temp.path().join("bin/omp"),
            "omp/19.5.1",
            r#"{"reports":[],"accountsWithoutUsage":[{"provider":"anthropic","type":"oauth"},{"provider":"google-ai-ultra","type":"oauth"}]}"#,
            &marker,
        );
        assert_eq!(read(&registry, &target).await, Outcome::failed("no_report"));
        assert!(!marker.exists(), "no version asked");
    }

    /// Reads a real OMP profile the way `usage:refresh` does (stock may renew its sign-in, as on every read) and prints
    /// each provider's windows, never a credential:
    /// `MOMO_LIVE_OMP_DIR=<agent dir> cargo test -p momo-agent --lib live_omp_profile -- --ignored --nocapture`. The
    /// first `omp` on `PATH` reads it.
    #[tokio::test]
    #[ignore = "reads the real OMP profile MOMO_LIVE_OMP_DIR names"]
    async fn live_omp_profile_reports_its_windows() {
        let Ok(dir) = std::env::var("MOMO_LIVE_OMP_DIR") else {
            return;
        };
        let temp = tempfile::tempdir().unwrap();
        let registry = AccountRegistry::new(temp.path().to_path_buf());
        let mut env: BTreeMap<String, String> = [
            ("OMP_AGENT_DIR", dir.as_str()),
            ("PI_CODING_AGENT_DIR", dir.as_str()),
            ("OMP_PROFILE", "default"),
            ("PI_PROFILE", "default"),
        ]
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value.to_owned()))
        .collect();
        if let Ok(path) = std::env::var("PATH") {
            env.insert("PATH".into(), path);
        }
        let target = Target {
            account_id: "live".into(),
            backend: BackendId::Omp,
            env,
            user_data: temp.path().to_path_buf(),
        };
        let outcome = read(&registry, &target).await;
        let Outcome::Stock { readings, .. } = outcome else {
            let failure = match outcome {
                Outcome::Failed { message, .. } => message,
                _ => "skipped".to_owned(),
            };
            panic!("the profile's usage read failed: {failure}");
        };
        for reading in &readings {
            for window in &reading.windows {
                println!(
                    "{} {} {:?} used={:?} resets_at_ms={:?}",
                    reading.provider, window.id, window.kind, window.used, window.resets_at_ms
                );
            }
        }
        assert!(
            readings
                .iter()
                .any(|r| r.windows.iter().any(|w| w.used.is_some()))
        );
    }

    #[test]
    fn a_partial_stock_failure_keeps_usable_reports() {
        let body = br#"{"reports":[{"provider":"google-ai-ultra"}],"accountsWithoutUsage":[{"provider":"other"}]}"#;
        let partial = snapshot(body, false).unwrap();
        assert_eq!(partial.reports[0]["provider"], "google-ai-ultra");
        assert!(snapshot(br#"{"reports":[]}"#, false).is_err());
        assert!(snapshot(b"broken", true).is_err());
    }

    // Bun's preload supplies the provider replies before stock loads. No real
    // user files, credentials, or upstream requests participate in this test.
    #[tokio::test]
    #[ignore = "requires installed stock omp with Google AI Ultra usage"]
    async fn stock_omp_measures_each_oauth_provider_without_a_tab_or_host_sign_in() {
        use crate::accounts::{AddOmpRequest, OmpAddMode};
        use crate::usage::{UsageSort, UsageState, active, book_for_dir};
        use std::fs;
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("host");
        let registry = AccountRegistry::new(home.join("momo")).with_host_home(&home);
        let account = registry
            .add_omp(AddOmpRequest {
                label: "OMP".into(),
                mode: OmpAddMode::Isolated,
            })
            .account
            .unwrap();
        let mut target = active::targets(&registry, &[], false).pop().unwrap();
        let dir = std::path::PathBuf::from(&target.env["OMP_AGENT_DIR"]);
        for name in [
            "HOME",
            "USERPROFILE",
            "LOCALAPPDATA",
            "APPDATA",
            "OMP_DAEMON_DIR",
        ] {
            target
                .env
                .insert(name.into(), home.to_string_lossy().into_owned());
        }
        for (key, value) in [
            ("OMP_AUTH_ENCRYPT", "false"),
            ("OMP_DAEMON_IDLE_GRACE_MS", "0"),
            ("OTEL_SDK_DISABLED", "true"),
            ("HTTP_PROXY", "http://127.0.0.1:1"),
            ("HTTPS_PROXY", "http://127.0.0.1:1"),
            ("ALL_PROXY", "http://127.0.0.1:1"),
        ] {
            target.env.insert(key.into(), value.into());
        }
        fs::write(dir.join("bunfig.toml"), "preload = [\"./quota.ts\"]\n").unwrap();
        fs::write(dir.join("quota.ts"), r#"
globalThis.fetch = async url => {
  const path = new URL(String(url)).pathname;
  const resetTime = "2100-01-01T00:00:00Z";
  if (path.endsWith(":getUsagePerUserQuota")) return Response.json({quotaItems:[{type:"TOKENS",resetTime,remainingPercentage:87.5}]});
  if (path.endsWith("/oauth/usage")) return Response.json({five_hour:{utilization:46,resets_at:resetTime}});
  if (path.endsWith("/wham/usage")) return Response.json({rate_limit:{primary_window:{limit_window_seconds:18000,used_percent:66,reset_at:4102444800}}});
  return Response.json({});
};
"#).unwrap();
        // Initialize stock's schema.
        let omp = Omp::find(&registry, &target, &dir).await.unwrap();
        omp.usage().await.unwrap();
        let db = rusqlite::Connection::open(dir.join("agent.db")).unwrap();
        let add = |provider: &str| {
            db.execute("INSERT INTO auth_credentials(provider,credential_type,data) VALUES(?1,'oauth',?2)",
                [provider, r#"{"type":"oauth","access":"fixture","refresh":"fixture","expires":4102444800000,"email":"fixture@example.invalid","accountId":"fixture"}"#]).unwrap();
        };
        add("unsupported-auxiliary");
        let book = book_for_dir(registry.user_data());
        let now = crate::clock::now_ms();
        book.record_failure(&account.id, "no_report", false, now);
        let unsupported = read(&registry, &target).await;
        assert!(matches!(&unsupported, Outcome::Stock { readings, .. } if readings.is_empty()));
        active::apply(&registry, &book, &target, unsupported, now);
        let overview = || {
            book.overview(
                &registry.list().unwrap().accounts,
                UsageSort::default(),
                now,
            )
        };
        assert_eq!(overview().entries[0].state, UsageState::NoData);
        let expected = [
            ("google-ai-ultra", 0.125),
            ("anthropic", 0.46),
            ("openai-codex", 0.66),
        ];
        for (id, _) in expected {
            add(id);
        }
        drop(db);
        registry.list().unwrap();
        active::apply(
            &registry,
            &book,
            &target,
            read(&registry, &target).await,
            now,
        );
        let entries = overview().entries;
        assert_eq!(entries.len(), 3);
        for (id, used) in expected {
            let row = entries.iter().find(|r| r.provider == id).unwrap();
            assert_eq!(row.account_id, account.id);
            assert_eq!(row.state, UsageState::Ok);
            assert_eq!(row.peak, Some(used));
            assert_eq!(row.next_reset_ms, Some(4102444800000));
            if id == "google-ai-ultra" {
                assert!(row.windows.len() > 1);
            }
        }
    }

    #[test]
    fn gemini_user_quota_keeps_each_model_and_inverts_remaining_share() {
        let windows = gemini_windows(&json!({"buckets":[
            {"modelId":"gemini-pro","remainingFraction":0.25,"resetTime":"2026-12-10T00:00:00Z"},
            {"modelId":"gemini-flash","remainingFraction":0.0},
            {"modelId":"unmeasured"}, {"remainingFraction":0.75}
        ]}));
        assert_eq!(windows.len(), 2);
        assert_eq!(windows[0].used, Some(0.75));
        assert!(windows[0].resets_at_ms.is_some());
        assert_eq!(windows[1].status, WindowStatus::Exhausted);
    }
}
