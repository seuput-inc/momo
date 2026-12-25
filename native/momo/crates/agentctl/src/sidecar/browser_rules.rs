//! Settings › Agent behavior › Default browser for a chat on a backend other than omp (Antigravity, Claude Code,
//! Codex CLI, a direct API). omp's chats get it from main (`MOMO_BROWSER` at spawn, `default_browser_set` on change)
//! and the gui-bridge's `<browser>` section (`resources/gui-bridge/modes/default-browser-core.ts`); another backend's
//! lane has no bridge, so it reads the same pref from Momo's `prefs.json` at every turn, resolves it as
//! `src/shared/default-browser.ts`'s `resolveAgentBrowser` does, and hands the section to the backend's instruction
//! channel with the bot and worker sections (`agent_lane.rs` `standing_instructions`).
//!
//! What each choice gives such a chat:
//! - ego-browser (picked, or Automatic with it installed): ego's CLI named by its absolute path, so a provider CLI
//!   whose PATH lacks `~/.local/bin` still finds it; every one of these backends has a shell tool to run it.
//! - the built-in browser: omp's `browser` tool exists only in omp, so the chat is told so and what the person can do,
//!   instead of claiming that no browser is configured.
//! - a named Chromium browser: none, in the bridge's words.
//!
//! The words are `resources/gui-bridge/modes/default-browser-section.json`, which the bridge renders too.

use std::path::Path;

use serde::Deserialize;
use serde_json::{Value, json};

const SECTION_JSON: &str =
    include_str!("../../../../../../resources/gui-bridge/modes/default-browser-section.json");

/// `prefs.json` key (`src/shared/default-browser.ts` `DEFAULT_BROWSER_PREF`).
pub(super) const DEFAULT_BROWSER_PREF: &str = "defaultBrowser";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Section {
    ego_other_backend: String,
    unavailable: String,
    builtin_other_backend: String,
    chromium_names: std::collections::BTreeMap<String, String>,
}

fn words() -> &'static Section {
    static SECTION: std::sync::OnceLock<Section> = std::sync::OnceLock::new();
    SECTION
        .get_or_init(|| serde_json::from_str(SECTION_JSON).expect("default-browser-section.json"))
}

/// What the pref resolves to on this computer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum AgentBrowser {
    Ego(String),
    Builtin,
    Unavailable(String),
}

impl AgentBrowser {
    /// `AgentBrowser` of `default-browser-contracts.ts`, the only shape `default_browser_set` takes.
    fn wire(&self) -> Value {
        match self {
            Self::Ego(_) => json!({"kind": "ego"}),
            Self::Builtin => json!({"kind": "builtin"}),
            Self::Unavailable(name) => json!({"kind": "unavailable", "name": name}),
        }
    }
}

/// `resolveAgentBrowser` over a stored pref: a missing or unknown value reads as Automatic; an explicit Chromium
/// browser never falls back; ego-browser without it installed is the built-in browser.
pub(super) fn resolve(pref: Option<&Value>, ego: Option<&Path>) -> AgentBrowser {
    let pref = pref.and_then(Value::as_str).unwrap_or("auto");
    if let Some(name) = pref
        .strip_prefix("chromium:")
        .and_then(|id| words().chromium_names.get(id))
    {
        return AgentBrowser::Unavailable(name.clone());
    }
    match (pref, ego) {
        ("builtin", _) | (_, None) => AgentBrowser::Builtin,
        (_, Some(bin)) => AgentBrowser::Ego(bin.to_string_lossy().into_owned()),
    }
}

/// How the section names ego's CLI: its path, quoted when it holds a space.
fn command(bin: &str) -> String {
    if bin.contains(char::is_whitespace) {
        format!("\"{bin}\"")
    } else {
        bin.to_owned()
    }
}

/// The `<browser>` section for a chat on another backend.
pub(super) fn section(browser: &AgentBrowser) -> String {
    let words = words();
    match browser {
        AgentBrowser::Ego(bin) => words.ego_other_backend.replace("{ego}", &command(bin)),
        AgentBrowser::Builtin => words.builtin_other_backend.clone(),
        AgentBrowser::Unavailable(name) => words.unavailable.replace("{name}", name),
    }
}

/// The same selection for the stock bridge and the PATH of an omp spawn.
pub fn launch_browser(pref: Option<&Value>) -> (String, Vec<String>) {
    let ego = crate::browsers::ego_installed_now(momo_base::private_profile::os_home());
    let folders = ego
        .as_deref()
        .and_then(Path::parent)
        .map(|path| path.to_string_lossy().into_owned())
        .into_iter()
        .collect();
    let browser = match resolve(pref, ego.as_deref()) {
        AgentBrowser::Builtin => "builtin".to_owned(),
        AgentBrowser::Ego(_) => "ego".to_owned(),
        AgentBrowser::Unavailable(name) => format!("unavailable:{name}"),
    };
    (browser, folders)
}

/// The pref met with this computer, as the bridge's `default_browser_set` takes it (`launch_browser` writes the same
/// choice as the spawn's env text).
pub fn agent_browser(pref: Option<&Value>) -> Value {
    let ego = crate::browsers::ego_installed_now(momo_base::private_profile::os_home());
    resolve(pref, ego.as_deref()).wire()
}

/// This turn's section: the pref in `prefs_file` (Automatic when unset) met with ego-browser as this computer has it
/// now.
pub(super) fn current_section(prefs_file: &Path) -> String {
    let pref = prefs_file
        .to_str()
        .and_then(|file| crate::prefs::get(file, DEFAULT_BROWSER_PREF).ok().flatten());
    // Only a choice that could be ego-browser looks for it.
    let ego = match resolve(pref.as_ref(), Some(Path::new("ego-browser"))) {
        AgentBrowser::Ego(_) => {
            crate::browsers::ego_installed_now(momo_base::private_profile::os_home())
        }
        _ => None,
    };
    section(&resolve(pref.as_ref(), ego.as_deref()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const EGO: &str = "/Users/me/.local/bin/ego-browser";

    #[test]
    fn automatic_and_ego_point_at_ego_browser_by_its_path_when_it_is_installed() {
        for pref in [
            None,
            Some(json!("auto")),
            Some(json!("ego")),
            Some(json!("later")),
        ] {
            let browser = resolve(pref.as_ref(), Some(Path::new(EGO)));
            assert_eq!(browser, AgentBrowser::Ego(EGO.into()), "{pref:?}");
            let text = section(&browser);
            assert!(text.starts_with("<browser>") && text.ends_with("</browser>"));
            assert!(text.contains(&format!("`{EGO} skill`")), "{text}");
            assert!(text.contains(&format!("`{EGO} nodejs`")), "{text}");
            assert!(!text.contains("{ego}"));
        }
    }

    #[test]
    fn without_ego_browser_or_with_the_builtin_picked_the_chat_learns_only_omp_has_it() {
        assert_eq!(resolve(Some(&json!("ego")), None), AgentBrowser::Builtin);
        assert_eq!(resolve(None, None), AgentBrowser::Builtin);
        assert_eq!(
            resolve(Some(&json!("builtin")), Some(Path::new(EGO))),
            AgentBrowser::Builtin
        );
        let text = section(&AgentBrowser::Builtin);
        assert!(text.contains("which this chat doesn't have"), "{text}");
        assert!(text.contains("ego-browser"), "{text}");
    }

    #[test]
    fn a_named_chromium_browser_is_never_driven_and_never_falls_back() {
        let browser = resolve(Some(&json!("chromium:brave")), Some(Path::new(EGO)));
        assert_eq!(browser, AgentBrowser::Unavailable("Brave".into()));
        assert_eq!(
            section(&browser),
            "<browser>omp cannot verify a relay for the selected Brave profile. Do not use another browser or discover a relay. Tell the user to choose another default browser in Settings, or start a chat in the omp side panel of a supported browser.</browser>"
        );
        // An id this version does not know reads as Automatic, as the renderer's parser does.
        assert_eq!(
            resolve(Some(&json!("chromium:opera")), None),
            AgentBrowser::Builtin
        );
    }

    #[test]
    fn the_bridge_gets_each_choice_as_an_object() {
        for (pref, wire) in [
            ("ego", json!({"kind":"ego"})),
            ("auto", json!({"kind":"ego"})),
            ("builtin", json!({"kind":"builtin"})),
            (
                "chromium:brave",
                json!({"kind":"unavailable","name":"Brave"}),
            ),
        ] {
            assert_eq!(
                resolve(Some(&json!(pref)), Some(Path::new(EGO))).wire(),
                wire,
                "{pref}"
            );
        }
        assert_eq!(
            agent_browser(Some(&json!("chromium:edge"))),
            json!({"kind":"unavailable","name":"Microsoft Edge"})
        );
    }

    #[test]
    fn a_path_with_a_space_is_quoted() {
        let text = section(&AgentBrowser::Ego(
            "/Users/A B/.local/bin/ego-browser".into(),
        ));
        assert!(
            text.contains("`\"/Users/A B/.local/bin/ego-browser\" skill`"),
            "{text}"
        );
    }

    #[test]
    fn the_pref_is_read_from_prefs_json_at_each_call() {
        let dir = crate::fs::disk::make_temp_dir("momo-browser-rules-").unwrap();
        let file = dir.join("prefs.json");
        std::fs::write(&file, r#"{"defaultBrowser":"chromium:edge"}"#).unwrap();
        assert!(current_section(&file).contains("Microsoft Edge"));
        crate::prefs::set(
            file.to_str().unwrap(),
            DEFAULT_BROWSER_PREF,
            json!("builtin"),
        )
        .unwrap();
        assert!(current_section(&file).contains("which this chat doesn't have"));
        let _ = std::fs::remove_dir_all(dir);
    }
}
