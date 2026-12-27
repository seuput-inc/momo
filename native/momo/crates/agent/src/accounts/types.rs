//! Wire-contract and persistence types for Momo's Account-First 1:N Multi-Account registry
//! and Orchestration configuration.
//!
//! All wire-facing structs use `#[serde(rename_all = "camelCase")]`; tagged enums use
//! `snake_case` variants/tags matching the frozen wire contract shared with the TypeScript UI.

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::agent::types::{BackendId, BackendKind};

/// High-level runtime family of a registered account.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountRuntimeKind {
    ProviderCli,
    DirectApi,
    Omp,
}

impl From<BackendKind> for AccountRuntimeKind {
    fn from(kind: BackendKind) -> Self {
        match kind {
            BackendKind::ProviderCli => Self::ProviderCli,
            BackendKind::DirectApi => Self::DirectApi,
            BackendKind::Omp => Self::Omp,
        }
    }
}

impl fmt::Display for AccountRuntimeKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ProviderCli => f.write_str("provider_cli"),
            Self::DirectApi => f.write_str("direct_api"),
            Self::Omp => f.write_str("omp"),
        }
    }
}

/// Readiness / authentication state of a registered account.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum AccountStatus {
    Ready,
    NeedsAuth,
    BinaryMissing,
    Error { message: String },
}

/// Optional identity metadata discovered from a provider login or API verification.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountIdentity {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_tier: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub org_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub org_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
}

/// Model descriptor cached on a registered account.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountModelDescriptor {
    pub id: String,
    pub name: String,
    pub provider: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sub_provider: Option<String>,
    #[serde(default)]
    pub reasoning: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reasoning_efforts: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
    /// Service-tier ids the provider reported for this model (Codex `serviceTiers[].id`, an OpenAI-compatible
    /// `/models` row's `service_tiers`); `None` when it reported none. Refines [`crate::agent::speed::speed_support`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_tiers: Option<Vec<String>>,
    /// Speed tiers beyond Standard this model offers on its account (`fast`, `ultrafast`): computed for the wire
    /// ([`StoredAccount::to_wire`]), never trusted from a stored file.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub speed_modes: Vec<crate::agent::speed::SpeedMode>,
    /// Other ids the provider listed for this same model and a chat, role or tab may have saved (Claude Code's
    /// `default` alias when its row was settled into this one, `accounts::models::settle_alias_rows`): a lookup by
    /// one of them finds this row, and the saved id stays what the CLI is sent.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<String>,
}

impl AccountModelDescriptor {
    /// Whether `id` names this row: its own id or one of its aliases.
    pub fn answers_to(&self, id: &str) -> bool {
        self.id == id || self.aliases.iter().any(|alias| alias == id)
    }
}

/// Wire-safe summary describing how an account stores its credentials/profile.
///
/// Never exposes raw secrets or sensitive host filesystem paths over IPC.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AccountStorageSummary {
    ManagedCliHome { isolated: bool },
    EncryptedSecret,
    OmpProfile { isolated: bool },
}

/// Internal persisted storage descriptor (written to `accounts.json`; NEVER stores plaintext API keys).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AccountStorageSpec {
    ManagedCliHome {
        /// Safe relative path under `<userData>/accounts/` (e.g. `claude_code/acc_...`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        relative_dir: Option<String>,
        isolated: bool,
        /// Environment variable injected into child CLI processes (e.g. `CLAUDE_CONFIG_DIR`, `CODEX_HOME`).
        env_var: String,
        /// Optional opaque vault reference ID (used for Antigravity encrypted credential vault).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        secret_ref: Option<String>,
    },
    EncryptedSecret {
        /// Opaque vault reference ID under `<userData>/accounts/.vault/` (NEVER the raw API key).
        secret_ref: String,
    },
    OmpProfile {
        /// Safe relative path under `<userData>/accounts/` when `isolated == true`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        relative_dir: Option<String>,
        isolated: bool,
    },
}

impl AccountStorageSpec {
    pub fn to_summary(&self) -> AccountStorageSummary {
        match self {
            Self::ManagedCliHome { isolated, .. } => AccountStorageSummary::ManagedCliHome {
                isolated: *isolated,
            },
            Self::EncryptedSecret { .. } => AccountStorageSummary::EncryptedSecret,
            Self::OmpProfile { isolated, .. } => AccountStorageSummary::OmpProfile {
                isolated: *isolated,
            },
        }
    }

    pub fn secret_ref(&self) -> Option<&str> {
        match self {
            Self::EncryptedSecret { secret_ref } => Some(secret_ref.as_str()),
            Self::ManagedCliHome { secret_ref, .. } => secret_ref.as_deref(),
            Self::OmpProfile { .. } => None,
        }
    }

    pub fn relative_dir(&self) -> Option<&str> {
        match self {
            Self::ManagedCliHome { relative_dir, .. } | Self::OmpProfile { relative_dir, .. } => {
                relative_dir.as_deref()
            }
            Self::EncryptedSecret { .. } => None,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ModelsSource {
    #[default]
    Fallback,
    Live,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogStamp {
    #[serde(default)]
    pub models_source: ModelsSource,
    pub models_refreshed_at: Option<u64>,
    pub models_cli_version: Option<String>,
    /// The catalog a running session read (`sync_omp_models`, its extensions' models included), not a CLI probe's:
    /// a host OMP account's probe never writes over it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub models_from_session: bool,
    /// Provider IDs registered in this isolated OMP profile, independent of model availability.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub omp_providers: Option<std::collections::BTreeSet<String>>,
}

/// Wire-facing registered account representation.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RegisteredAccount {
    pub id: String,
    pub kind: AccountRuntimeKind,
    pub backend: BackendId,
    pub label: String,
    pub enabled: bool,
    #[serde(default)]
    pub identity: AccountIdentity,
    pub storage: AccountStorageSummary,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_base_url: Option<String>,
    #[serde(default)]
    pub cached_models: Vec<AccountModelDescriptor>,
    #[serde(flatten, default)]
    pub catalog: CatalogStamp,
    pub status: AccountStatus,
    pub created_at_ms: u64,
    pub updated_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_verified_at_ms: Option<u64>,
}

impl fmt::Debug for RegisteredAccount {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RegisteredAccount")
            .field("id", &self.id)
            .field("kind", &self.kind)
            .field("backend", &self.backend)
            .field("label", &self.label)
            .field("enabled", &self.enabled)
            .field("storage", &self.storage)
            .field(
                "custom_base_url",
                &self.custom_base_url.as_ref().map(|_| "[REDACTED_URL]"),
            )
            .field("cached_models_len", &self.cached_models.len())
            .field("status", &self.status)
            .finish()
    }
}

/// Persisted account record stored in `<userData>/accounts.json`.
///
/// Raw secrets are NEVER placed in this struct; Direct API keys and Antigravity tokens live
/// exclusively in the encrypted secret vault referenced by `storage_spec`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredAccount {
    pub id: String,
    pub kind: AccountRuntimeKind,
    pub backend: BackendId,
    pub label: String,
    pub enabled: bool,
    #[serde(default)]
    pub identity: AccountIdentity,
    pub storage_spec: AccountStorageSpec,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_base_url: Option<String>,
    #[serde(default)]
    pub cached_models: Vec<AccountModelDescriptor>,
    #[serde(flatten, default)]
    pub catalog: CatalogStamp,
    pub status: AccountStatus,
    pub created_at_ms: u64,
    pub updated_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_verified_at_ms: Option<u64>,
}

impl fmt::Debug for StoredAccount {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StoredAccount")
            .field("id", &self.id)
            .field("kind", &self.kind)
            .field("backend", &self.backend)
            .field("label", &self.label)
            .field("enabled", &self.enabled)
            .field("storage", &self.storage_spec.to_summary())
            .field(
                "custom_base_url",
                &self.custom_base_url.as_ref().map(|_| "[REDACTED_URL]"),
            )
            .field("status", &self.status)
            .finish()
    }
}

impl StoredAccount {
    pub fn to_wire(&self) -> RegisteredAccount {
        RegisteredAccount {
            id: self.id.clone(),
            kind: self.kind,
            backend: self.backend,
            label: self.label.clone(),
            enabled: self.enabled,
            identity: self.identity.clone(),
            storage: self.storage_spec.to_summary(),
            custom_base_url: self
                .custom_base_url
                .as_deref()
                .and_then(super::store::sanitize_stored_custom_base_url),
            catalog: self.catalog.clone(),
            cached_models: self
                .cached_models
                .iter()
                .map(|model| {
                    let mut model = model.clone();
                    model.speed_modes = crate::agent::speed::speed_support(
                        self.backend,
                        &model.id,
                        model.sub_provider.as_deref(),
                        model.service_tiers.as_deref(),
                    )
                    .modes();
                    model
                })
                .collect(),
            status: self.status.clone(),
            created_at_ms: self.created_at_ms,
            updated_at_ms: self.updated_at_ms,
            last_verified_at_ms: self.last_verified_at_ms,
        }
    }
}

/// Reference to a concrete `(account_id, model_id)` pair for orchestration roles & fallback chains.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AccountModelRef {
    pub account_id: String,
    pub model_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sub_provider: Option<String>,
    /// The role's serving speed (`agent::speed`); kept only while the model offers it
    /// (`store::clamp_orchestration_options`).
    #[serde(
        default,
        skip_serializing_if = "crate::agent::speed::SpeedMode::is_standard"
    )]
    pub speed: crate::agent::speed::SpeedMode,
    /// The role's fixed level or `auto`; unset selects auto when several concrete levels are available. Kept only
    /// while the model offers it (`store::clamp_orchestration_options`); a lane opens with it (`sidecar.open {effort}`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
}

/// Failure classes that may trigger orchestration fallback chains.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FallbackTrigger {
    RateLimit,
    QuotaExhausted,
    AuthError,
    Overloaded,
    Unavailable,
}

/// Fallback routing configuration across registered accounts/models.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FallbackConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub triggers: Vec<FallbackTrigger>,
    #[serde(default)]
    pub default_chain: Vec<AccountModelRef>,
    #[serde(default)]
    pub role_chains: BTreeMap<String, Vec<AccountModelRef>>,
}

impl Default for FallbackConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            triggers: vec![
                FallbackTrigger::RateLimit,
                FallbackTrigger::QuotaExhausted,
                FallbackTrigger::Overloaded,
                FallbackTrigger::Unavailable,
            ],
            default_chain: Vec::new(),
            role_chains: BTreeMap::new(),
        }
    }
}

/// Strategy used by Momo's always-on automatic account rotation across sibling accounts.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RotationStrategy {
    /// Drain accounts with imminent resets and larger remaining quota first (`required_drain`, a 5h
    /// window's remaining capped by a long window that outlasts it), demoting an account with any 5h,
    /// daily, weekly or monthly window at 85% or more, and otherwise preferring larger remaining
    /// headroom.
    #[default]
    Quota,
    /// Use the current account until exhausted or cooled down, then switch to the next available
    /// account ranked by imminent reset and remaining headroom. Legacy stored `"even"` maps here.
    #[serde(alias = "even")]
    Drain,
}

fn default_rotate_always_on() -> bool {
    true
}

/// Legacy `orchestration.json` files may contain `"rotateOnUsageLimit": false`; account rotation is
/// now always enabled and cannot be disabled, so any stored boolean normalizes to `true`.
fn deserialize_rotate_always_on<'de, D>(deserializer: D) -> Result<bool, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let _ = Option::<bool>::deserialize(deserializer)?;
    Ok(true)
}

/// Single-coordinator + specialist role assignments and fallback routing configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OrchestrationConfig {
    #[serde(
        default = "default_rotate_always_on",
        deserialize_with = "deserialize_rotate_always_on"
    )]
    pub rotate_on_usage_limit: bool,
    #[serde(default)]
    pub rotation_strategy: RotationStrategy,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_coordinator: Option<AccountModelRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker: Option<AccountModelRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review: Option<AccountModelRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fast_helper: Option<AccountModelRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub design: Option<AccountModelRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<AccountModelRef>,
    /// Home repo curation is opt-in. An empty pool always runs the local rules.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub curator: Option<AccountModelRef>,
    /// Further members after the existing single-model assignment, in selection order.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub role_alternates: BTreeMap<String, Vec<AccountModelRef>>,
    #[serde(default)]
    pub fallback: FallbackConfig,
}

impl OrchestrationConfig {
    /// Roles a local or paired session can request by name.
    pub const ROLES: [(&'static str, &'static str); 6] = [
        ("defaultCoordinator", "Coordinator"),
        ("worker", "Worker"),
        ("review", "Review"),
        ("fastHelper", "Fast helper"),
        ("design", "Design"),
        ("image", "Image generation"),
    ];

    /// The curator is only available to the home repo's tool-free helper.
    pub fn settings_roles() -> impl Iterator<Item = (&'static str, &'static str)> {
        Self::ROLES
            .into_iter()
            .chain([("curator", "Home repo curator")])
    }

    /// The first member retains the original single-model wire format.
    pub fn role_models(&self, role: &str) -> impl Iterator<Item = &AccountModelRef> {
        let primary = match role {
            "worker" => &self.worker,
            "review" => &self.review,
            "fastHelper" => &self.fast_helper,
            "design" => &self.design,
            "image" => &self.image,
            "curator" => &self.curator,
            _ => &self.default_coordinator,
        };
        primary
            .iter()
            .chain(self.role_alternates.get(role).into_iter().flatten())
    }
}

impl Default for OrchestrationConfig {
    fn default() -> Self {
        Self {
            rotate_on_usage_limit: true,
            rotation_strategy: RotationStrategy::Quota,
            default_coordinator: None,
            worker: None,
            review: None,
            fast_helper: None,
            design: None,
            image: None,
            curator: None,
            role_alternates: BTreeMap::new(),
            fallback: FallbackConfig::default(),
        }
    }
}

/// Passive host CLI probe row returned by `accounts:probe-host` (wizard-only; never auto-registers).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostCliProbeItem {
    pub backend: BackendId,
    pub installed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    pub has_existing_host_login: bool,
}

/// Response payload for `accounts:list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountsListResponse {
    pub accounts: Vec<RegisteredAccount>,
    pub revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub core_instance_id: Option<String>,
}

/// Response payload for `accounts:probe-host`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeHostResponse {
    pub clis: Vec<HostCliProbeItem>,
    pub omp_installed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub omp_version: Option<String>,
}

/// Onboarding mode for `accounts:add-cli-start`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CliAddMode {
    FreshLogin,
    ImportHost,
}

/// Request payload for `accounts:add-cli-start`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddCliStartRequest {
    pub backend: BackendId,
    pub label: String,
    pub mode: CliAddMode,
}

/// Response payload for `accounts:add-cli-start`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddCliStartResponse {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub login_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<RegisteredAccount>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_url: Option<String>,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl AddCliStartResponse {
    /// The answer of the sign-in `login_id` that failed with `error`.
    pub fn failed(login_id: Option<String>, error: impl Into<String>) -> Self {
        Self {
            login_id,
            account: None,
            auth_url: None,
            status: "error".to_owned(),
            error: Some(error.into()),
        }
    }
}

/// Request payload for `accounts:cli-login-status` (local-desktop-only).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CliLoginStatusRequest {
    pub login_id: String,
}

/// Response payload for `accounts:cli-login-status` (local-desktop-only; never broadcast to web).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CliLoginStatusResponse {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_code: Option<String>,
    pub login_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_url: Option<String>,
    /// `"pending" | "completed" | "error" | "not_found"`
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Request payload for `accounts:add-cli-cancel`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddCliCancelRequest {
    pub login_id: String,
}

/// Response payload for `accounts:add-cli-cancel`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddCliCancelResponse {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl AddCliCancelResponse {
    /// The answer of a cancel that did not finish, for `error`.
    pub fn refused(error: impl Into<String>) -> Self {
        Self {
            ok: false,
            error: Some(error.into()),
        }
    }
}

/// Request payload for `accounts:add-api`.
#[derive(Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddApiRequest {
    pub backend: BackendId,
    pub label: String,
    #[serde(default)]
    pub api_key: String,
    #[serde(default)]
    pub custom_base_url: Option<String>,
}

impl fmt::Debug for AddApiRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AddApiRequest")
            .field("backend", &self.backend)
            .field("label", &self.label)
            .field("api_key", &"[REDACTED]")
            .field(
                "custom_base_url",
                &self.custom_base_url.as_ref().map(|_| "[REDACTED_URL]"),
            )
            .finish()
    }
}

/// Onboarding mode for `accounts:add-omp`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OmpAddMode {
    Isolated,
    ExistingHost,
}

/// Request payload for `accounts:add-omp`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddOmpRequest {
    pub label: String,
    pub mode: OmpAddMode,
}

/// Request payload for `accounts:update`.
#[derive(Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateAccountRequest {
    pub id: String,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub custom_base_url: Option<Option<String>>,
}

impl fmt::Debug for UpdateAccountRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UpdateAccountRequest")
            .field("id", &self.id)
            .field("label", &self.label)
            .field("enabled", &self.enabled)
            .field(
                "custom_base_url",
                &self
                    .custom_base_url
                    .as_ref()
                    .map(|inner| inner.as_ref().map(|_| "[REDACTED_URL]")),
            )
            .finish()
    }
}

fn deserialize_double_option<'de, D>(deserializer: D) -> Result<Option<Option<String>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(Some(Option::<String>::deserialize(deserializer)?))
}

/// Request payload for `accounts:verify` and `accounts:remove`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountIdRequest {
    pub id: String,
}

/// Shared response payload for `accounts:add-api`, `accounts:add-omp`, `accounts:update`, `accounts:verify`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountMutationResponse {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<RegisteredAccount>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl AccountMutationResponse {
    /// The answer of a change that was not made, for `error`.
    pub fn refused(error: impl Into<String>) -> Self {
        Self {
            ok: false,
            account: None,
            error: Some(error.into()),
        }
    }
}

/// Response payload for `accounts:remove`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoveAccountResponse {
    pub ok: bool,
    pub cleared_roles: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl RemoveAccountResponse {
    /// The answer of a removal that was not made, for `error`.
    pub fn refused(error: impl Into<String>) -> Self {
        Self {
            ok: false,
            cleared_roles: Vec::new(),
            error: Some(error.into()),
        }
    }
}

/// Response payload for `orchestration:get`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrchestrationGetResponse {
    pub config: OrchestrationConfig,
    pub revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub core_instance_id: Option<String>,
}

/// Request payload for `orchestration:update`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OrchestrationUpdateRequest {
    pub config: OrchestrationConfig,
}

/// Response payload for `orchestration:update`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrchestrationUpdateResponse {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config: Option<OrchestrationConfig>,
    pub revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub core_instance_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Request payload for `tabs:set-selection`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetTabSelectionRequest {
    pub tab_id: String,
    pub account_id: String,
    pub model_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sub_provider: Option<String>,
}

/// Response payload for `tabs:set-selection`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetTabSelectionResponse {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Resolved isolation and connection parameters for launching a session on a registered account.
#[derive(Clone, PartialEq, Eq)]
pub struct ResolvedAccountSession {
    pub account_id: String,
    pub backend: BackendId,
    pub isolated_env: BTreeMap<String, String>,
    pub custom_base_url: Option<String>,
}

impl fmt::Debug for ResolvedAccountSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let env_keys: Vec<&str> = self.isolated_env.keys().map(String::as_str).collect();
        f.debug_struct("ResolvedAccountSession")
            .field("account_id", &self.account_id)
            .field("backend", &self.backend)
            .field("isolated_env_keys", &env_keys)
            .field(
                "custom_base_url",
                &self.custom_base_url.as_ref().map(|_| "[REDACTED_URL]"),
            )
            .finish()
    }
}
