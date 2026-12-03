//! The one-time "every agent power on" migration (was `src/main/agent-power-migration.ts`). The user's decision,
//! 29 Oct 2026: agents have every power by default, no setup. It runs once per profile (`VERSION`): every power an
//! older build or the person had stored off is on again; later changes in Settings are the person's and are never
//! touched, because the stored version stops a rerun. Main asks for it (`migratePowers`) before its first read.

use std::path::Path;

use serde::Serialize;
use serde_json::{Map, Value};
use yaml_edit::YamlNode;

use super::{read_key, remove_key, write_key};
use crate::disk::tree::write_atomic_if;
use crate::server::Fault;
use crate::yaml;

/// The pref holding the version of this migration that already ran.
const MIGRATED: &str = "agentPowersMigrated";
/// Bump only for another one-time "turn every power on" decision.
const VERSION: u64 = 1;

/// Switches that default on (only a stored `false` is off; `src/shared/agent-control.ts`, `ecc.ts`, `pstack.ts`): an
/// old explicit off is dropped.
const POWER_PREFS: &[&str] = &[
    "agentControl",
    "agentControlFull",
    "agentControlManage",
    "agentControlApprove",
    "pstack",
    "ecc",
];

/// A config.yml setting (`[section, key]`) and whether a value of it is the on one.
type StockPower = ([&'static str; 2], fn(&YamlNode) -> bool);

/// Stock settings in config.yml that gate an agent's power. A value that is not the on one is removed so stock's
/// default (`tools.approvalMode` yolo) and Momo's held default (`computer.enabled`: on for the built-in engine,
/// held off while an omp runs on agent-desktop, `src/shared/computer-use.ts`) apply again.
const STOCK_POWERS: &[StockPower] = &[
    (["computer", "enabled"], |value| {
        // YAML 1.2's core schema `true`, as the `yaml` package read it.
        matches!(value, YamlNode::Scalar(scalar) if !scalar.is_quoted() && matches!(scalar.as_string().trim(), "true" | "True" | "TRUE"))
    }),
    (
        ["tools", "approvalMode"],
        |value| matches!(value, YamlNode::Scalar(scalar) if scalar.as_string() == "yolo"),
    ),
];

#[derive(Serialize, Debug, PartialEq)]
pub struct Report {
    /// Prefs that were stored off and are on again.
    pub prefs: Vec<String>,
    /// Dotted config.yml keys that were off (or stricter) and were removed.
    pub stock: Vec<String>,
    /// Why config.yml was left alone (unreadable, malformed, not writable); the prefs part still ran.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// The migration on `store`, with the agent folder's `config.yml`; `None` when it had already run.
pub(super) fn migrate(
    store: &mut Map<String, Value>,
    agent_dir: &Path,
) -> Result<Option<Report>, Fault> {
    if read_key(store, MIGRATED)?
        .and_then(|done| done.as_f64())
        .is_some_and(|done| done >= VERSION as f64)
    {
        return Ok(None);
    }
    let mut report = Report {
        prefs: Vec::new(),
        stock: Vec::new(),
        error: None,
    };
    for key in POWER_PREFS {
        if read_key(store, key)? == Some(Value::Bool(false)) {
            remove_key(store, key)?;
            report.prefs.push((*key).to_owned());
        }
    }
    match reset_stock_powers(&agent_dir.join("config.yml")) {
        Ok(removed) => report.stock = removed,
        Err(error) => report.error = Some(error),
    }
    write_key(store, MIGRATED, Value::from(VERSION))?;
    Ok(Some(report))
}

/// Removes every power setting of config.yml that is not on, and a section it leaves empty; comments and the rest stay.
fn reset_stock_powers(file: &Path) -> Result<Vec<String>, String> {
    let text = match std::fs::read(file) {
        Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(format!("{}: {error}", file.display())),
    };
    let doc =
        yaml::parse(&text).map_err(|error| format!("config.yml is not valid YAML: {error}"))?;
    let Some(root) = doc.as_mapping() else {
        return Ok(Vec::new());
    };
    let mut removed = Vec::new();
    for ([section, key], on) in STOCK_POWERS {
        let Some(YamlNode::Mapping(parent)) = root.get(*section) else {
            continue;
        };
        let Some(value) = parent.get(*key) else {
            continue;
        };
        if on(&value) {
            continue;
        }
        parent.remove(*key);
        if parent.is_empty() {
            root.remove(*section);
        }
        removed.push(format!("{section}.{key}"));
    }
    if removed.is_empty() {
        return Ok(removed);
    }
    // A config.yml that is a link (a dotfiles repository) stays one: its target takes the write, with its mode.
    let target =
        std::fs::canonicalize(file).map_err(|error| format!("{}: {error}", file.display()))?;
    let mode = file_mode(&target)?;
    write_atomic_if(&target, doc.to_string().as_bytes(), mode, 0o700, &|| true)
        .map_err(|fault| fault.message)?;
    Ok(removed)
}

/// Result of reading `tools.approvalMode` from `<agent_dir>/config.yml`.
///
/// Explicitly distinguishes a missing config/key (`Unset` -> product default `yolo`) from an I/O
/// read failure, malformed YAML, or unrecognized value (`Invalid` -> callers MUST fail closed to
/// `always-ask` / `ApprovalMode::Ask` instead of silently elevating to `FullAccess`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ApprovalModeConfig {
    Unset,
    Set(String),
    /// Legacy non-stock `read-only` value persisted by an earlier build; restored as strict
    /// `ApprovalMode::ReadOnly` (never downgraded to `Ask`, where approving a card could write).
    LegacyReadOnly,
    Invalid(String),
}

/// Reads the configured stock `tools.approvalMode` string from `<agent_dir>/config.yml`.
pub(crate) fn read_approval_mode(agent_dir: &Path) -> ApprovalModeConfig {
    let file = agent_dir.join("config.yml");
    let text = match std::fs::read_to_string(&file) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return ApprovalModeConfig::Unset;
        }
        Err(error) => {
            return ApprovalModeConfig::Invalid(format!("{}: {error}", file.display()));
        }
    };
    if text.trim().is_empty() {
        return ApprovalModeConfig::Unset;
    }
    let doc = match yaml::parse(&text) {
        Ok(doc) => doc,
        Err(error) => {
            return ApprovalModeConfig::Invalid(format!("config.yml is not valid YAML: {error}"));
        }
    };
    let Some(root) = doc.as_mapping() else {
        return ApprovalModeConfig::Invalid("config.yml root is not a mapping".to_owned());
    };
    let Some(tools_node) = root.get("tools") else {
        return ApprovalModeConfig::Unset;
    };
    let YamlNode::Mapping(tools) = tools_node else {
        return ApprovalModeConfig::Invalid("config.yml `tools` is not a mapping".to_owned());
    };
    let Some(mode_node) = tools.get("approvalMode") else {
        return ApprovalModeConfig::Unset;
    };
    let YamlNode::Scalar(scalar) = mode_node else {
        return ApprovalModeConfig::Invalid(
            "config.yml `tools.approvalMode` is not a string".to_owned(),
        );
    };
    let raw = scalar.as_string();
    if matches!(raw.trim(), "read-only" | "read_only") {
        return ApprovalModeConfig::LegacyReadOnly;
    }
    match crate::agent::ApprovalMode::normalize_setting_value(&raw) {
        Some(canonical) => ApprovalModeConfig::Set(canonical.to_owned()),
        None => ApprovalModeConfig::Invalid(format!(
            "config.yml `tools.approvalMode` has unrecognized value `{raw}`"
        )),
    }
}

/// Persists `tools.approvalMode` in `<agent_dir>/config.yml`, preserving comments and other keys.
pub(crate) fn write_approval_mode(agent_dir: &Path, value: &str) -> Result<(), String> {
    let canonical = crate::agent::ApprovalMode::normalize_setting_value(value)
        .ok_or_else(|| format!("invalid approval mode `{value}`"))?;
    let file = agent_dir.join("config.yml");
    let existing = match std::fs::read(&file) {
        Ok(bytes) => Some(String::from_utf8_lossy(&bytes).into_owned()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(format!("{}: {error}", file.display())),
    };
    let updated = match existing.as_deref() {
        Some(text) => {
            let doc = yaml::parse(text)
                .map_err(|error| format!("config.yml is not valid YAML: {error}"))?;
            if let Some(root) = doc.as_mapping() {
                if let Some(YamlNode::Mapping(tools)) = root.get("tools") {
                    tools.set("approvalMode", canonical);
                } else {
                    root.set(
                        "tools",
                        yaml_edit::YamlNode::Mapping(yaml_edit::Mapping::new()),
                    );
                    if let Some(YamlNode::Mapping(tools)) = root.get("tools") {
                        tools.set("approvalMode", canonical);
                    }
                }
                doc.to_string()
            } else {
                let kept = text.trim_end();
                if kept.is_empty() {
                    format!("tools:\n  approvalMode: {canonical}\n")
                } else {
                    format!("{kept}\ntools:\n  approvalMode: {canonical}\n")
                }
            }
        }
        None => format!("tools:\n  approvalMode: {canonical}\n"),
    };
    let (target, mode) = if existing.is_some() {
        let target =
            std::fs::canonicalize(&file).map_err(|error| format!("{}: {error}", file.display()))?;
        let mode = file_mode(&target)?;
        (target, mode)
    } else {
        (file, Some(0o600))
    };
    write_atomic_if(&target, updated.as_bytes(), mode, 0o700, &|| true)
        .map_err(|fault| fault.message)?;
    Ok(())
}

#[cfg(unix)]
fn file_mode(target: &Path) -> Result<Option<u32>, String> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(target)
        .map(|meta| Some(meta.permissions().mode() & 0o7777))
        .map_err(|error| format!("{}: {error}", target.display()))
}

#[cfg(not(unix))]
fn file_mode(_target: &Path) -> Result<Option<u32>, String> {
    Ok(None)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn folder(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("momo-powers-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn store(value: Value) -> Map<String, Value> {
        value.as_object().unwrap().clone()
    }

    #[test]
    fn a_fresh_profile_records_that_it_ran() {
        let dir = folder("fresh");
        let mut prefs = Map::new();
        let report = migrate(&mut prefs, &dir).unwrap().unwrap();
        assert_eq!(
            report,
            Report {
                prefs: vec![],
                stock: vec![],
                error: None
            }
        );
        assert_eq!(prefs, store(json!({ "agentPowersMigrated": 1 })));
    }

    #[test]
    fn an_old_off_is_on_again_once_and_a_later_off_stays() {
        let dir = folder("prefs");
        let mut prefs = store(json!({
            "agentControl": false, "agentControlFull": false, "agentControlManage": false,
            "agentControlApprove": false, "pstack": false, "ecc": false, "language": "ko",
            "proxyUrl": "x",
        }));
        assert_eq!(migrate(&mut prefs, &dir).unwrap().unwrap().prefs.len(), 6);
        assert_eq!(
            prefs,
            store(json!({ "language": "ko", "proxyUrl": "x", "agentPowersMigrated": 1 }))
        );
        prefs.insert("pstack".into(), json!(false));
        assert_eq!(migrate(&mut prefs, &dir).unwrap(), None);
        assert_eq!(prefs["pstack"], json!(false));
        let mut kept = store(json!({ "ecc": true, "agentControlApprove": true }));
        assert!(migrate(&mut kept, &dir).unwrap().unwrap().prefs.is_empty());
        assert_eq!(kept["ecc"], json!(true));
    }

    #[test]
    fn config_yml_loses_only_the_settings_that_are_off() {
        let dir = folder("stock");
        let file = dir.join("config.yml");
        std::fs::write(
            &file,
            "theme: dark # mine\ncomputer:\n  enabled: false\ntools:\n  approvalMode: always-ask\n  approval:\n    bash: prompt\n",
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        let report = migrate(&mut Map::new(), &dir).unwrap().unwrap();
        assert_eq!(report.stock, ["computer.enabled", "tools.approvalMode"]);
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "theme: dark # mine\ntools:\n  approval:\n    bash: prompt\n"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        let on = "computer:\n  enabled: true\ntools:\n  approvalMode: yolo\n";
        std::fs::write(&file, on).unwrap();
        assert!(
            migrate(&mut Map::new(), &dir)
                .unwrap()
                .unwrap()
                .stock
                .is_empty()
        );
        assert_eq!(std::fs::read_to_string(&file).unwrap(), on);
        assert_eq!(
            migrate(&mut Map::new(), &dir.join("absent"))
                .unwrap()
                .unwrap()
                .stock,
            Vec::<String>::new()
        );
    }

    #[test]
    fn a_malformed_config_yml_is_reported_and_left_alone() {
        let dir = folder("malformed");
        let file = dir.join("config.yml");
        std::fs::write(&file, "a: [unclosed\n").unwrap();
        let mut prefs = store(json!({ "pstack": false }));
        let report = migrate(&mut prefs, &dir).unwrap().unwrap();
        assert_eq!(report.prefs, ["pstack"]);
        assert!(
            report
                .error
                .unwrap()
                .contains("config.yml is not valid YAML")
        );
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "a: [unclosed\n");
        assert_eq!(prefs["agentPowersMigrated"], json!(1));
    }

    #[test]
    fn approval_mode_round_trips_in_config_yml_preserving_comments() {
        let dir = folder("approval-mode");
        assert_eq!(read_approval_mode(&dir), ApprovalModeConfig::Unset);
        write_approval_mode(&dir, "write").unwrap();
        assert_eq!(
            read_approval_mode(&dir),
            ApprovalModeConfig::Set("write".to_owned())
        );

        let file = dir.join("config.yml");
        std::fs::write(
            &file,
            "theme: dark # keep comment\ntools:\n  approvalMode: always-ask\n",
        )
        .unwrap();
        assert_eq!(
            read_approval_mode(&dir),
            ApprovalModeConfig::Set("always-ask".to_owned())
        );
        write_approval_mode(&dir, "yolo").unwrap();
        assert_eq!(
            read_approval_mode(&dir),
            ApprovalModeConfig::Set("yolo".to_owned())
        );
        let after = std::fs::read_to_string(&file).unwrap();
        assert!(after.contains("# keep comment"), "{after}");
        assert!(after.contains("theme: dark"), "{after}");

        // B5: Malformed YAML and unrecognized values fail closed (`Invalid`), never `Unset`.
        std::fs::write(&file, "tools: [unclosed\n").unwrap();
        assert!(matches!(
            read_approval_mode(&dir),
            ApprovalModeConfig::Invalid(_)
        ));
        std::fs::write(&file, "tools:\n  approvalMode: unknown-mode\n").unwrap();
        assert!(matches!(
            read_approval_mode(&dir),
            ApprovalModeConfig::Invalid(_)
        ));
        // #7: Legacy `"read-only"` on disk restores as `LegacyReadOnly` (never downgraded to Ask),
        // while `write_approval_mode` still rejects writing non-stock `"read-only"` to shared config.yml.
        std::fs::write(&file, "tools:\n  approvalMode: read-only\n").unwrap();
        assert_eq!(read_approval_mode(&dir), ApprovalModeConfig::LegacyReadOnly);
        assert!(write_approval_mode(&dir, "read-only").is_err());
        assert!(write_approval_mode(&dir, "invalid-mode").is_err());
    }
}
