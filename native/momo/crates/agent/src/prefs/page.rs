//! A page's preference edits. The page and bridge still read these settings in TypeScript.
//! `prefs-store.test.ts` exercises their contracts against the real IPC writer.

use serde_json::{Value, json};
use url::Url;

use crate::accounts::RotationStrategy;
use crate::agent::backends::direct_api::{SUMMARY_PREF, summary_selector};
use crate::fs::order::js_trim;
use crate::server::Fault;

const ADDRESS_MAX: usize = 2048;

pub(super) fn invalid(message: &'static str) -> Fault {
    Fault::new("invalid_preference_key", message).marked()
}

fn preview_url(text: &str) -> Option<Url> {
    Url::parse(text).ok().filter(|url| {
        matches!(url.scheme(), "http" | "https")
            && url.username().is_empty()
            && url.password().is_none()
    })
}

fn home(value: &Value) -> bool {
    value.as_str().is_some_and(|text| {
        text.is_empty()
            || (text.encode_utf16().count() <= ADDRESS_MAX
                && preview_url(text).is_some_and(|url| url.as_str() == text))
    })
}

// As in preview-search.ts, substituting words must leave the destination unchanged.
fn search(value: &Value) -> bool {
    match value["engine"].as_str() {
        Some("google" | "bing" | "duckduckgo") => value.get("template").is_none(),
        Some("custom") => value["template"].as_str().is_some_and(|template| {
            if template != js_trim(template)
                || template.encode_utf16().count() > ADDRESS_MAX
                || template.bytes().any(|c| c.is_ascii_control())
                || template.matches("%s").count() != 1
            {
                return false;
            }
            let probe = |words| preview_url(&template.replace("%s", words));
            matches!((probe("a"), probe("b%2Fc")), (Some(a), Some(b)) if a.origin() == b.origin())
        }),
        _ => false,
    }
}

fn user_profile(value: &Value) -> bool {
    value["name"].as_str().is_some_and(|name| {
        js_trim(name).encode_utf16().count() <= 64 && !name.chars().any(char::is_control)
    }) && (value.get("experience") == Some(&Value::Null)
        || matches!(
            value["experience"].as_str(),
            Some("beginner" | "vibe-coder" | "junior" | "expert")
        ))
}

pub(super) fn check(key: &str, value: Option<&Value>) -> Result<(), Fault> {
    let text = value.and_then(Value::as_str);
    let boolean = value.is_some_and(Value::is_boolean);
    let error = match key {
        "sidebar" => "The sidebar prefs change through prefs.updateSidebar",
        "replyLanguage"
            if !matches!(
                text,
                Some(
                    "auto"
                        | "off"
                        | "Korean"
                        | "English"
                        | "Japanese"
                        | "Chinese (Simplified)"
                        | "Chinese (Traditional)"
                        | "Spanish"
                        | "French"
                        | "German"
                        | "Portuguese"
                        | "Vietnamese"
                )
            ) =>
        {
            "Invalid reply language"
        }
        "defaultBrowser"
            if !matches!(
                text,
                Some(
                    "auto"
                        | "ego"
                        | "builtin"
                        | "chromium:chrome"
                        | "chromium:edge"
                        | "chromium:brave"
                        | "chromium:arc"
                        | "chromium:chromium"
                )
            ) =>
        {
            "Invalid default browser"
        }
        "computerUse" if !matches!(text, Some("agent-desktop" | "builtin")) => {
            "Invalid computer use engine"
        }
        "previewHomePage" if !value.is_none_or(home) => "Invalid Preview home page",
        "previewSearch" if !value.is_none_or(search) => "Invalid Preview search engine",
        "userProfile" if !value.is_some_and(user_profile) => "Invalid profile",
        "nextPromptSuggestions" | "nextPromptInline" if !boolean => {
            "Invalid prompt suggestion preference"
        }
        "autoTitle" | "autoTitleEvolve" if !boolean => "Invalid automatic title preference",
        "judgeAssist" if !boolean => "Invalid judge assist preference",
        SUMMARY_PREF
            if value.is_some()
                && !text.is_some_and(|s| s.is_empty() || summary_selector(s).is_some()) =>
        {
            "Invalid Direct API summary model"
        }
        "delegationMode"
            if !matches!(
                text,
                Some("default" | "solo" | "assisted" | "collaborative" | "swarm")
            ) =>
        {
            "Invalid delegation strength"
        }
        "accountRotation" if value.and_then(RotationStrategy::from_mode).is_none() => {
            "Invalid account rotation"
        }
        "creditSpend" if !boolean => "Invalid credit use preference",
        _ => return Ok(()),
    };
    Err(invalid(error))
}

/// The stored form of a written value: a legacy `accountRotation` `"even"` (an older page, or an undo that restores a
/// value stored before the rename) is stored as `"drain"`, the mode it always read as.
pub(super) fn normalize(key: &str, value: &mut Option<Value>) {
    if key == "accountRotation"
        && let Some(mode) = value.as_ref().and_then(RotationStrategy::from_written)
    {
        *value = Some(json!(mode.as_str()));
    }
}

/// A missing value clears the key. JSON null and a missing value are distinct.
/// Keep read/compare/write under the store lock and notify the hub only for a change.
pub(super) fn store(file: &str, key: &str, value: Option<Value>) -> Result<(), Fault> {
    let prefs = super::prefs(file)?;
    let mut state = prefs.current()?;
    let current = super::read_key(&state.store, key)?;
    if current == value {
        return Ok(());
    }
    if let Some(value) = value {
        if key == super::terminal_commands::KEY {
            super::terminal_commands::check(&value)?;
        }
        super::write_key(&mut state.store, key, value)?;
    } else {
        super::remove_key(&mut state.store, key)?;
    }
    prefs.changed(state);
    super::notify_change(file, key);
    Ok(())
}

/// `unpackBinRefs` followed by Node's Buffer.toJSON. Only a frame with a binary tail has references.
pub(super) fn buffers(value: &mut Value, bin: &[u8]) {
    match value {
        Value::Array(items) => items.iter_mut().for_each(|item| buffers(item, bin)),
        Value::Object(map) => {
            if map.len() == 1
                && let Some([start, len]) = map
                    .get("$binRef")
                    .and_then(Value::as_array)
                    .map(Vec::as_slice)
                && let (Some(start), Some(len)) = (start.as_u64(), len.as_u64())
                && let Some(bytes) = bin
                    .get(start as usize..)
                    .and_then(|tail| tail.get(..len as usize))
            {
                *value = json!({"type":"Buffer","data":bytes});
            } else {
                map.values_mut().for_each(|item| buffers(item, bin));
            }
        }
        _ => {}
    }
}
