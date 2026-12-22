//! Cross-platform installed-CLI and Direct-API discovery for macOS, Windows, and Linux.
//!
//! Resolves `claude`, `codex`, `agy` (Antigravity), and `omp` without Windows bare-name gotchas:
//! - On Windows, never matches extensionless POSIX shim scripts and never falls back to a bare
//!   command name that `CreateProcess` would search in `cwd` or `System32`.
//! - On Unix, verifies the file execute bit (`0o111`) before reporting a binary available.
//! - Follows the user-install-first rule: user `PATH` and well-known user directories always take
//!   precedence over managed copies.

use crate::relock::Relock;
use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::sync::Mutex as StdMutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::io::AsyncReadExt;
use tokio::process::{Child, ChildStderr, Command};
use tokio::sync::oneshot;

use crate::agent::types::{
    AgentError, BackendId, DirectApiProvider, DiscoverySource, InstallStatus, InstalledBackend,
    ProviderCliKind,
};

/// Safe runnable Windows extensions checked when `PATHEXT` is absent or overly broad.
const DEFAULT_WINDOWS_EXTS: &[&str] = &[".exe", ".cmd", ".bat", ".com"];

/// Descriptor mapping one CLI backend to its canonical executable stem and version probe flags.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CliDescriptor {
    pub backend: BackendId,
    pub binary_name: &'static str,
    pub version_args: &'static [&'static str],
}

/// Resolved executable + argv specification ready to spawn on macOS, Windows, or Linux.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CliCommandSpec {
    pub program: PathBuf,
    pub args: Vec<String>,
    /// True on Windows when `program` is a `.cmd` / `.bat` shim that must run via `%ComSpec%`.
    #[serde(default)]
    pub use_cmd_shim: bool,
}

impl CliCommandSpec {
    pub fn new(program: PathBuf, args: Vec<String>, is_windows: bool) -> Self {
        let use_cmd_shim = is_windows && is_windows_cmd_shim(&program);
        Self {
            program,
            args,
            use_cmd_shim,
        }
    }
}

/// Structured discovery report for one backend, including its resolved path and version probe spec.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstalledBackendInfo {
    pub backend: BackendId,
    pub binary_name: String,
    pub status: InstallStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<DiscoverySource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binary_path: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version_probe: Option<CliCommandSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

impl InstalledBackendInfo {
    pub fn is_available(&self) -> bool {
        self.status == InstallStatus::Available
    }

    /// Projects this detailed discovery report into the registry's [`InstalledBackend`] summary.
    pub fn to_installed_backend(&self) -> InstalledBackend {
        InstalledBackend {
            backend: self.backend,
            status: self.status,
            source: self.source,
            executable_path: self.binary_path.clone(),
            version: self.version.clone(),
            detail: self.detail.clone(),
        }
    }
}

/// Injectable filesystem/environment snapshot for deterministic cross-platform discovery.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveryEnv {
    pub path_dirs: Vec<PathBuf>,
    pub extra_dirs: Vec<PathBuf>,
    pub managed_dirs: Vec<PathBuf>,
    /// Binaries whose managed copy outranks the person's (their copy is outdated and Momo could not update it;
    /// `cli_manager`).
    pub managed_first: Vec<String>,
    pub pathext: Vec<String>,
    pub is_windows: bool,
}

impl DiscoveryEnv {
    /// Captures the live host environment plus Momo's managed CLI copies (`cli_manager`'s overlay), which is what every
    /// adapter, sign-in and catalog lookup resolves through, so a CLI Momo just installed is found at once.
    pub fn from_host() -> Self {
        let mut env = Self::from_host_system();
        let overlay = crate::agent::cli_manager::host_overlay();
        env.managed_dirs.extend(overlay.managed_dirs);
        env.managed_first.extend(overlay.managed_first);
        env
    }

    /// Match the CLI used by account probes and the updater, preserving the managed overlay.
    pub(crate) fn use_spawn_path(&mut self, host: &BTreeMap<String, String>) {
        let path = host.get("PATH").or_else(|| {
            if self.is_windows {
                host.get("Path")
            } else {
                None
            }
        });
        if let Some(path) = path.filter(|s| !s.is_empty()) {
            self.path_dirs = std::env::split_paths(path).collect();
        }
    }

    /// The live host environment alone (`PATH`, `PATHEXT`, and well-known user bin locations).
    ///
    /// `MOMO_TEST_CLI_DIRS` (a PATH-style list, empty for none), which a test launch sets, replaces both, so the
    /// developer's own `claude`/`codex`/`agy` never answer it (as `MOMO_TEST_BREW_DIRS` does for Homebrew).
    pub fn from_host_system() -> Self {
        let is_windows = cfg!(windows);
        if let Some(test) = std::env::var_os("MOMO_TEST_CLI_DIRS") {
            return Self {
                path_dirs: std::env::split_paths(&test)
                    .filter(|dir| !dir.as_os_str().is_empty())
                    .collect(),
                extra_dirs: Vec::new(),
                managed_dirs: Vec::new(),
                managed_first: Vec::new(),
                pathext: if is_windows {
                    parse_windows_pathext(std::env::var_os("PATHEXT").as_deref())
                } else {
                    Vec::new()
                },
                is_windows,
            };
        }
        let path_dirs = std::env::var_os("PATH")
            .map(|raw| std::env::split_paths(&raw).collect())
            .unwrap_or_default();
        let extra_dirs = default_extra_dirs(
            is_windows,
            std::env::var_os("HOME").map(PathBuf::from).as_deref(),
            std::env::var_os("USERPROFILE")
                .map(PathBuf::from)
                .as_deref(),
            std::env::var_os("APPDATA").map(PathBuf::from).as_deref(),
            std::env::var_os("LOCALAPPDATA")
                .map(PathBuf::from)
                .as_deref(),
        );
        let pathext = if is_windows {
            parse_windows_pathext(std::env::var_os("PATHEXT").as_deref())
        } else {
            Vec::new()
        };
        Self {
            path_dirs,
            extra_dirs,
            managed_dirs: Vec::new(),
            managed_first: Vec::new(),
            pathext,
            is_windows,
        }
    }
}

/// Returns the static CLI descriptor for each external CLI backend (`claude`, `codex`, `agy`, `omp`).
pub const fn cli_descriptor(backend: BackendId) -> Option<CliDescriptor> {
    match backend {
        BackendId::ProviderCli(ProviderCliKind::ClaudeCode) => Some(CliDescriptor {
            backend,
            binary_name: "claude",
            version_args: &["--version"],
        }),
        BackendId::ProviderCli(ProviderCliKind::Codex) => Some(CliDescriptor {
            backend,
            binary_name: "codex",
            version_args: &["--version"],
        }),
        BackendId::ProviderCli(ProviderCliKind::Antigravity) => Some(CliDescriptor {
            backend,
            binary_name: "agy",
            version_args: &["--version"],
        }),
        BackendId::Omp => Some(CliDescriptor {
            backend,
            binary_name: "omp",
            version_args: &["--version"],
        }),
        BackendId::ProviderCli(ProviderCliKind::GenericPty) | BackendId::DirectApi(_) => None,
    }
}

/// Returns `true` when `path` has a Windows `.cmd` or `.bat` batch shim extension.
pub fn is_windows_cmd_shim(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("cmd") || ext.eq_ignore_ascii_case("bat"))
}

/// Quotes one argument for Windows `cmd.exe /d /s /c "..."` invocation of `.cmd`/`.bat` shims.
pub fn quote_cmd_arg(arg: &str) -> String {
    if !arg.is_empty()
        && !arg.bytes().any(|b| {
            matches!(
                b,
                b' ' | b'\t' | b'"' | b'&' | b'|' | b'<' | b'>' | b'^' | b'%' | b'(' | b')'
            )
        })
    {
        return arg.to_owned();
    }
    let escaped = arg.replace('"', "\"\"").replace('%', "%%");
    format!("\"{escaped}\"")
}

/// Discovers a single external CLI backend against an explicit [`DiscoveryEnv`].
pub fn detect_cli_in(backend: BackendId, env: &DiscoveryEnv) -> InstalledBackendInfo {
    let Some(desc) = cli_descriptor(backend) else {
        return InstalledBackendInfo {
            backend,
            binary_name: backend.canonical_name().to_owned(),
            status: InstallStatus::Missing,
            source: None,
            binary_path: None,
            version_probe: None,
            version: None,
            detail: Some(format!("{backend} does not use a managed CLI binary")),
        };
    };

    let candidate_names = candidate_filenames(desc.binary_name, env);
    let user_hit = || {
        find_in_dirs(&env.path_dirs, &candidate_names, env.is_windows)
            .or_else(|| find_in_dirs(&env.extra_dirs, &candidate_names, env.is_windows))
            .map(|path| (path, DiscoverySource::UserInstall))
    };
    let managed_hit = || {
        find_in_dirs(&env.managed_dirs, &candidate_names, env.is_windows)
            .map(|path| (path, DiscoverySource::ManagedCopy))
    };
    let found = if env
        .managed_first
        .iter()
        .any(|name| name == desc.binary_name)
    {
        managed_hit().or_else(user_hit)
    } else {
        user_hit().or_else(managed_hit)
    };

    match found {
        Some((path, source)) => {
            let probe = CliCommandSpec::new(
                path.clone(),
                desc.version_args.iter().map(|s| (*s).to_owned()).collect(),
                env.is_windows,
            );
            InstalledBackendInfo {
                backend,
                binary_name: desc.binary_name.to_owned(),
                status: InstallStatus::Available,
                source: Some(source),
                binary_path: Some(path),
                version_probe: Some(probe),
                version: None,
                detail: None,
            }
        }
        None => InstalledBackendInfo {
            backend,
            binary_name: desc.binary_name.to_owned(),
            status: InstallStatus::Missing,
            source: None,
            binary_path: None,
            version_probe: None,
            version: None,
            detail: Some(format!("`{}` not found on PATH", desc.binary_name)),
        },
    }
}

/// Discovers a single external CLI backend on the live host.
pub fn detect_cli(backend: BackendId) -> InstalledBackendInfo {
    detect_cli_in(backend, &DiscoveryEnv::from_host())
}

/// The CLI binary source selected when constructing an adapter.
pub(super) enum CliBinary {
    Host,
    Path(PathBuf),
    Environment(DiscoveryEnv),
}

impl CliBinary {
    pub(super) fn installed(&self, backend: BackendId) -> InstalledBackend {
        match self {
            Self::Host => detect_cli(backend).to_installed_backend(),
            Self::Environment(env) => detect_cli_in(backend, env).to_installed_backend(),
            Self::Path(path) => {
                let mut report = InstalledBackend::available(backend, DiscoverySource::UserInstall);
                report.executable_path = Some(path.clone());
                report
            }
        }
    }

    pub(super) fn resolve(&self, backend: BackendId) -> Result<(PathBuf, bool), AgentError> {
        let is_windows = match self {
            Self::Environment(env) => env.is_windows,
            _ => cfg!(windows),
        };
        let report = self.installed(backend);
        report
            .executable_path
            .map(|path| (path, is_windows))
            .ok_or_else(|| AgentError::NotInstalled {
                backend,
                detail: report.detail.unwrap_or_else(|| {
                    let name = cli_descriptor(backend)
                        .map_or(backend.canonical_name(), |cli| cli.binary_name);
                    format!("{name} CLI binary not found on PATH")
                }),
            })
    }
}

/// Discovers all four supported external CLIs (`claude`, `codex`, `agy`, `omp`) in `env`.
pub fn detect_all_clis_in(env: &DiscoveryEnv) -> Vec<InstalledBackendInfo> {
    let backends = [
        BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
        BackendId::ProviderCli(ProviderCliKind::Codex),
        BackendId::ProviderCli(ProviderCliKind::Antigravity),
        BackendId::Omp,
    ];
    backends
        .into_iter()
        .map(|backend| detect_cli_in(backend, env))
        .collect()
}

/// Discovers all four supported external CLIs on the live host.
pub fn detect_all_clis() -> Vec<InstalledBackendInfo> {
    detect_all_clis_in(&DiscoveryEnv::from_host())
}

fn normalize_ollama_base_url(raw: &str) -> String {
    let trimmed = raw.trim().trim_end_matches('/');
    let with_scheme = if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        trimmed.to_owned()
    } else {
        format!("http://{trimmed}")
    };
    if with_scheme.ends_with("/chat/completions") || with_scheme.ends_with("/v1") {
        with_scheme
    } else {
        format!("{with_scheme}/v1")
    }
}

/// Resolves a provider's environment-configured base URL using the exact same precedence in both
/// discovery (`detect_direct_api_in`) and execution (`DirectApiAdapter::build_http_request`).
pub fn resolve_env_base_url_in(
    provider: DirectApiProvider,
    get_env: impl Fn(&str) -> Option<String>,
) -> Option<String> {
    let non_empty = |key: &str| {
        get_env(key)
            .map(|val| val.trim().to_owned())
            .filter(|val| !val.is_empty())
    };
    match provider {
        DirectApiProvider::Anthropic => non_empty("ANTHROPIC_BASE_URL"),
        DirectApiProvider::OpenAi => non_empty("OPENAI_BASE_URL"),
        DirectApiProvider::Google => {
            non_empty("GOOGLE_BASE_URL").or_else(|| non_empty("GEMINI_BASE_URL"))
        }
        DirectApiProvider::OpenRouter => non_empty("OPENROUTER_BASE_URL"),
        DirectApiProvider::OpenAiCompatible => {
            if let Some(url) =
                non_empty("OPENAI_COMPATIBLE_BASE_URL").or_else(|| non_empty("OPENAI_BASE_URL"))
            {
                return Some(url);
            }
            non_empty("OLLAMA_HOST").map(|raw| normalize_ollama_base_url(&raw))
        }
    }
}

/// Discovers whether a Direct LLM API provider has credentials or a local endpoint configured.
///
/// Passive helper only: never feeds into active accounts or auto-login, and never copies secret
/// values into `detail` or logs.
pub fn detect_direct_api_in(
    provider: DirectApiProvider,
    get_env: impl Fn(&str) -> Option<String>,
) -> InstalledBackendInfo {
    let backend = BackendId::DirectApi(provider);
    let non_empty = |key: &str| get_env(key).is_some_and(|val| !val.trim().is_empty());

    let (ready, detail) = match provider {
        DirectApiProvider::Anthropic => (
            non_empty("ANTHROPIC_API_KEY"),
            "ANTHROPIC_API_KEY configured",
        ),
        DirectApiProvider::OpenAi => (non_empty("OPENAI_API_KEY"), "OPENAI_API_KEY configured"),
        DirectApiProvider::Google => (
            non_empty("GEMINI_API_KEY") || non_empty("GOOGLE_API_KEY"),
            "GEMINI_API_KEY configured",
        ),
        DirectApiProvider::OpenRouter => (
            non_empty("OPENROUTER_API_KEY"),
            "OPENROUTER_API_KEY configured",
        ),
        DirectApiProvider::OpenAiCompatible => (
            non_empty("OPENAI_COMPATIBLE_API_KEY")
                || resolve_env_base_url_in(provider, &get_env).is_some(),
            "OpenAI-compatible endpoint/key configured",
        ),
    };

    if ready {
        InstalledBackendInfo {
            backend,
            binary_name: provider.to_string(),
            status: InstallStatus::Available,
            source: Some(DiscoverySource::EnvironmentCredentials),
            binary_path: None,
            version_probe: None,
            version: None,
            detail: Some(detail.to_owned()),
        }
    } else {
        let missing_hint = match provider {
            DirectApiProvider::Anthropic => "ANTHROPIC_API_KEY not set",
            DirectApiProvider::OpenAi => "OPENAI_API_KEY not set",
            DirectApiProvider::Google => "GEMINI_API_KEY not set",
            DirectApiProvider::OpenRouter => "OPENROUTER_API_KEY not set",
            DirectApiProvider::OpenAiCompatible => {
                "set OPENAI_BASE_URL, OLLAMA_HOST, or OPENAI_COMPATIBLE_API_KEY"
            }
        };
        InstalledBackendInfo {
            backend,
            binary_name: provider.to_string(),
            status: InstallStatus::Unauthenticated,
            source: None,
            binary_path: None,
            version_probe: None,
            version: None,
            detail: Some(missing_hint.to_owned()),
        }
    }
}

/// Passive host CLI and OMP environment probe returned for the `accounts:probe-host` wizard.
///
/// Strictly read-only: NEVER writes to `accounts.json` and NEVER auto-registers accounts or models.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostEnvironmentProbe {
    pub clis: Vec<crate::accounts::HostCliProbeItem>,
    pub omp_installed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub omp_version: Option<String>,
}

/// Checks read-only whether the host user already has login files for a CLI provider under `home`.
/// Never reads secret contents or mutates the filesystem.
pub fn has_existing_host_cli_login(cli: ProviderCliKind, home: Option<&Path>) -> bool {
    let Some(home) = home else {
        return false;
    };
    match cli {
        ProviderCliKind::ClaudeCode => home.join(".claude").join(".credentials.json").is_file(),
        ProviderCliKind::Codex => home.join(".codex").join("auth.json").is_file(),
        ProviderCliKind::Antigravity => home
            .join(".gemini")
            .join(crate::accounts::store::AGY_TOKEN)
            .is_file(),
        ProviderCliKind::GenericPty => false,
    }
}

/// Passively probes installed provider CLIs and OMP in `env` for the onboarding wizard only.
pub async fn probe_host_environment_in(
    env: &DiscoveryEnv,
    home: Option<&Path>,
    probe_versions: bool,
    omp_account: bool,
    timeout: Duration,
) -> HostEnvironmentProbe {
    let cli_kinds = [
        ProviderCliKind::ClaudeCode,
        ProviderCliKind::Codex,
        ProviderCliKind::Antigravity,
    ];
    let mut clis = Vec::with_capacity(cli_kinds.len());
    for cli_kind in cli_kinds {
        let backend = BackendId::ProviderCli(cli_kind);
        let mut info = detect_cli_in(backend, env);
        if probe_versions && info.is_available() {
            probe_cli_version(&mut info, timeout).await;
        }
        clis.push(crate::accounts::HostCliProbeItem {
            backend,
            installed: info.is_available(),
            version: info.version,
            has_existing_host_login: has_existing_host_cli_login(cli_kind, home),
        });
    }

    let mut omp_info = detect_cli_in(BackendId::Omp, env);
    if probe_versions && omp_account && omp_info.is_available() {
        probe_cli_version(&mut omp_info, timeout).await;
    }

    HostEnvironmentProbe {
        clis,
        omp_installed: omp_info.is_available(),
        omp_version: omp_info.version,
    }
}

/// Passively probes the live host environment for the `accounts:probe-host` wizard.
pub async fn probe_host_environment(
    probe_versions: bool,
    timeout: Duration,
) -> HostEnvironmentProbe {
    let home = if cfg!(windows) {
        std::env::var_os("USERPROFILE")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("HOME")
                    .filter(|v| !v.is_empty())
                    .map(PathBuf::from)
            })
    } else {
        std::env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    probe_host_environment_in(
        &DiscoveryEnv::from_host(),
        home.as_deref(),
        probe_versions,
        crate::accounts::has_enabled_account_for(BackendId::Omp),
        timeout,
    )
    .await
}

/// Ambient host authentication & profile environment variables scrubbed whenever launching an
/// isolated CLI or isolated OMP child process so host credentials can never leak across accounts.
pub const AMBIENT_AUTH_ENV_VARS: &[&str] = &[
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_AUTH_TOKEN",
    "ANTHROPIC_BASE_URL",
    "ANTHROPIC_FOUNDRY_API_KEY",
    "ANTHROPIC_OAUTH_TOKEN",
    "OPENAI_API_KEY",
    "OPENAI_BASE_URL",
    "OPENAI_ORG_ID",
    "OPENAI_PROJECT",
    "OPENAI_API_TYPE",
    "OPENAI_CODEX_OAUTH_TOKEN",
    "OPEN_AI_API_KEY",
    "AZURE_OPENAI_API_KEY",
    "AZURE_OPENAI_ENDPOINT",
    "AZURE_OPENAI_AD_TOKEN",
    "AZURE_OPENAI_API_VERSION",
    "AZURE_OPENAI_DEPLOYMENT",
    "GEMINI_API_KEY",
    "GOOGLE_API_KEY",
    "GOOGLE_APPLICATION_CREDENTIALS",
    "GOOGLE_CLOUD_API_KEY",
    "GOOGLE_CLOUD_PROJECT",
    "GOOGLE_CLOUD_LOCATION",
    "GOOGLE_VERTEX_LOCATION",
    "GCLOUD_PROJECT",
    "GCP_PROJECT",
    "CLOUDSDK_AUTH_ACCESS_TOKEN",
    "AWS_BEARER_TOKEN_BEDROCK",
    "OPENROUTER_API_KEY",
    "ABLITERATION_API_KEY",
    "ABLIT_KEY",
    "AIAND_API_KEY",
    "AIMLAPI_API_KEY",
    "AI_GATEWAY_API_KEY",
    "VERCEL_AI_GATEWAY_API_KEY",
    "ALIBABA_CODING_PLAN_API_KEY",
    "ALIBABA_TOKEN_PLAN_API_KEY",
    "ALIYUN_API_KEY",
    "ARK_API_KEY",
    "ARKANECLOUD_API_KEY",
    "BAILIAN_API_KEY",
    "BAILIAN_TOKEN_PLAN_API_KEY",
    "BASETEN_API_KEY",
    "BIFROST_API_KEY",
    "BRAVE_API_KEY",
    "CEREBRAS_API_KEY",
    "CHARM_HYPER_API_KEY",
    "CHUTES_API_KEY",
    "CLINE_API_KEY",
    "CLOUDFLARE_ACCOUNT_ID",
    "CLOUDFLARE_AI_GATEWAY_API_KEY",
    "CLOUDFLARE_API_TOKEN",
    "CLOUDFLARE_AUTH_TOKEN",
    "CLOUDFLARE_GATEWAY_ID",
    "COHERE_API_KEY",
    "COMMANDCODE_API_KEY",
    "COMMAND_CODE_API_KEY",
    "COPILOT_GITHUB_TOKEN",
    "CORAL_API_KEY",
    "CORALBRICKS_API_KEY",
    "COREWEAVE_API_KEY",
    "CURSOR_ACCESS_TOKEN",
    "CURSOR_API_KEY",
    "DASHSCOPE_API_KEY",
    "DEEPINFRA_API_KEY",
    "DEEPSEEK_API_KEY",
    "DEVIN_API_KEY",
    "EXA_API_KEY",
    "FIRECRAWL_API_KEY",
    "FIREPASS_API_KEY",
    "FIREWORKS_API_KEY",
    "FUGU_API_KEY",
    "GITLAB_TOKEN",
    "GITLAB_ACCESS_TOKEN",
    "GLM_API_KEY",
    "GMI_API_KEY",
    "GROQ_API_KEY",
    "HELMCODE_API_KEY",
    "HF_TOKEN",
    "HUGGINGFACE_API_KEY",
    "HUGGINGFACE_HUB_TOKEN",
    "HUGGING_FACE_HUB_TOKEN",
    "HYPER_API_KEY",
    "INCEPTION_API_KEY",
    "JINA_API_KEY",
    "KAGI_API_KEY",
    "KEENABLE_API_KEY",
    "KILO_API_KEY",
    "KIMI_API_KEY",
    "KIMI_CODE_GLOBAL_API_KEY",
    "KIRO_API_KEY",
    "LIQUID_API_KEY",
    "LITELLM_API_KEY",
    "LITELLM_BASE_URL",
    "LM_STUDIO_API_KEY",
    "META_API_KEY",
    "MINIMAX_API_KEY",
    "MINIMAX_CODE_API_KEY",
    "MINIMAX_CODE_CN_API_KEY",
    "MISTRAL_API_KEY",
    "MODAL_PROXY_TOKEN",
    "MODEL_API_KEY",
    "MODULAR_API_KEY",
    "MOONSHOT_API_KEY",
    "NACE_API_KEY",
    "NANO_GPT_API_KEY",
    "NEBIUS_API_KEY",
    "NOVITA_API_KEY",
    "NVIDIA_API_KEY",
    "OLLAMA_API_KEY",
    "OLLAMA_CLOUD_API_KEY",
    "OMP_AUTH_BROKER_TOKEN",
    "OMP_AUTH_BROKER_URL",
    "OPENCODE_API_KEY",
    "OTARI_API_KEY",
    "OTARI_BASE_URL",
    "PERPLEXITY_API_KEY",
    "QIANFAN_API_KEY",
    "QWEN_OAUTH_TOKEN",
    "QWEN_PORTAL_API_KEY",
    "REFUSELESS_API_KEY",
    "REPLICATE_API_TOKEN",
    "SAKANA_API_KEY",
    "SAMBANOVA_API_KEY",
    "SCW_API_KEY",
    "SCW_SECRET_KEY",
    "SILICONFLOW_API_KEY",
    "SILICONFLOW_CN_API_KEY",
    "SINGULARITYAPI_DEV_API_KEY",
    "SINGULARITYAPI_TECH_API_KEY",
    "SNOWFLAKE_ACCOUNT",
    "SNOWFLAKE_PAT",
    "SOFYA_API_KEY",
    "STEPFUN_API_KEY",
    "SYNTHETIC_API_KEY",
    "TAVILY_API_KEY",
    "TINYFISH_API_KEY",
    "TOGETHER_API_KEY",
    "TYPESAFE_API_KEY",
    "UMANS_AI_CODING_PLAN_API_KEY",
    "VENICE_API_KEY",
    "VLLM_API_KEY",
    "VOLCENGINE_API_KEY",
    "VOYAGE_API_KEY",
    "WAFER_SERVERLESS_API_KEY",
    "WANDB_API_KEY",
    "XAI_API_KEY",
    "XAI_OAUTH_TOKEN",
    "XIAOMI_API_KEY",
    "XIAOMI_TOKEN_PLAN_AMS_API_KEY",
    "XIAOMI_TOKEN_PLAN_CN_API_KEY",
    "XIAOMI_TOKEN_PLAN_SGP_API_KEY",
    "YOLO_AUTO_API_KEY",
    "ZAI_API_KEY",
    "ZENMUX_API_KEY",
    "ZHIPU_API_KEY",
    "CLAUDE_CODE_OAUTH_TOKEN",
    "CLAUDE_CODE_OAUTH_TOKEN_FILE_DESCRIPTOR",
    "CLAUDE_CODE_API_KEY_FILE_DESCRIPTOR",
    "CLAUDE_CODE_USE_BEDROCK",
    "CLAUDE_CODE_USE_VERTEX",
    "CLAUDE_CODE_USE_FOUNDRY",
    "CLAUDE_CONFIG_DIR",
    "CODEX_HOME",
    "ANTIGRAVITY_GEMINI_DIR",
    "OMP_AGENT_DIR",
    "PI_CODING_AGENT_DIR",
    "OMP_PROFILE",
    "PI_PROFILE",
    "PI_CONFIG_DIR",
];

/// Case-insensitive uppercase prefixes for provider ambient auth env vars (UTF-8 safe).
const AMBIENT_AUTH_ENV_PREFIXES: &[&str] = &[
    "AGY_",
    "ANTIGRAVITY_",
    "JETSKI_",
    "VERTEX_",
    "BEDROCK_",
    "AZURE_OPENAI_",
    "AZURE_AI_",
    "ANTHROPIC_",
    "OPENAI_",
    "GEMINI_",
    "GOOGLE_API_",
    "GOOGLE_APPLICATION_",
    "GOOGLE_CLOUD_",
    "GOOGLE_GENAI_",
    "GOOGLE_VERTEX_",
    "OPENROUTER_",
    "CLOUDFLARE_AI_GATEWAY_",
    "OMP_AUTH_BROKER_",
];

/// Returns `true` when `key` matches any ambient auth/profile env var or provider prefix.
/// Uses UTF-8 safe `to_ascii_uppercase()` + `starts_with()` (NEVER byte-index slicing) so
/// non-ASCII env var names can never panic and Windows mixed-case keys cannot slip through.
pub fn is_ambient_auth_env_key(key: &str) -> bool {
    let upper = key.to_ascii_uppercase();
    if AMBIENT_AUTH_ENV_PREFIXES
        .iter()
        .any(|prefix| upper.starts_with(prefix))
    {
        return true;
    }
    AMBIENT_AUTH_ENV_VARS
        .iter()
        .any(|candidate| upper == *candidate)
}

/// Removes all ambient auth/profile env vars from `env` case-insensitively.
pub fn scrub_ambient_auth_map(env: &mut BTreeMap<String, String>) {
    env.retain(|k, _| !is_ambient_auth_env_key(k));
}

/// Removes ambient auth/profile env vars (plus `extra_remove`) from a child `Command`
/// case-insensitively by removing both canonical names and any exact-cased inherited keys from
/// `std::env::vars_os()`.
pub fn scrub_ambient_auth_command(cmd: &mut Command, extra_remove: &[&str]) {
    for key in AMBIENT_AUTH_ENV_VARS {
        cmd.env_remove(key);
    }
    for key in extra_remove {
        cmd.env_remove(key);
    }
    for (os_key, _) in std::env::vars_os() {
        let key_str = os_key.to_string_lossy();
        if is_ambient_auth_env_key(&key_str)
            || extra_remove
                .iter()
                .any(|candidate| candidate.eq_ignore_ascii_case(&key_str))
        {
            cmd.env_remove(&os_key);
        }
    }
}

fn has_isolation_home_key(env: &BTreeMap<String, String>) -> bool {
    env.keys().any(|k| {
        k.eq_ignore_ascii_case("CLAUDE_CONFIG_DIR")
            || k.eq_ignore_ascii_case("CODEX_HOME")
            || k.eq_ignore_ascii_case("ANTIGRAVITY_GEMINI_DIR")
            || k.eq_ignore_ascii_case("OMP_AGENT_DIR")
            || k.eq_ignore_ascii_case("PI_CODING_AGENT_DIR")
    })
}

/// Validates and merges `SessionSpec.account_id` + `SessionSpec.isolated_env` fail-closed.
///
/// - NEVER skips registered-account verification for `spec.account_id` (even before profile init or
///   when `spec.isolated_env` is already populated!).
/// - NEVER allows unisolated Provider CLI / OMP launches without an explicit registered `account_id`
///   in production builds (both before and after profile init).
/// - NEVER drops an invalid `CLAUDE_CONFIG_DIR`, `CODEX_HOME`, `ANTIGRAVITY_GEMINI_DIR`, or other
///   isolated env variable to silently fall back to the host user's ambient CLI home.
pub fn resolve_effective_cli_env(
    backend: BackendId,
    spec: &crate::agent::types::SessionSpec,
) -> Result<BTreeMap<String, String>, AgentError> {
    let enforce_unbound = {
        #[cfg(not(any(test, feature = "test-support")))]
        {
            true
        }
        #[cfg(any(test, feature = "test-support"))]
        {
            crate::accounts::is_profile_configured()
        }
    };
    resolve_effective_cli_env_with_policy(backend, spec, enforce_unbound)
}

pub fn resolve_effective_cli_env_with_policy(
    backend: BackendId,
    spec: &crate::agent::types::SessionSpec,
    enforce_unbound_account: bool,
) -> Result<BTreeMap<String, String>, AgentError> {
    let mut env = spec.env.clone();
    let authoritative_isolated: BTreeMap<String, String>;

    if let Some(account_id) = spec.account_id.as_deref() {
        crate::accounts::validate_safe_segment(account_id).map_err(|message| {
            AgentError::InvalidSpec {
                message: format!("invalid account_id `{account_id}`: {message}"),
            }
        })?;
        // ALWAYS verify against AccountRegistry unconditionally (before and after profile init,
        // even when caller supplied `isolated_env`) — NEVER allow unregistered, disabled,
        // wrong-backend, or symlink-escaped accounts through!
        let resolved =
            crate::accounts::resolve_session_isolation(account_id).map_err(|message| {
                AgentError::InvalidSpec {
                    message: format!("account `{account_id}` verification failed: {message}"),
                }
            })?;
        if resolved.backend != backend {
            return Err(AgentError::InvalidSpec {
                message: format!(
                    "account `{account_id}` belongs to backend `{}` (expected `{backend}`)",
                    resolved.backend
                ),
            });
        }
        // Reject any caller attempt to override the authoritative isolation path OR smuggle
        // extra keys through `spec.isolated_env`!
        for (key, supplied) in &spec.isolated_env {
            // Pre-file-store lane snapshots named the managed root ANTIGRAVITY_HOME.
            if backend == BackendId::ProviderCli(ProviderCliKind::Antigravity)
                && key == "ANTIGRAVITY_HOME"
                && resolved
                    .isolated_env
                    .get("ANTIGRAVITY_GEMINI_DIR")
                    .and_then(|dir| Path::new(dir).parent())
                    == Some(Path::new(supplied))
            {
                continue;
            }
            match resolved.isolated_env.get(key) {
                Some(expected_val) if supplied == expected_val => {}
                Some(_) => {
                    return Err(AgentError::InvalidSpec {
                        message: format!(
                            "isolated env `{key}` does not match registered account `{account_id}`"
                        ),
                    });
                }
                None => {
                    return Err(AgentError::InvalidSpec {
                        message: format!(
                            "unexpected caller-supplied isolated env key `{key}` for account `{account_id}`"
                        ),
                    });
                }
            }
        }
        // Scrub ambient auth vars case-insensitively from caller-supplied `spec.env` when launching
        // a registered isolated account so callers cannot inject ambient credentials alongside it.
        if !resolved.isolated_env.is_empty() {
            scrub_ambient_auth_map(&mut env);
        }
        // Build `isolated_env` STRICTLY from the verified RegisteredAccount in Rust!
        authoritative_isolated = resolved.isolated_env;
    } else if enforce_unbound_account
        && (backend.kind() == crate::agent::types::BackendKind::ProviderCli
            || backend == BackendId::Omp)
    {
        return Err(AgentError::InvalidSpec {
            message: format!(
                "refusing to launch `{backend}` without a registered account_id (host fallback disabled)"
            ),
        });
    } else {
        authoritative_isolated = spec.isolated_env.clone();
    }

    for (key, value) in &authoritative_isolated {
        crate::accounts::validate_isolated_env_entry(key, value).map_err(|message| {
            AgentError::InvalidSpec {
                message: format!(
                    "refusing to launch `{backend}` with invalid isolated env: {message}"
                ),
            }
        })?;
    }

    if let Some(account_id) = spec.account_id.as_deref() {
        match backend {
            BackendId::ProviderCli(ProviderCliKind::ClaudeCode) => {
                if !authoritative_isolated.contains_key("CLAUDE_CONFIG_DIR") {
                    return Err(AgentError::InvalidSpec {
                        message: format!(
                            "account `{account_id}` requires a valid isolated CLAUDE_CONFIG_DIR"
                        ),
                    });
                }
            }
            BackendId::ProviderCli(ProviderCliKind::Codex) => {
                if !authoritative_isolated.contains_key("CODEX_HOME") {
                    return Err(AgentError::InvalidSpec {
                        message: format!(
                            "account `{account_id}` requires a valid isolated CODEX_HOME"
                        ),
                    });
                }
            }
            BackendId::ProviderCli(ProviderCliKind::Antigravity)
                if super::antigravity::managed_root(&authoritative_isolated).is_none() =>
            {
                return Err(AgentError::InvalidSpec {
                    message: format!(
                        "account `{account_id}` requires a valid isolated ANTIGRAVITY_GEMINI_DIR"
                    ),
                });
            }
            _ => {}
        }
    }

    // Windows folds environment names: a caller's differently cased home must not override a registered one.
    env.retain(|key, _| {
        !authoritative_isolated
            .keys()
            .any(|isolated| isolated.eq_ignore_ascii_case(key))
    });
    for (key, value) in authoritative_isolated {
        env.insert(key, value);
    }
    // Process ownership and the session control lease come from a core-opened lane.
    if !spec.hosted {
        env.retain(|key, _| {
            !key.eq_ignore_ascii_case(crate::procs::SESSION_TAG_ENV)
                && !key.eq_ignore_ascii_case(crate::agent::worker_scratch::ENV)
                && !crate::agent::lease::is_proof(key)
        });
    }
    Ok(env)
}

/// Discovers whether a Direct LLM API provider is configured in the live process environment.
pub fn detect_direct_api(provider: DirectApiProvider) -> InstalledBackendInfo {
    detect_direct_api_in(provider, |key| std::env::var(key).ok())
}

/// Host control is selected per lane, never by the shell that started Momo. `MOMO_CONTROL_OFF` is the marker Momo
/// 0.7.8 and older set for a hosted session (item 216 removed it): an inherited one is dropped too, so an older `momo`
/// binary on PATH never reads it as a refusal.
pub fn clear_control_locators(cmd: &mut Command) {
    for key in [
        "MOMO_CONTROL_DIR",
        "MOMO_SOCKET",
        crate::procs::SESSION_TAG_ENV,
        crate::agent::worker_scratch::ENV,
        crate::agent::lease::ENV,
        crate::agent::lease::RESTART_ENV,
        "MOMO_CONTROL_OFF",
        "MOMO_CLI_COMMAND",
    ] {
        cmd.env_remove(key);
    }
}

/// A Windows desktop can have only USERPROFILE. Supply both home lookups even
/// for probes without --gemini-dir. Preserve valid developer homes and the
/// private pair supplied by the fixed quota command.
#[cfg(any(windows, test))]
fn agy_homes(home: Option<&str>, profile: Option<&str>) -> Option<(String, String)> {
    use crate::accounts::store::windows_agy_path;
    let home = home.and_then(windows_agy_path);
    let profile = profile.and_then(windows_agy_path);
    let profile = profile.or_else(|| home.clone())?;
    Some((home.unwrap_or_else(|| profile.clone()), profile))
}

#[cfg(any(windows, test))]
pub(crate) fn apply_agy_homes(cmd: &mut Command, program: &Path, env: &BTreeMap<String, String>) {
    if !env.contains_key("ANTIGRAVITY_GEMINI_DIR")
        && !program
            .file_stem()
            .and_then(|stem| stem.to_str())
            .is_some_and(|s| s.eq_ignore_ascii_case("agy"))
    {
        return;
    }
    let value = |name| {
        crate::run::env_any_case(env, name)
            .map(str::to_owned)
            .or_else(|| std::env::var(name).ok())
    };
    let homes = agy_homes(value("HOME").as_deref(), value("USERPROFILE").as_deref())
        .or_else(|| agy_homes(None, std::env::home_dir()?.to_str()));
    if let Some((home, profile)) = homes {
        cmd.env("HOME", home).env("USERPROFILE", profile);
    }
}

/// Builds a `tokio::process::Command` from a resolved [`CliCommandSpec`] with piped stdio and
/// `kill_on_drop(true)`.
pub fn build_tokio_command(
    spec: &CliCommandSpec,
    cwd: Option<&Path>,
    env: &BTreeMap<String, String>,
    env_remove: &[&str],
) -> Command {
    #[cfg(windows)]
    let mut cmd = if spec.use_cmd_shim {
        use std::os::windows::process::CommandExt as _;
        let comspec =
            std::env::var_os("ComSpec").unwrap_or_else(|| std::ffi::OsString::from("cmd.exe"));
        let mut command = Command::new(comspec);
        let mut line = quote_cmd_arg(&spec.program.to_string_lossy());
        for arg in &spec.args {
            line.push(' ');
            line.push_str(&quote_cmd_arg(arg));
        }
        command.as_std_mut().raw_arg(format!("/d /s /c \"{line}\""));
        command
    } else {
        let mut command = Command::new(&spec.program);
        command.args(&spec.args);
        command
    };

    #[cfg(not(windows))]
    let mut cmd = {
        let mut command = Command::new(&spec.program);
        command.args(&spec.args);
        command
    };

    #[cfg(unix)]
    crate::sys::own_group(cmd.as_std_mut());

    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    // Whenever launching with an isolated CLI/OMP home, scrub all ambient host auth env vars
    // case-insensitively BEFORE applying `env` so host logins/API keys can never leak into isolated sessions.
    if has_isolation_home_key(env) {
        scrub_ambient_auth_command(&mut cmd, env_remove);
    } else if !env_remove.is_empty() {
        for key in env_remove {
            cmd.env_remove(key);
        }
        for (os_key, _) in std::env::vars_os() {
            let key_str = os_key.to_string_lossy();
            if env_remove
                .iter()
                .any(|candidate| candidate.eq_ignore_ascii_case(&key_str))
            {
                cmd.env_remove(&os_key);
            }
        }
    }
    clear_control_locators(&mut cmd);
    if !env.is_empty() {
        cmd.envs(env);
    }
    #[cfg(windows)]
    apply_agy_homes(&mut cmd, &spec.program, env);
    let base_path = env
        .iter()
        .find(|(key, _)| is_path_key(key))
        .map(|(_, value)| std::ffi::OsString::from(value))
        .or_else(|| std::env::var_os("PATH"));
    cmd.env("PATH", path_with_program_dir(&spec.program, base_path));
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    // The core has no console, so a CLI started without this opens one the person sees: every `--version` and
    // status probe (`run_version_probe`, `probe_agy_version`, the account checks) flashed a terminal window, and the
    // CLI's own background children (agy's `--bg-updater`) inherited it. `spawn_managed_child` sets it again with
    // its other flags. Pipes are unaffected.
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd
}

/// Windows' `CREATE_NO_WINDOW`: a console program runs with a console nobody sees.
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn is_path_key(key: &str) -> bool {
    if cfg!(windows) {
        key.eq_ignore_ascii_case("PATH")
    } else {
        key == "PATH"
    }
}

/// `base` with the CLI's own folder first when it is not on it already. A provider CLI installed by npm
/// (`/opt/homebrew/bin/codex`, an nvm `bin/codex`) is a `#!/usr/bin/env node` script whose `node` sits in that same
/// folder, while a Finder-launched Momo's core runs with launchd's bare `PATH` (`/usr/bin:/bin:/usr/sbin:/sbin`):
/// found by its absolute path, it would still exit 127 (`env: node: No such file or directory`). Main puts omp's own
/// folder first on its `PATH` for the same reason (`ompPathEnv`).
pub fn path_with_program_dir(
    program: &Path,
    base: Option<std::ffi::OsString>,
) -> std::ffi::OsString {
    let base = base.unwrap_or_default();
    let Some(dir) = program
        .parent()
        .filter(|dir| dir.is_absolute() && !dir.as_os_str().is_empty())
    else {
        return base;
    };
    let mut dirs: Vec<PathBuf> = std::env::split_paths(&base)
        .filter(|entry| !entry.as_os_str().is_empty())
        .collect();
    if dirs.iter().any(|entry| entry == dir) {
        return base;
    }
    dirs.insert(0, dir.to_path_buf());
    std::env::join_paths(dirs).unwrap_or(base)
}

/// The variables that cap a build's parallelism (`agentctl::resources`, which sets them): a spawn keeps the host's.
pub const BUILD_LIMITS: [&str; 8] = [
    "CARGO_BUILD_JOBS",
    "CMAKE_BUILD_PARALLEL_LEVEL",
    "RUST_TEST_THREADS",
    "CARGO_PROFILE_DEV_CODEGEN_UNITS",
    "CARGO_PROFILE_TEST_CODEGEN_UNITS",
    "RAYON_NUM_THREADS",
    "NEXTEST_TEST_THREADS",
    "NODE_OPTIONS",
];

const INCREMENTAL_SETTINGS: &[&str] = &[
    "CARGO_INCREMENTAL",
    "CARGO_BUILD_INCREMENTAL",
    "CARGO_PROFILE_DEV_INCREMENTAL",
    "CARGO_PROFILE_TEST_INCREMENTAL",
];

/// Short-lived worktrees otherwise keep a private copy of every incremental
/// graph. Packaging and tests use relative target paths after Cargo releases
/// its build lock, so binaries must stay private to each checkout.
pub fn worktree_cargo_env(cwd: &Path, env: &mut BTreeMap<String, String>) {
    let root = crate::paths::workspaces_root(&crate::paths::momo_home());
    if cwd.starts_with(root)
        && !env.keys().any(|key| {
            INCREMENTAL_SETTINGS
                .iter()
                .any(|&name| key == name || cfg!(windows) && key.eq_ignore_ascii_case(name))
        })
    {
        env.insert("CARGO_INCREMENTAL".into(), "0".into());
    }
}

pub async fn with_workspace_tool_env(cwd: &Path, env: &mut BTreeMap<String, String>) {
    with_host_tool_env(env).await;
    worktree_cargo_env(cwd, env);
}

/// Finder does not inherit exports from shell startup. Main already caches that shell's environment.
pub async fn with_host_tool_env(env: &mut BTreeMap<String, String>) {
    // The shell probe (4s) and the system proxy lookup (5s) run concurrently.
    let host = tokio::time::timeout(Duration::from_secs(6), crate::hooks::spawn_env_map(true))
        .await
        .unwrap_or_else(|_| std::env::vars().collect());
    merge_host_tool_env(env, host);
    crate::hooks::limit_build_jobs(env);
}

// SessionSpec.env also participates in account/endpoint resolution. Bring across runtime settings
// and the existing host-tool bindings without importing provider credentials or account selectors.
fn merge_host_tool_env(env: &mut BTreeMap<String, String>, host: BTreeMap<String, String>) {
    for (name, value) in host {
        let key = if cfg!(windows) {
            name.to_ascii_uppercase()
        } else {
            name
        };
        let runtime_setting = key.starts_with("LC_")
            || BUILD_LIMITS.contains(&key.as_str())
            || INCREMENTAL_SETTINGS.contains(&key.as_str())
            || matches!(
                key.as_str(),
                "LANG"
                    | "LANGUAGE"
                    | "TZ"
                    | "HTTP_PROXY"
                    | "HTTPS_PROXY"
                    | "ALL_PROXY"
                    | "NO_PROXY"
                    | "PI_PROXY"
                    | "http_proxy"
                    | "https_proxy"
                    | "all_proxy"
                    | "no_proxy"
                    | "NODE_EXTRA_CA_CERTS"
                    | "SSL_CERT_FILE"
                    | "SSL_CERT_DIR"
                    | "REQUESTS_CA_BUNDLE"
                    | "CURL_CA_BUNDLE"
                    | "JAVA_HOME"
                    | "GOPATH"
                    | "GOROOT"
                    | "NVM_DIR"
                    | "AWS_REGION"
                    | "AWS_DEFAULT_REGION"
                    | "KUBECONFIG"
                    | "PYENV_ROOT"
                    | "ANDROID_HOME"
                    | "ANDROID_SDK_ROOT"
                    | "DEVELOPER_DIR"
                    | "RUSTC_WRAPPER"
                    | "MOMO_NO_CARGO_GATE"
                    | "GIT_SSH"
                    | "EDITOR"
                    | "NPM_CONFIG_PREFIX"
                    | "npm_config_prefix"
                    | "NPM_CONFIG_CACHE"
                    | "npm_config_cache"
                    | "PNPM_HOME"
                    | "VOLTA_HOME"
                    | "PATH"
                    | "SSH_AUTH_SOCK"
                    | "GH_CONFIG_DIR"
                    | "GH_TOKEN"
                    | "GITHUB_TOKEN"
                    | "GH_HOST"
                    | "GH_ENTERPRISE_TOKEN"
                    | "GITHUB_ENTERPRISE_TOKEN"
                    | "GIT_CONFIG_GLOBAL"
                    | "GIT_CONFIG_NOSYSTEM"
                    | "GNUPGHOME"
                    | "XDG_CONFIG_HOME"
                    | "XDG_DATA_HOME"
                    | "XDG_CACHE_HOME"
                    | "CARGO_HOME"
                    | "CARGO_TARGET_DIR"
                    | "CARGO_BUILD_TARGET_DIR"
                    | "CARGO_BUILD_BUILD_DIR"
                    | "CARGO_BUILD_DIR"
                    | "RUSTUP_HOME"
                    | "BUN_INSTALL"
                    | "DOCKER_CONFIG"
                    | "DOCKER_HOST"
                    | "AWS_PROFILE"
                    | "AWS_DEFAULT_PROFILE"
                    | "AWS_CONFIG_FILE"
                    | "AWS_SHARED_CREDENTIALS_FILE"
                    | "AWS_ACCESS_KEY_ID"
                    | "AWS_SECRET_ACCESS_KEY"
                    | "AWS_SESSION_TOKEN"
                    | "SSH_ASKPASS"
                    | "GIT_SSH_COMMAND"
                    | "GIT_ASKPASS"
            );
        if runtime_setting
            && !env.keys().any(|existing| {
                if cfg!(windows) {
                    existing.eq_ignore_ascii_case(&key)
                } else {
                    existing == &key
                }
            })
        {
            env.insert(key, value);
        }
    }
}

/// Bounded stderr capture cap (64 KiB) retained per CLI process to prevent pipe buffer deadlocks
/// while preserving diagnostic tail context on non-zero exits.
pub const STDERR_TAIL_LIMIT_BYTES: usize = 64 * 1024;

/// Generation-scoped cancellation slot preventing an older finishing turn from clearing a newer
/// turn's active cancellation handle.
pub struct TurnCancelSlot {
    next_gen: AtomicU64,
    active: StdMutex<Option<(u64, oneshot::Sender<()>)>>,
}

impl Default for TurnCancelSlot {
    fn default() -> Self {
        Self::new()
    }
}

impl TurnCancelSlot {
    pub fn new() -> Self {
        Self {
            next_gen: AtomicU64::new(1),
            active: StdMutex::new(None),
        }
    }

    /// Registers a new turn generation, cancelling any prior active turn.
    pub fn begin(&self) -> (u64, oneshot::Receiver<()>) {
        let generation = self.next_gen.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        let mut guard = self.active.relock();
        if let Some((_, previous)) = guard.replace((generation, tx)) {
            let _ = previous.send(());
        }
        (generation, rx)
    }

    /// Cancels whichever turn is currently active, returning `true` if one existed.
    pub fn cancel(&self) -> bool {
        let prev = self.active.relock().take();
        if let Some((_, tx)) = prev {
            let _ = tx.send(());
            true
        } else {
            false
        }
    }

    /// Clears the active handle ONLY when its generation matches `generation`.
    pub fn finish(&self, generation: u64) -> bool {
        let mut guard = self.active.relock();
        if guard
            .as_ref()
            .is_some_and(|(gen_id, _)| *gen_id == generation)
        {
            *guard = None;
            true
        } else {
            false
        }
    }
}

/// Spawns a concurrent background task draining `stderr` into a bounded tail buffer
/// (`STDERR_TAIL_LIMIT_BYTES`) so verbose CLI diagnostics can never fill the OS pipe and deadlock.
pub fn spawn_bounded_stderr(stderr: Option<ChildStderr>) -> tokio::task::JoinHandle<String> {
    tokio::spawn(async move {
        let Some(mut stderr) = stderr else {
            return String::new();
        };
        let mut ring: VecDeque<u8> = VecDeque::with_capacity(4096);
        let mut buf = [0u8; 4096];
        loop {
            match stderr.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if n >= STDERR_TAIL_LIMIT_BYTES {
                        ring.clear();
                        ring.extend(&buf[n - STDERR_TAIL_LIMIT_BYTES..n]);
                    } else {
                        let overflow = ring
                            .len()
                            .saturating_add(n)
                            .saturating_sub(STDERR_TAIL_LIMIT_BYTES);
                        if overflow > 0 {
                            ring.drain(..overflow);
                        }
                        ring.extend(&buf[..n]);
                    }
                }
            }
        }
        let bytes: Vec<u8> = ring.into_iter().collect();
        String::from_utf8_lossy(&bytes).trim().to_owned()
    })
}

/// Formats a bounded diagnostic message when a CLI child exits with a non-zero status.
pub fn format_nonzero_exit(cli_name: &str, status: ExitStatus, stderr_tail: &str) -> String {
    let code_desc = match status.code() {
        Some(code) => format!("exited with status {code}"),
        None => "terminated by signal".to_owned(),
    };
    if stderr_tail.is_empty() {
        format!("{cli_name} {code_desc}")
    } else {
        format!("{cli_name} {code_desc}: {stderr_tail}")
    }
}

/// Bounded drain window for `stderr` after a CLI child has exited or been terminated so an
/// inherited-stderr grandchild cannot block turn completion or cancellation indefinitely.
pub const STDERR_POST_EXIT_DRAIN: Duration = Duration::from_millis(500);

#[cfg(any(unix, test, feature = "test-support"))]
static ACTIVE_CLI_PGIDS: std::sync::LazyLock<std::sync::Mutex<std::collections::HashSet<u32>>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashSet::new()));

#[cfg(any(unix, test, feature = "test-support"))]
pub fn register_active_pgid(pgid: u32) {
    ACTIVE_CLI_PGIDS.relock().insert(pgid);
}

#[cfg(any(unix, test, feature = "test-support"))]
pub fn unregister_active_pgid(pgid: u32) {
    ACTIVE_CLI_PGIDS.relock().remove(&pgid);
}

#[cfg(any(test, feature = "test-support"))]
pub fn is_active_pgid_registered(pgid: u32) -> bool {
    ACTIVE_CLI_PGIDS.relock().contains(&pgid)
}

/// Terminates all tracked POSIX CLI process groups during core shutdown/cleanup so no CLI
/// child or grandchild survives an owner teardown.
pub fn terminate_all_cli_process_groups() {
    #[cfg(any(unix, test))]
    {
        let pgids: Vec<u32> = ACTIVE_CLI_PGIDS.relock().drain().collect();
        #[cfg(unix)]
        {
            for pgid in &pgids {
                let _ = crate::sys::signal_group(*pgid, false);
            }
            for pgid in &pgids {
                let _ = crate::sys::signal_group(*pgid, true);
            }
        }
        #[cfg(not(unix))]
        let _ = pgids;
    }
}

/// Builds the POSIX parent-death watchdog script for `-pgid`: on parent-pipe EOF (without clean
/// `"ok"` disarm), sends `SIGTERM` to `-pgid`, polls child group liveness with `kill -0 -{pgid}`
/// over a bounded grace interval (~250 ms), and escalates to `SIGKILL` on `-pgid` if ANY process
/// in the group remains alive before exiting.
#[cfg(any(unix, test))]
fn unix_watchdog_script(pgid: u32) -> String {
    format!(
        "IFS= read -r line; if [ \"$line\" != ok ]; then kill -TERM -{pgid} 2>/dev/null; i=0; while [ \"$i\" -lt 25 ] && kill -0 -{pgid} 2>/dev/null; do sleep 0.01 2>/dev/null || sleep 1; i=$((i + 1)); done; if kill -0 -{pgid} 2>/dev/null; then kill -KILL -{pgid} 2>/dev/null; fi; fi"
    )
}

#[cfg(unix)]
struct UnixParentDeathWatchdog {
    stdin: Option<std::process::ChildStdin>,
    child: Option<std::process::Child>,
}

#[cfg(unix)]
impl UnixParentDeathWatchdog {
    /// Spawns a tiny sibling process watching a pipe from `momo-core`. On clean teardown we
    /// write `"ok\n"` so it exits without signaling a possibly recycled PGID; if `momo-core`
    /// crashes or receives `SIGKILL`, the kernel closes the pipe with EOF (no `"ok"`) and the
    /// watchdog sends `SIGTERM` to `-pgid`, polls `kill -0 -{pgid}` over a bounded grace window,
    /// and escalates to `SIGKILL` if any process in the group remains alive.
    fn spawn(pgid: u32) -> Option<Self> {
        let script = unix_watchdog_script(pgid);
        let mut child = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg(script)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let stdin = child.stdin.take();
        Some(Self {
            stdin,
            child: Some(child),
        })
    }

    fn disarm(&mut self) {
        if let Some(mut stdin) = self.stdin.take() {
            use std::io::Write as _;
            let _ = stdin.write_all(b"ok\n");
            let _ = stdin.flush();
        }
        if let Some(mut child) = self.child.take() {
            if matches!(child.try_wait(), Ok(Some(_))) {
                return;
            }
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn_blocking(move || {
                    let _ = child.wait();
                });
            } else {
                std::thread::spawn(move || {
                    let _ = child.wait();
                });
            }
        }
    }
}

#[cfg(unix)]
impl Drop for UnixParentDeathWatchdog {
    fn drop(&mut self) {
        self.disarm();
    }
}

/// Owns a spawned CLI process tree so cancellation, drop, or abnormal parent termination ends
/// `.cmd` wrappers and all descendant processes (Windows Job Object with
/// `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` attached while suspended; Unix process-group kill via
/// `signal_group` + owner PGID registry + parent-death pipe watchdog).
pub struct ChildProcessTree {
    /// Counts a provider CLI as running while its tree lives, so an update never replaces files under it
    /// (`cli_manager::track_process`).
    _active: Option<crate::agent::cli_manager::ActiveUse>,
    #[cfg(windows)]
    tree: std::sync::Arc<crate::sys::ProcessTree>,
    #[cfg(unix)]
    pgid: Option<u32>,
    #[cfg(unix)]
    reaped: bool,
    #[cfg(unix)]
    watchdog: Option<UnixParentDeathWatchdog>,
}

/// Spawns `cmd` as a managed CLI child with atomic process-tree containment.
///
/// On Windows, the child is created with `CREATE_SUSPENDED | CREATE_NO_WINDOW`, attached to a
/// dedicated kill-on-close Job Object, and only then resumed via `ResumeThread`. If Job Object
/// attachment or thread resumption fails, the suspended child is immediately terminated and an
/// [`AgentError::SpawnFailed`] error is returned so no child can escape containment.
pub fn spawn_managed_child(
    cmd: &mut Command,
    cli_name: &str,
) -> Result<(Child, ChildProcessTree), AgentError> {
    let active = crate::agent::cli_manager::track_process(Path::new(cmd.as_std().get_program()));
    spawn_tracked_child(cmd, cli_name, active)
}

/// [`spawn_managed_child`] for a provider CLI the caller knows: counted as `kind` running from `binary` (its real
/// executable or shim), also when a Windows `.cmd` shim runs through `cmd.exe`, whose name says nothing.
pub fn spawn_cli_child(
    cmd: &mut Command,
    cli_name: &str,
    kind: crate::agent::types::ProviderCliKind,
    binary: &Path,
) -> Result<(Child, ChildProcessTree), AgentError> {
    let active = crate::agent::cli_manager::track_cli(kind, binary);
    spawn_tracked_child(cmd, cli_name, active)
}

fn spawn_tracked_child(
    cmd: &mut Command,
    cli_name: &str,
    active: Option<crate::agent::cli_manager::ActiveUse>,
) -> Result<(Child, ChildProcessTree), AgentError> {
    crate::run::strip_test_env(cmd.as_std_mut());
    for key in ["MOMO_HUB_TOKEN", "MOMO_CLIENTS_TOKEN", "MOMO_SHELL_TOKEN"] {
        cmd.env_remove(key);
    }
    #[cfg(any(windows, target_os = "macos", target_os = "linux"))]
    let tag = cmd
        .as_std()
        .get_envs()
        .find(|(key, _)| *key == crate::procs::SESSION_TAG_ENV)
        .and_then(|(_, value)| value?.to_str())
        .map(str::to_owned);
    #[cfg(windows)]
    {
        const CREATE_SUSPENDED: u32 = 0x0000_0004;
        let (mut child, _) =
            crate::sys::spawn_low_priority(cmd, CREATE_SUSPENDED).map_err(|error| {
                AgentError::SpawnFailed {
                    message: format!("failed to spawn {cli_name}: {error}"),
                }
            })?;
        match attach_and_resume_windows(&child, tag.as_deref()) {
            Ok(tree) => {
                let tree = std::sync::Arc::new(tree);
                if let Some(tag) = tag.as_deref() {
                    crate::procs::track_session_job(tag, tree.clone());
                }
                Ok((
                    child,
                    ChildProcessTree {
                        _active: active,
                        tree,
                    },
                ))
            }
            Err(error) => {
                let _ = child.start_kill();
                tokio::spawn(async move {
                    let _ = child.wait().await;
                });
                Err(AgentError::SpawnFailed {
                    message: format!("failed to attach {cli_name} to Job Object: {error}"),
                })
            }
        }
    }
    #[cfg(unix)]
    {
        let (child, _) =
            crate::sys::spawn_low_priority(cmd, 0).map_err(|error| AgentError::SpawnFailed {
                message: format!("failed to spawn {cli_name}: {error}"),
            })?;
        let pgid = child.id();
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        if let (Some(pid), Some(tag)) = (pgid, tag.as_deref()) {
            crate::procs::started_session_omp(pid, tag);
        }
        let watchdog = pgid.and_then(|id| {
            register_active_pgid(id);
            UnixParentDeathWatchdog::spawn(id)
        });
        Ok((
            child,
            ChildProcessTree {
                _active: active,
                pgid,
                reaped: false,
                watchdog,
            },
        ))
    }
    #[cfg(not(any(windows, unix)))]
    {
        let child = cmd.spawn().map_err(|error| AgentError::SpawnFailed {
            message: format!("failed to spawn {cli_name}: {error}"),
        })?;
        Ok((child, ChildProcessTree { _active: active }))
    }
}

#[cfg(windows)]
fn attach_and_resume_windows(
    child: &Child,
    session_tag: Option<&str>,
) -> std::io::Result<crate::sys::ProcessTree> {
    let handle = child
        .raw_handle()
        .ok_or_else(|| std::io::Error::other("child process handle unavailable"))?;
    let pid = child
        .id()
        .ok_or_else(|| std::io::Error::other("child process id unavailable"))?;
    let tree = crate::sys::ProcessTree::provider(handle, session_tag)?;
    if let Err(error) = crate::sys::resume_process(pid) {
        tree.end();
        return Err(error);
    }
    Ok(tree)
}

impl ChildProcessTree {
    /// Marks the child as cleanly reaped so `Drop` does not signal a recycled PID on Unix.
    pub fn mark_reaped(&mut self) {
        #[cfg(unix)]
        {
            self.reaped = true;
            if let Some(pgid) = self.pgid {
                unregister_active_pgid(pgid);
            }
            if let Some(mut watchdog) = self.watchdog.take() {
                watchdog.disarm();
            }
        }
    }

    /// Signal the owned group/job, then confirm that both the child and its group/job are gone.
    /// A timeout is an unconfirmed stop; never wait indefinitely for an uninterruptible child.
    pub async fn terminate_and_wait(&mut self, child: &mut Child) -> bool {
        #[cfg(windows)]
        self.tree.end();
        #[cfg(unix)]
        {
            if let Some(pgid) = self.pgid {
                let _ = crate::sys::signal_group(pgid, false);
            }
            if self.wait_empty(child, Duration::from_millis(250)).await {
                self.mark_reaped();
                return true;
            }
            if let Some(pgid) = self.pgid {
                let _ = crate::sys::signal_group(pgid, true);
            }
        }
        let _ = child.start_kill();
        let empty = self.wait_empty(child, Duration::from_secs(2)).await;
        if empty {
            self.mark_reaped();
        }
        empty
    }

    async fn wait_empty(&self, child: &mut Child, within: Duration) -> bool {
        tokio::time::timeout(within, async {
            child.wait().await.ok()?;
            loop {
                #[cfg(unix)]
                let empty = crate::sys::group_empty(self.pgid?).ok()?;
                #[cfg(windows)]
                let empty = self.tree.is_empty().ok()?;
                #[cfg(not(any(unix, windows)))]
                let empty = true;
                if empty {
                    return Some(());
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .is_ok_and(|result| result.is_some())
    }

    #[cfg(all(test, windows))]
    pub fn is_tree_alive(&self) -> bool {
        self.tree.alive()
    }
}

impl Drop for ChildProcessTree {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            if !self.reaped
                && let Some(pgid) = self.pgid
            {
                let _ = crate::sys::signal_group(pgid, true);
                unregister_active_pgid(pgid);
            }
            if let Some(mut watchdog) = self.watchdog.take() {
                watchdog.disarm();
            }
        }
        #[cfg(windows)]
        self.tree.end();
    }
}

/// Completes a CLI child process lifecycle after `stdout` closes (or after cancellation), keeping
/// `cancel_rx` active through BOTH `child.wait()` and bounded `stderr` draining so a lingering
/// child or inherited-stderr grandchild can never block turn cancellation indefinitely.
///
/// Returns `(interrupted, exit_status, stderr_tail)`.
pub async fn finish_cli_child(
    child: &mut Child,
    process_tree: &mut ChildProcessTree,
    mut stderr_task: tokio::task::JoinHandle<String>,
    cancel_rx: &mut oneshot::Receiver<()>,
    already_interrupted: bool,
) -> (bool, Option<ExitStatus>, String) {
    if already_interrupted {
        process_tree.terminate_and_wait(child).await;
        let stderr_tail = match tokio::time::timeout(STDERR_POST_EXIT_DRAIN, &mut stderr_task).await
        {
            Ok(Ok(tail)) => tail,
            _ => {
                stderr_task.abort();
                String::new()
            }
        };
        return (true, None, stderr_tail);
    }

    let (mut interrupted, mut exit_status) = tokio::select! {
        status = child.wait() => (false, status.ok()),
        _ = &mut *cancel_rx => {
            process_tree.terminate_and_wait(child).await;
            (true, None)
        }
    };

    let stderr_tail = if interrupted {
        match tokio::time::timeout(STDERR_POST_EXIT_DRAIN, &mut stderr_task).await {
            Ok(Ok(tail)) => tail,
            _ => {
                stderr_task.abort();
                String::new()
            }
        }
    } else {
        let deadline = tokio::time::sleep(STDERR_POST_EXIT_DRAIN);
        tokio::pin!(deadline);
        tokio::select! {
            result = &mut stderr_task => {
                process_tree.mark_reaped();
                result.unwrap_or_default()
            }
            _ = &mut *cancel_rx => {
                interrupted = true;
                exit_status = None;
                process_tree.terminate_and_wait(child).await;
                stderr_task.abort();
                String::new()
            }
            _ = &mut deadline => {
                process_tree.mark_reaped();
                stderr_task.abort();
                String::new()
            }
        }
    };

    (interrupted, exit_status, stderr_tail)
}

/// npm links the CLI name to its package entry point. Reading the matching
/// manifest avoids launching a Node interpreter just to populate the picker.
pub async fn npm_cli_version(program: &Path) -> Option<String> {
    let real = tokio::fs::canonicalize(program).await.ok()?;
    let (root, name) = match real.file_name()?.to_str()? {
        "codex.js" if real.parent()?.file_name()? == "bin" => {
            (real.parent()?.parent()?.to_owned(), "@openai/codex")
        }
        "cli.js" => (real.parent()?.to_owned(), "@anthropic-ai/claude-code"),
        "codex.cmd" | "claude.cmd" if cfg!(windows) => {
            let name = if real.file_name()? == "codex.cmd" {
                "@openai/codex"
            } else {
                "@anthropic-ai/claude-code"
            };
            if !tokio::fs::read_to_string(&real)
                .await
                .ok()?
                .replace('\\', "/")
                .contains(name)
            {
                return None;
            }
            (real.parent()?.join("node_modules").join(name), name)
        }
        _ => return None,
    };
    let bytes = tokio::fs::read(root.join("package.json")).await.ok()?;
    let manifest: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    if manifest["name"] != name {
        return None;
    }
    let version = manifest["version"].as_str()?;
    if version.is_empty()
        || !version
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-+".contains(&b))
    {
        return None;
    }
    Some(version.to_owned())
}

#[tokio::test]
async fn npm_codex_version_comes_from_its_own_manifest_without_running_js() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("bin");
    std::fs::create_dir(&dir).unwrap();
    let entry = dir.join("codex.js");
    std::fs::write(&entry, "throw new Error('do not run')").unwrap();
    let file = temp.path().join("package.json");
    std::fs::write(&file, r#"{"name":"other","version":"1.0.0"}"#).unwrap();
    assert_eq!(npm_cli_version(&entry).await, None);
    std::fs::write(&file, r#"{"name":"@openai/codex","version":"1.0.0"}"#).unwrap();
    assert_eq!(npm_cli_version(&entry).await.as_deref(), Some("1.0.0"));
}

/// Runs `spec` (a `--version` call) with `env` and a strict timeout, returning the first
/// non-empty output line, or why it gave none.
pub async fn run_version_probe(
    spec: &CliCommandSpec,
    env: &BTreeMap<String, String>,
    timeout: Duration,
) -> Result<Option<String>, VersionProbeError> {
    if spec.args == ["--version"]
        && let Some(version) = npm_cli_version(&spec.program).await
    {
        return Ok(Some(version));
    }
    let mut cmd = build_tokio_command(spec, None, env, &[]);
    cmd.stdin(Stdio::null());
    match tokio::time::timeout(timeout, cmd.output()).await {
        Ok(Ok(output)) if output.status.success() => {
            let stdout = String::from_utf8_lossy(&output.stdout);
            let stderr = String::from_utf8_lossy(&output.stderr);
            Ok(stdout
                .lines()
                .chain(stderr.lines())
                .map(str::trim)
                .find(|line| !line.is_empty())
                .map(str::to_owned))
        }
        Ok(Ok(output)) => Err(VersionProbeError::Exited(output.status.code())),
        Ok(Err(error)) => Err(VersionProbeError::Spawn(error.to_string())),
        Err(_) => Err(VersionProbeError::TimedOut),
    }
}

/// Why [`run_version_probe`] read no version.
#[derive(Debug)]
pub enum VersionProbeError {
    Exited(Option<i32>),
    Spawn(String),
    TimedOut,
}

/// Runs the version probe on a discovered [`InstalledBackendInfo`] with a strict timeout.
pub async fn probe_cli_version(info: &mut InstalledBackendInfo, timeout: Duration) {
    let Some(spec) = info.version_probe.as_ref() else {
        return;
    };
    match run_version_probe(spec, &BTreeMap::new(), timeout).await {
        Ok(Some(version)) => info.version = Some(version),
        Ok(None) => {}
        Err(VersionProbeError::Exited(code)) => {
            info.status = InstallStatus::Broken;
            info.detail = Some(format!("version probe exited with status {code:?}"));
        }
        Err(VersionProbeError::Spawn(error)) => {
            info.status = InstallStatus::Broken;
            info.detail = Some(format!("version probe spawn failed: {error}"));
        }
        Err(VersionProbeError::TimedOut) => {
            info.detail = Some("version probe timed out".to_owned());
        }
    }
}

fn default_extra_dirs(
    is_windows: bool,
    home: Option<&Path>,
    user_profile: Option<&Path>,
    app_data: Option<&Path>,
    local_app_data: Option<&Path>,
) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if is_windows {
        if let Some(profile) = user_profile {
            dirs.push(profile.join(".bun").join("bin"));
            dirs.push(profile.join(".local").join("bin"));
        }
        if let Some(roaming) = app_data {
            dirs.push(roaming.join("npm"));
        }
        if let Some(local) = local_app_data {
            dirs.push(local.join("Programs"));
            // Antigravity's Windows installer adds this folder to the user PATH.
            // An already running desktop may still have the old PATH.
            dirs.push(local.join("agy").join("bin"));
        }
    } else {
        if let Some(home_dir) = home {
            dirs.push(home_dir.join(".local").join("bin"));
            dirs.push(home_dir.join(".bun").join("bin"));
            dirs.push(home_dir.join(".npm-global").join("bin"));
        }
        dirs.push(PathBuf::from("/opt/homebrew/bin"));
        dirs.push(PathBuf::from("/usr/local/bin"));
    }
    dirs
}

fn parse_windows_pathext(raw: Option<&std::ffi::OsStr>) -> Vec<String> {
    let mut exts = Vec::new();
    if let Some(text) = raw.and_then(|value| value.to_str()) {
        for part in text.split(';') {
            let trimmed = part.trim();
            if trimmed.is_empty() {
                continue;
            }
            let normalized = if trimmed.starts_with('.') {
                trimmed.to_ascii_lowercase()
            } else {
                format!(".{}", trimmed.to_ascii_lowercase())
            };
            if DEFAULT_WINDOWS_EXTS.contains(&normalized.as_str()) && !exts.contains(&normalized) {
                exts.push(normalized);
            }
        }
    }
    if exts.is_empty() {
        DEFAULT_WINDOWS_EXTS
            .iter()
            .map(|ext| (*ext).to_owned())
            .collect()
    } else {
        exts
    }
}

fn candidate_filenames(stem: &str, env: &DiscoveryEnv) -> Vec<String> {
    if !env.is_windows {
        return vec![stem.to_owned()];
    }
    let exts = if env.pathext.is_empty() {
        DEFAULT_WINDOWS_EXTS
            .iter()
            .map(|ext| (*ext).to_owned())
            .collect()
    } else {
        env.pathext.clone()
    };
    // Never include the bare extensionless stem on Windows: npm installs a POSIX shell script
    // beside `.cmd` that fails under CreateProcess.
    exts.into_iter().map(|ext| format!("{stem}{ext}")).collect()
}

pub(in crate::agent) fn find_in_dirs(
    dirs: &[PathBuf],
    names: &[String],
    is_windows: bool,
) -> Option<PathBuf> {
    for dir in dirs {
        if dir.as_os_str().is_empty() {
            continue;
        }
        for name in names {
            let candidate = dir.join(name);
            if is_executable_file(&candidate, is_windows) {
                return Some(candidate);
            }
        }
    }
    None
}

fn is_executable_file(path: &Path, is_windows: bool) -> bool {
    if !path.is_file() {
        return false;
    }
    if is_windows {
        return true;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        path.metadata()
            .is_ok_and(|meta| meta.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        true
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn unhosted_processes_cannot_claim_another_lanes_process_tag_or_lease() {
        let backend = BackendId::ProviderCli(crate::agent::ProviderCliKind::ClaudeCode);
        let mut spec = crate::agent::SessionSpec::new("raw", ".");
        spec.env
            .insert(crate::procs::SESSION_TAG_ENV.into(), "other-tag".into());
        spec.env
            .insert(crate::agent::lease::ENV.into(), "other-lease".into());
        let env = resolve_effective_cli_env_with_policy(backend, &spec, false).unwrap();
        assert!(
            !env.contains_key(crate::procs::SESSION_TAG_ENV)
                && !env.contains_key(crate::agent::lease::ENV)
        );
        spec.hosted = true;
        let env = resolve_effective_cli_env_with_policy(backend, &spec, false).unwrap();
        assert_eq!(
            env.get(crate::procs::SESSION_TAG_ENV),
            spec.env.get(crate::procs::SESSION_TAG_ENV)
        );
    }

    #[tokio::test]
    async fn child_env_keeps_control_locators_and_removes_test_switches() {
        let mut cmd = if cfg!(windows) {
            let mut cmd = Command::new("cmd");
            cmd.args(["/d", "/c", "set MOMO_"]);
            cmd
        } else {
            Command::new("env")
        };
        cmd.env("MOMO_TEST_UNKNOWN", "internal")
            .env("MOMO_SOCKET", "socket")
            .env("MOMO_CONTROL_DIR", "dir")
            .env("MOMO_CLI_COMMAND", "cli");
        cmd.stdout(Stdio::piped());
        let program = PathBuf::from(cmd.as_std().get_program());
        use crate::agent::types::ProviderCliKind;
        for kind in [
            ProviderCliKind::ClaudeCode,
            ProviderCliKind::Codex,
            ProviderCliKind::Antigravity,
        ] {
            let (child, _tree) = spawn_cli_child(&mut cmd, "env", kind, &program).unwrap();
            let output = child.wait_with_output().await.unwrap();
            assert!(output.status.success());
            let env = String::from_utf8_lossy(&output.stdout);
            assert!(
                !env.lines()
                    .any(|s| s.to_ascii_uppercase().starts_with("MOMO_TEST_"))
            );
            for expected in [
                "MOMO_SOCKET=socket",
                "MOMO_CONTROL_DIR=dir",
                "MOMO_CLI_COMMAND=cli",
            ] {
                assert!(env.lines().any(|s| s == expected));
            }
        }
    }

    #[test]
    fn clear_control_locators_drops_inherited_locators_and_the_old_control_off_marker() {
        let mut cmd = tokio::process::Command::new("true");
        clear_control_locators(&mut cmd);
        let removed: Vec<String> = cmd
            .as_std()
            .get_envs()
            .filter(|(_, value)| value.is_none())
            .map(|(key, _)| key.to_string_lossy().into_owned())
            .collect();
        for key in [
            "MOMO_CONTROL_DIR",
            "MOMO_SOCKET",
            "MOMO_CONTROL_OFF",
            "MOMO_CLI_COMMAND",
        ] {
            assert!(removed.iter().any(|k| k == key), "{key}: {removed:?}");
        }
    }

    /// A probe started from a process without a console (the core) used to open a console window the person saw. The
    /// child reports whether its console window shows and which processes share its console; with `CREATE_NO_WINDOW`
    /// it has a console of its own nobody sees, never the test's (where the test has one) nor a new visible one
    /// (where it has none). Its answer comes back through the piped stdout. Both ways a CLI starts: the program
    /// itself and an npm `.cmd` shim through cmd.exe.
    #[cfg(windows)]
    #[tokio::test]
    async fn a_cli_starts_without_a_console_window_and_keeps_its_pipes() {
        use base64::Engine as _;
        let script = "Add-Type -Namespace MomoProbe -Name Console -MemberDefinition \
            '[DllImport(\"kernel32.dll\")] public static extern System.IntPtr GetConsoleWindow(); \
            [DllImport(\"kernel32.dll\")] public static extern uint GetConsoleProcessList(uint[] list, uint count); \
            [DllImport(\"user32.dll\")] public static extern bool IsWindowVisible(System.IntPtr window);'; \
            [Console]::Error.Write('probe-stderr'); \
            $list = New-Object uint32[] 64; \
            $count = [MomoProbe.Console]::GetConsoleProcessList($list, 64); \
            'visible=' + [MomoProbe.Console]::IsWindowVisible([MomoProbe.Console]::GetConsoleWindow()) + \
            ' sharing=' + (($list | Select-Object -First $count) -join ',')";
        let test = std::process::id().to_string();
        let utf16: Vec<u8> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let encoded = base64::engine::general_purpose::STANDARD.encode(utf16);
        let args = vec![
            "-NoProfile".to_owned(),
            "-NonInteractive".to_owned(),
            "-EncodedCommand".to_owned(),
            encoded.clone(),
        ];
        let dir = tempfile::tempdir().unwrap();
        let shim = dir.path().join("probe.cmd");
        fs::write(
            &shim,
            format!("@echo off\r\npowershell.exe -NoProfile -NonInteractive -EncodedCommand {encoded}\r\n"),
        )
        .unwrap();
        for spec in [
            CliCommandSpec::new(PathBuf::from("powershell.exe"), args, true),
            CliCommandSpec::new(shim, Vec::new(), true),
        ] {
            let output = build_tokio_command(&spec, Some(dir.path()), &BTreeMap::new(), &[])
                .stdin(Stdio::null())
                .output()
                .await
                .unwrap();
            assert!(output.status.success(), "{:?}: {output:?}", spec.program);
            let answer = String::from_utf8_lossy(&output.stdout).trim().to_owned();
            let (visible, sharing) = answer
                .strip_prefix("visible=")
                .and_then(|rest| rest.split_once(" sharing="))
                .unwrap_or_else(|| panic!("{:?} answered {answer:?}", spec.program));
            assert_eq!(
                visible, "False",
                "{:?} showed its console window",
                spec.program
            );
            assert!(
                !sharing.split(',').any(|pid| pid == test),
                "{:?} shares the test's console: {sharing}",
                spec.program
            );
            assert!(String::from_utf8_lossy(&output.stderr).contains("probe-stderr"));
        }
    }

    #[test]
    fn windows_agy_fills_a_missing_home_and_keeps_the_quota_pair() {
        let profile = r"C:\Users\한 글";
        for invalid in [None, Some(""), Some(r"\Users\other"), Some("Z:relative")] {
            assert_eq!(
                agy_homes(invalid, Some("C:/Users/한 글")),
                Some((profile.into(), profile.into()))
            );
        }
        assert_eq!(
            agy_homes(Some("D:/dev"), Some(profile)),
            Some((r"D:\dev".into(), profile.into()))
        );
        let account = r"E:\App Data\momo\accounts\agy";
        assert_eq!(
            agy_homes(Some(account), Some(account)),
            Some((account.into(), account.into()))
        );
        assert_eq!(agy_homes(Some(".gemini"), Some("")), None);
        let mut cmd = Command::new("agy.exe");
        let env = BTreeMap::from([
            ("Home".into(), ".gemini".into()),
            ("UserProfile".into(), "C:/Users/한 글".into()),
        ]);
        apply_agy_homes(&mut cmd, Path::new("agy.exe"), &env);
        for key in ["HOME", "USERPROFILE"] {
            assert!(
                cmd.as_std()
                    .get_envs()
                    .any(|(k, v)| k == key && v == Some(profile.as_ref()))
            );
        }
    }

    fn make_file(dir: &Path, name: &str, executable: bool) -> PathBuf {
        let path = dir.join(name);
        fs::write(&path, b"#!/bin/sh\necho 1.0.0\n").unwrap();
        #[cfg(unix)]
        if executable {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = fs::metadata(&path).unwrap().permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&path, perms).unwrap();
        }
        #[cfg(not(unix))]
        let _ = executable;
        path
    }

    /// A Homebrew/npm `codex` is `#!/usr/bin/env node` beside its `node`; a Finder-launched core's `PATH` is launchd's
    /// bare one. Before the CLI's folder went first on its `PATH`, this spawn exited 127 (`env: node: No such file`).
    #[cfg(unix)]
    #[tokio::test]
    async fn npm_cli_whose_interpreter_sits_beside_it_runs_under_bare_launchd_path() {
        use momo_base::test_script::write_script;
        let bin = tempfile::tempdir().unwrap();
        write_script(
            bin.path(),
            "momo-fake-node",
            "#!/bin/sh\necho ran-by-sibling-interpreter\n",
        );
        write_script(bin.path(), "codex", "#!/usr/bin/env momo-fake-node\n");
        let cli = bin.path().join("codex");

        let spec = CliCommandSpec::new(cli, vec!["--version".to_owned()], false);
        let env = BTreeMap::from([(
            "PATH".to_owned(),
            "/usr/bin:/bin:/usr/sbin:/sbin".to_owned(),
        )]);
        let output = build_tokio_command(&spec, None, &env, &[])
            .stdin(Stdio::null())
            .output()
            .await
            .unwrap();
        assert!(
            output.status.success(),
            "status {:?}, stderr {}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&output.stdout).trim(),
            "ran-by-sibling-interpreter"
        );
    }

    #[test]
    fn program_dir_goes_first_once_and_relative_programs_leave_path_alone() {
        let joined = |dirs: &[&str]| std::env::join_paths(dirs).unwrap();
        #[cfg(unix)]
        let (bin, other) = ("/opt/homebrew/bin", "/usr/bin");
        #[cfg(windows)]
        let (bin, other) = (r"C:\npm", r"C:\Windows");
        let program = Path::new(bin).join("codex");
        assert_eq!(
            path_with_program_dir(&program, Some(joined(&[other]))),
            joined(&[bin, other])
        );
        assert_eq!(
            path_with_program_dir(&program, Some(joined(&[other, bin]))),
            joined(&[other, bin])
        );
        assert_eq!(
            path_with_program_dir(Path::new("codex"), Some(joined(&[other]))),
            joined(&[other])
        );
        assert_eq!(path_with_program_dir(&program, None), joined(&[bin]));
    }

    #[test]
    fn isolated_builds_skip_incremental_graphs_but_keep_target_layout_and_overrides() {
        let home = crate::paths::momo_home();
        let cwd = crate::paths::workspaces_root(&home).join("repo/agent-123");
        let mut env = BTreeMap::new();
        worktree_cargo_env(&home.join("repo"), &mut env);
        assert!(env.is_empty());
        worktree_cargo_env(&cwd, &mut env);
        assert_eq!(
            env,
            BTreeMap::from([("CARGO_INCREMENTAL".into(), "0".into())])
        );
        for key in [
            "CARGO_INCREMENTAL",
            "CARGO_BUILD_INCREMENTAL",
            "CARGO_PROFILE_TEST_INCREMENTAL",
        ] {
            let mut explicit = BTreeMap::from([
                (key.into(), "1".into()),
                ("CARGO_TARGET_DIR".into(), "custom".into()),
            ]);
            let before = explicit.clone();
            worktree_cargo_env(&cwd, &mut explicit);
            assert_eq!(explicit, before);
        }
    }

    #[test]
    fn login_shell_runtime_exports_reach_managed_cli_and_tool_environments() {
        let names = [
            "CARGO_BUILD_JOBS",
            "CARGO_TARGET_DIR",
            "CARGO_BUILD_BUILD_DIR",
            "CARGO_INCREMENTAL",
            "CMAKE_BUILD_PARALLEL_LEVEL",
            "RUST_TEST_THREADS",
            "LANG",
            "LC_MESSAGES",
            "HTTP_PROXY",
            "HTTPS_PROXY",
            "ALL_PROXY",
            "NO_PROXY",
            "http_proxy",
            "https_proxy",
            "all_proxy",
            "no_proxy",
            "PI_PROXY",
            "NODE_EXTRA_CA_CERTS",
            "SSL_CERT_FILE",
            "REQUESTS_CA_BUNDLE",
            "JAVA_HOME",
            "GOPATH",
            "NVM_DIR",
            "PNPM_HOME",
            "AWS_REGION",
            "AWS_DEFAULT_REGION",
            "KUBECONFIG",
            "PYENV_ROOT",
            "ANDROID_HOME",
            "ANDROID_SDK_ROOT",
            "DEVELOPER_DIR",
            "NODE_OPTIONS",
            "GIT_SSH",
            "EDITOR",
            "NPM_CONFIG_PREFIX",
            "npm_config_prefix",
            "NPM_CONFIG_CACHE",
            "npm_config_cache",
            "VOLTA_HOME",
        ];
        let host: BTreeMap<_, _> = names
            .iter()
            .chain(
                [
                    "HOME",
                    "USERPROFILE",
                    "MOMO_TEST_PROBE",
                    "MOMO_CONTROL_DIR",
                    "OPENAI_API_KEY",
                    "GITLAB_TOKEN",
                    "BRAVE_API_KEY",
                    "npm_config_//registry.example/:_authToken",
                ]
                .iter(),
            )
            .map(|&name| (name.to_owned(), "shell-fixture".to_owned()))
            .collect();
        for selector in [
            None,
            Some("CLAUDE_CONFIG_DIR"),
            Some("CODEX_HOME"),
            Some("ANTIGRAVITY_GEMINI_DIR"),
        ] {
            let mut env = BTreeMap::from([("MOMO_CONTROL_DIR".into(), "lane-fixture".into())]);
            if let Some(key) = selector {
                env.insert(key.into(), "account-fixture".into());
            }
            merge_host_tool_env(&mut env, host.clone());
            for name in names {
                let key = if cfg!(windows) {
                    name.to_ascii_uppercase()
                } else {
                    name.to_owned()
                };
                assert_eq!(env[&key], "shell-fixture", "{name}");
            }
            assert_eq!(env["MOMO_CONTROL_DIR"], "lane-fixture");
            assert!(!env.contains_key("HOME") && !env.contains_key("USERPROFILE"));
            for blocked in [
                "MOMO_TEST_PROBE",
                "OPENAI_API_KEY",
                "GITLAB_TOKEN",
                "BRAVE_API_KEY",
                "npm_config_//registry.example/:_authToken",
            ] {
                assert!(!env.contains_key(blocked), "{blocked}");
            }
            if let Some(key) = selector {
                assert_eq!(env[key], "account-fixture");
            }
        }
    }

    #[tokio::test]
    async fn login_shell_path_fills_an_unset_path_and_keeps_a_given_one() {
        let mut given = BTreeMap::from([("PATH".to_owned(), "/given".to_owned())]);
        with_host_tool_env(&mut given).await;
        assert_eq!(given.get("PATH").map(String::as_str), Some("/given"));

        let mut unset = BTreeMap::from([("CODEX_HOME".to_owned(), "/iso".to_owned())]);
        with_host_tool_env(&mut unset).await;
        assert_eq!(unset.get("PATH"), std::env::var("PATH").ok().as_ref());
    }

    #[test]
    fn windows_finds_antigravity_before_a_path_refresh_without_overriding_path() {
        let local = tempfile::tempdir().unwrap();
        let vendor = local.path().join("agy").join("bin");
        std::fs::create_dir_all(&vendor).unwrap();
        let installed = make_file(&vendor, "agy.exe", false);
        let mut env = DiscoveryEnv {
            path_dirs: Vec::new(),
            extra_dirs: default_extra_dirs(true, None, None, None, Some(local.path())),
            managed_dirs: Vec::new(),
            managed_first: Vec::new(),
            pathext: vec![".exe".to_owned()],
            is_windows: true,
        };
        let agy = BackendId::ProviderCli(ProviderCliKind::Antigravity);
        assert_eq!(detect_cli_in(agy, &env).binary_path, Some(installed));
        let explicit = make_file(local.path(), "agy.exe", false);
        env.use_spawn_path(&BTreeMap::from([(
            "Path".into(),
            local.path().to_string_lossy().into_owned(),
        )]));
        assert_eq!(detect_cli_in(agy, &env).binary_path, Some(explicit));
    }

    #[test]
    fn windows_discovery_skips_extensionless_posix_shim_and_marks_cmd_shim() {
        let dir = tempfile::tempdir().unwrap();
        // npm writes an extensionless POSIX script next to claude.cmd
        make_file(dir.path(), "claude", false);
        let cmd_path = make_file(dir.path(), "claude.cmd", false);
        let exe_path = make_file(dir.path(), "codex.exe", false);
        make_file(dir.path(), "codex.cmd", false);

        let env = DiscoveryEnv {
            path_dirs: vec![dir.path().to_path_buf()],
            extra_dirs: Vec::new(),
            managed_dirs: Vec::new(),
            managed_first: Vec::new(),
            pathext: vec![".exe".to_owned(), ".cmd".to_owned()],
            is_windows: true,
        };

        let claude = detect_cli_in(BackendId::ProviderCli(ProviderCliKind::ClaudeCode), &env);
        assert!(claude.is_available());
        assert_eq!(claude.binary_path.as_deref(), Some(cmd_path.as_path()));
        assert_eq!(claude.source, Some(DiscoverySource::UserInstall));
        let probe = claude.version_probe.as_ref().unwrap();
        assert!(probe.use_cmd_shim);
        assert_eq!(probe.args, ["--version"]);

        let codex = detect_cli_in(BackendId::ProviderCli(ProviderCliKind::Codex), &env);
        assert!(codex.is_available());
        assert_eq!(codex.binary_path.as_deref(), Some(exe_path.as_path()));
        assert!(!codex.version_probe.as_ref().unwrap().use_cmd_shim);

        // Missing CLI never falls back to a bare executable name.
        let agy = detect_cli_in(BackendId::ProviderCli(ProviderCliKind::Antigravity), &env);
        assert_eq!(agy.status, InstallStatus::Missing);
        assert!(agy.binary_path.is_none());
        assert!(agy.version_probe.is_none());
    }

    #[test]
    fn user_path_wins_over_managed_copy_and_respects_unix_execute_bit() {
        let user_dir = tempfile::tempdir().unwrap();
        let managed_dir = tempfile::tempdir().unwrap();

        // Non-executable file in user dir should be ignored on Unix.
        make_file(user_dir.path(), "omp", false);
        let managed_omp = make_file(managed_dir.path(), "omp", true);
        let user_claude = make_file(user_dir.path(), "claude", true);
        make_file(managed_dir.path(), "claude", true);

        let env = DiscoveryEnv {
            path_dirs: vec![user_dir.path().to_path_buf()],
            extra_dirs: Vec::new(),
            managed_dirs: vec![managed_dir.path().to_path_buf()],
            managed_first: Vec::new(),
            pathext: Vec::new(),
            is_windows: false,
        };

        let claude = detect_cli_in(BackendId::ProviderCli(ProviderCliKind::ClaudeCode), &env);
        assert_eq!(claude.binary_path.as_deref(), Some(user_claude.as_path()));
        assert_eq!(claude.source, Some(DiscoverySource::UserInstall));

        let omp = detect_cli_in(BackendId::Omp, &env);
        #[cfg(unix)]
        {
            assert_eq!(omp.binary_path.as_deref(), Some(managed_omp.as_path()));
            assert_eq!(omp.source, Some(DiscoverySource::ManagedCopy));
        }
        #[cfg(not(unix))]
        {
            let _ = managed_omp;
            assert!(omp.is_available());
        }
    }

    #[test]
    fn direct_api_discovery_checks_env_without_exposing_secrets() {
        let secret = "sk-ant-super-secret-value";
        let info = detect_direct_api_in(DirectApiProvider::Anthropic, |key| {
            (key == "ANTHROPIC_API_KEY").then(|| secret.to_owned())
        });
        assert!(info.is_available());
        assert_eq!(info.source, Some(DiscoverySource::EnvironmentCredentials));
        assert!(!info.detail.as_deref().unwrap_or("").contains(secret));

        let missing = detect_direct_api_in(DirectApiProvider::OpenRouter, |_| None);
        assert_eq!(missing.status, InstallStatus::Unauthenticated);
    }

    #[test]
    fn windows_cmd_quoting_handles_spaces_quotes_and_percents() {
        assert_eq!(quote_cmd_arg("--version"), "--version");
        assert_eq!(
            quote_cmd_arg("C:\\Program Files\\claude.cmd"),
            "\"C:\\Program Files\\claude.cmd\""
        );
        assert_eq!(quote_cmd_arg("100% \"ok\""), "\"100%% \"\"ok\"\"\"");
    }

    #[test]
    fn turn_cancel_slot_generation_prevents_old_cleanup_from_cancelling_new_turn() {
        let slot = TurnCancelSlot::new();
        let (gen1, mut rx1) = slot.begin();
        let (gen2, mut rx2) = slot.begin();
        assert!(gen2 > gen1);

        // Turn 1 was cancelled when turn 2 began.
        assert!(rx1.try_recv().is_ok());

        // Turn 1's cleanup runs AFTER turn 2 started: it must NOT clear or cancel turn 2.
        assert!(!slot.finish(gen1));
        assert!(matches!(
            rx2.try_recv(),
            Err(tokio::sync::oneshot::error::TryRecvError::Empty)
        ));

        // Cancelling now still reaches turn 2.
        assert!(slot.cancel());
        assert!(rx2.try_recv().is_ok());
    }

    #[tokio::test]
    async fn bounded_stderr_drains_over_128kib_without_deadlock() {
        let dir = tempfile::tempdir().unwrap();
        #[cfg(windows)]
        let mut cmd = {
            let script = dir.path().join("noisy.cmd");
            // Emit ~160 KiB to stderr (2000 lines * ~85 bytes) then print marker to stdout.
            let body = concat!(
                "@echo off\r\n",
                "for /L %%i in (1,1,2000) do @echo STDERR-NOISE-LINE-%%i-0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ 1>&2\r\n",
                "echo DONE-STDOUT\r\n"
            );
            std::fs::write(&script, body).unwrap();
            let spec = CliCommandSpec::new(script, vec![], true);
            build_tokio_command(&spec, Some(dir.path()), &BTreeMap::new(), &[])
        };
        #[cfg(not(windows))]
        let mut cmd = {
            let spec = CliCommandSpec::new(
                PathBuf::from("/bin/sh"),
                vec![
                    "-c".to_owned(),
                    "i=0; while [ $i -lt 2500 ]; do printf 'STDERR-NOISE-%04d-0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ\\n' $i >&2; i=$((i+1)); done; echo DONE-STDOUT".to_owned(),
                ],
                false,
            );
            build_tokio_command(&spec, Some(dir.path()), &BTreeMap::new(), &[])
        };

        let (mut child, mut tree) = spawn_managed_child(&mut cmd, "noisy").unwrap();
        let stderr_task = spawn_bounded_stderr(child.stderr.take());
        let mut stdout = child.stdout.take().unwrap();
        let mut out_bytes = Vec::new();
        tokio::time::timeout(Duration::from_secs(15), stdout.read_to_end(&mut out_bytes))
            .await
            .expect("stdout must not deadlock while verbose stderr is drained")
            .unwrap();
        let status = child.wait().await.unwrap();
        tree.mark_reaped();
        let stderr_tail = stderr_task.await.unwrap();

        assert!(status.success());
        assert!(String::from_utf8_lossy(&out_bytes).contains("DONE-STDOUT"));
        assert!(stderr_tail.len() <= STDERR_TAIL_LIMIT_BYTES);
        assert!(stderr_tail.contains("STDERR-NOISE"));
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn windows_job_object_terminates_cmd_wrapper_and_grandchild_process_tree() {
        use tokio::io::AsyncBufReadExt as _;

        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("wrapper.cmd");
        // Spawn a long-lived child process inside the .cmd wrapper.
        std::fs::write(
            &script,
            "@echo off\r\necho READY\r\nping -n 30 127.0.0.1 >nul\r\n",
        )
        .unwrap();
        let spec = CliCommandSpec::new(script, vec![], true);
        let mut cmd = build_tokio_command(&spec, Some(dir.path()), &BTreeMap::new(), &[]);
        let (mut child, mut tree) = spawn_managed_child(&mut cmd, "wrapper").unwrap();
        let _stderr = spawn_bounded_stderr(child.stderr.take());

        // Wait until the wrapper prints READY (so ping.exe is starting/running).
        let stdout = child.stdout.take().unwrap();
        let mut lines = tokio::io::BufReader::new(stdout).lines();
        let first = tokio::time::timeout(Duration::from_secs(5), lines.next_line())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(first.as_deref().map(str::trim), Some("READY"));

        // Give cmd.exe a moment to launch ping.exe inside the job.
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert!(tree.is_tree_alive());

        assert!(tree.terminate_and_wait(&mut child).await);
        assert!(
            !tree.is_tree_alive(),
            "Job Object must terminate wrapper and grandchild processes"
        );
    }

    #[tokio::test]
    async fn finish_cli_child_cancels_during_post_stdout_wait_and_stderr_drain() {
        let dir = tempfile::tempdir().unwrap();
        #[cfg(windows)]
        let mut cmd = {
            let script = dir.path().join("linger.cmd");
            // Keep running after stdout is closed/dropped by the caller to exercise cancel during child.wait().
            std::fs::write(&script, "@echo off\r\nping -n 30 127.0.0.1 >nul\r\n").unwrap();
            let spec = CliCommandSpec::new(script, vec![], true);
            build_tokio_command(&spec, Some(dir.path()), &BTreeMap::new(), &[])
        };
        #[cfg(not(windows))]
        let mut cmd = {
            let spec = CliCommandSpec::new(
                PathBuf::from("/bin/sh"),
                vec!["-c".to_owned(), "exec 1>&-; sleep 30".to_owned()],
                false,
            );
            build_tokio_command(&spec, Some(dir.path()), &BTreeMap::new(), &[])
        };

        let (mut child, mut tree) = spawn_managed_child(&mut cmd, "linger").unwrap();
        let stderr_task = spawn_bounded_stderr(child.stderr.take());
        drop(child.stdout.take());
        drop(child.stdin.take());

        let (cancel_tx, mut cancel_rx) = oneshot::channel();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(80)).await;
            let _ = cancel_tx.send(());
        });

        let (interrupted, exit_status, _stderr) = tokio::time::timeout(
            Duration::from_secs(5),
            finish_cli_child(&mut child, &mut tree, stderr_task, &mut cancel_rx, false),
        )
        .await
        .expect("cancel must interrupt lingering post-stdout wait/stderr drain promptly");

        assert!(interrupted);
        assert!(exit_status.is_none());
        #[cfg(windows)]
        assert!(!tree.is_tree_alive());
    }

    #[test]
    fn resolve_env_base_url_matches_discovery_for_all_providers() {
        let env = |pairs: &[(&str, &str)]| {
            let map: BTreeMap<String, String> = pairs
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect();
            move |key: &str| map.get(key).cloned()
        };

        let ollama_env = env(&[("OLLAMA_HOST", "127.0.0.1:11435")]);
        assert!(
            detect_direct_api_in(DirectApiProvider::OpenAiCompatible, &ollama_env).is_available()
        );
        assert_eq!(
            resolve_env_base_url_in(DirectApiProvider::OpenAiCompatible, &ollama_env).as_deref(),
            Some("http://127.0.0.1:11435/v1")
        );

        let compat_env = env(&[
            ("OPENAI_BASE_URL", "https://gateway.example.com/v1"),
            ("OLLAMA_HOST", "127.0.0.1:11435"),
        ]);
        assert!(
            detect_direct_api_in(DirectApiProvider::OpenAiCompatible, &compat_env).is_available()
        );
        assert_eq!(
            resolve_env_base_url_in(DirectApiProvider::OpenAiCompatible, &compat_env).as_deref(),
            Some("https://gateway.example.com/v1")
        );

        let ant_env = env(&[(
            "ANTHROPIC_BASE_URL",
            "https://anthropic-proxy.example.com/v1",
        )]);
        assert_eq!(
            resolve_env_base_url_in(DirectApiProvider::Anthropic, &ant_env).as_deref(),
            Some("https://anthropic-proxy.example.com/v1")
        );
    }

    #[test]
    fn unix_watchdog_script_polls_group_liveness_and_escalates_to_sigkill() {
        let script = unix_watchdog_script(4242);
        assert!(script.contains("kill -TERM -4242"));
        assert!(script.contains("kill -0 -4242"));
        assert!(script.contains("kill -KILL -4242"));
        assert!(script.contains("[ \"$line\" != ok ]"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn posix_terminate_escalates_to_sigkill_for_lingering_descendant_after_parent_exits_on_sigterm()
     {
        // Spawn a process-group leader that forks a grandchild trapping SIGTERM, while the leader
        // itself exits promptly on SIGTERM. `terminate_and_wait` must still detect the live group
        // via `kill(-pgid, 0)` and escalate to `SIGKILL` on `-pgid`.
        let mut cmd = Command::new("/bin/sh");
        cmd.arg("-c")
            .arg("/bin/sh -c 'trap \"\" TERM; echo $$; exec sleep 30' & wait")
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        crate::sys::own_group(cmd.as_std_mut());

        let (mut child, mut tree) = spawn_managed_child(&mut cmd, "posix-watchdog-test").unwrap();
        let mut stdout = tokio::io::BufReader::new(child.stdout.take().unwrap());
        let mut pid_line = String::new();
        tokio::io::AsyncBufReadExt::read_line(&mut stdout, &mut pid_line)
            .await
            .unwrap();
        let grandchild_pid: u32 = pid_line.trim().parse().expect("grandchild pid printed");
        assert!(crate::sys::alive(grandchild_pid));

        assert!(tree.terminate_and_wait(&mut child).await);
        assert!(
            !crate::sys::alive(grandchild_pid),
            "grandchild trapping SIGTERM must be killed via SIGKILL escalation on -pgid"
        );
    }
}

#[cfg(test)]
#[path = "detect_spawn_tests.rs"]
mod spawn_tests;
