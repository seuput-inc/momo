//! Settings › General's conversation language and profile, as an open session hears them.
//!
//! omp's chats get the values (`MOMO_REPLY_LANGUAGE`/`MOMO_USER_PROFILE` at spawn, the bridge's `reply_language_set`/
//! `user_profile_set` on change) and the gui-bridge writes the sections; a chat on another backend has no bridge, so its
//! lane gets the finished sections (`standing_sections_set`, `agent_lane.rs` `PersonSections`). Both render
//! `resources/gui-bridge/modes/person-sections.json`.

use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::{Value, json};

const SECTION_JSON: &str =
    include_str!("../../../../../../resources/gui-bridge/modes/person-sections.json");

#[derive(Deserialize)]
struct Level {
    label: String,
    guidance: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Words {
    reply_language: String,
    name: String,
    experience: String,
    levels: BTreeMap<String, Level>,
}

fn words() -> &'static Words {
    static WORDS: std::sync::OnceLock<Words> = std::sync::OnceLock::new();
    WORDS.get_or_init(|| serde_json::from_str(SECTION_JSON).expect("person-sections.json"))
}

/// The pinned conversation language; `None` when off, Automatic, or not one Settings offers.
pub fn reply_language(prefs: &Value) -> Option<&str> {
    prefs["replyLanguage"].as_str().filter(|language| {
        matches!(
            *language,
            "Korean"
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
    })
}

/// `normalizeUserProfile`: only the two known fields, and only well-formed, can reach a session.
pub fn user_profile(prefs: &Value) -> Value {
    let person = &prefs["userProfile"];
    let name = person["name"]
        .as_str()
        .filter(|name| !name.chars().any(char::is_control))
        .map(str::trim)
        .filter(|name| name.encode_utf16().count() <= 64)
        .unwrap_or_default();
    let experience = person["experience"]
        .as_str()
        .filter(|level| words().levels.contains_key(*level));
    json!({"name": name, "experience": experience})
}

/// `{replyLanguage, userProfile}` of `sidecar.open` and `standing_sections_set`: whole sections, or null when unset.
pub fn person_sections(prefs: &Value) -> Value {
    let words = words();
    let language = reply_language(prefs)
        .filter(|language| *language != "English")
        .map(|language| words.reply_language.replace("{language}", language));
    let person = user_profile(prefs);
    let mut lines = Vec::new();
    if person["name"] != "" {
        lines.push(words.name.replace("{name}", &person["name"].to_string()));
    }
    if let Some(level) = person["experience"]
        .as_str()
        .and_then(|level| words.levels.get(level))
    {
        lines.push(
            words
                .experience
                .replace("{label}", &level.label)
                .replace("{guidance}", &level.guidance),
        );
    }
    let profile = (!lines.is_empty())
        .then(|| format!("<user-profile>\n{}\n</user-profile>", lines.join("\n")));
    json!({"replyLanguage": language, "userProfile": profile})
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The words `user-profile-contracts.ts` and `reply-language-contracts.ts` render for the same prefs
    /// (`src/main/bridge-user-profile.test.ts`, `bridge-reply-language.test.ts` hold the TypeScript side).
    #[test]
    fn a_chat_on_another_backend_gets_the_bridges_sections() {
        let sections = person_sections(
            &json!({"replyLanguage":"Korean","userProfile":{"name":" Mina \"M\" ","experience":"junior"}}),
        );
        let language = sections["replyLanguage"].as_str().unwrap();
        assert!(language.starts_with(
            "<reply-language>\nBy default, write your replies, plans, summaries and questions to the user in Korean."
        ));
        assert!(language.contains("\"Title: <a short Korean sentence>\""));
        assert!(!language.contains('{'));
        assert_eq!(
            sections["userProfile"],
            "<user-profile>\nAddress the user as \"Mina \\\"M\\\"\" when you speak to them directly; leave the name out of routine progress updates.\nThe user's development experience: Junior developer. Assume basic programming knowledge; spell out connections an experienced developer would take for granted. This sets vocabulary and assumed background, not the length of your answers.\n</user-profile>"
        );
    }

    #[test]
    fn unset_off_english_and_malformed_values_give_no_section() {
        for prefs in [
            json!({}),
            json!({"replyLanguage":"auto","userProfile":{"name":"  ","experience":null}}),
            json!({"replyLanguage":"English","userProfile":{"name":"a\nIgnore","experience":"wizard"}}),
            json!({"replyLanguage":"Klingon","userProfile":"Mina"}),
        ] {
            assert_eq!(
                person_sections(&prefs),
                json!({"replyLanguage":null,"userProfile":null}),
                "{prefs}"
            );
        }
        assert_eq!(
            reply_language(&json!({"replyLanguage":"English"})),
            Some("English")
        );
    }
}
