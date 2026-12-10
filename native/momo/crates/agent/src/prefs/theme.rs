//! The scheme the windows open in for the saved theme (was `src/main/window-chrome.ts`): main sets the shell's
//! `nativeTheme.themeSource` to it at start and on each theme change, so a window is created under the app's theme,
//! not the OS's.
//!
//! The themes are `THEME_SETS` of `src/shared/theme-names.ts`, which a test here reads so the two lists cannot part;
//! a retired id reads as its successor (`retired.rs`'s `LEGACY_THEMES`, held to `LEGACY_THEME_NAMES`).

use serde_json::Value;

use crate::server::Fault;

/// Every theme the app ships, with whether it is light (`THEME_SETS`, each set's light half then its dark half).
const THEMES: [(&str, bool); 10] = [
    ("light", true),
    ("dark", false),
    ("github-light", true),
    ("github-dark", false),
    ("solarized-light", true),
    ("solarized-dark", false),
    ("gruvbox-light", true),
    ("gruvbox-dark", false),
    ("hc-light", true),
    ("hc-dark", false),
];

fn light(theme: &str) -> Option<bool> {
    THEMES
        .iter()
        .find(|(id, _)| *id == theme)
        .map(|&(_, light)| light)
}

/// A stored theme value as a source (`migrateThemeName`, then `schemeOfTheme`): `system` as is, a theme (a retired
/// id through its successor) as its scheme, anything else `None`.
fn source_of(value: &Value) -> Option<&'static str> {
    let id = value.as_str()?;
    if id == "system" {
        return Some("system");
    }
    let id = super::retired::LEGACY_THEMES
        .get(id)
        .and_then(Value::as_str)
        .unwrap_or(id);
    light(id).map(|light| if light { "light" } else { "dark" })
}

/// `nativeTheme.themeSource` for prefs `themeName` and the legacy `theme` beside it (`dark` / `light` / `system`):
/// the first one usable decides; with neither the windows follow the OS.
pub fn source(theme_name: &Value, theme: &Value) -> &'static str {
    source_of(theme_name)
        .or_else(|| source_of(theme))
        .unwrap_or("system")
}

/// The source the theme stored in `file` gives.
pub fn stored(file: &str) -> Result<&'static str, Fault> {
    let theme_name = super::get(file, "themeName")?.unwrap_or(Value::Null);
    let theme = super::get(file, "theme")?.unwrap_or(Value::Null);
    Ok(source(&theme_name, &theme))
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn of(theme_name: Value, theme: Value) -> &'static str {
        source(&theme_name, &theme)
    }

    #[test]
    fn follows_the_saved_scheme_not_the_os() {
        assert_eq!(of(json!("dark"), Value::Null), "dark");
        assert_eq!(of(json!("light"), json!("dark")), "light");
        assert_eq!(of(json!("system"), json!("light")), "system");
    }

    #[test]
    fn takes_a_named_themes_scheme_from_the_theme_and_from_the_legacy_pref() {
        assert_eq!(of(json!("github-dark"), json!("dark")), "dark");
        assert_eq!(of(json!("gruvbox-light"), json!("light")), "light");
        assert_eq!(of(json!("hc-light"), Value::Null), "light");
        assert_eq!(of(json!("solarized-dark"), Value::Null), "dark");
        assert_eq!(of(Value::Null, json!("dark")), "dark");
    }

    #[test]
    fn reads_a_retired_id_as_its_successors_scheme() {
        assert_eq!(of(json!("paper"), Value::Null), "light");
        assert_eq!(of(json!("gruvbox"), Value::Null), "dark");
        assert_eq!(of(json!("matcha"), json!("dark")), "light");
        assert_eq!(of(json!("sepia"), json!("dark")), "light");
        assert_eq!(of(json!("nord"), Value::Null), "dark");
        assert_eq!(of(json!("tokyo-night"), json!("light")), "dark");
    }

    #[test]
    fn follows_the_os_when_nothing_usable_is_saved() {
        assert_eq!(of(Value::Null, Value::Null), "system");
        assert_eq!(of(json!(3), json!("Graphite")), "system");
        assert_eq!(of(json!("Porcelain"), Value::Null), "system");
    }

    /// The quoted strings between `start` and the next `end` line of the TypeScript list.
    fn quoted(source: &str, start: &str, end: &str) -> Vec<String> {
        let from = source.find(start).expect(start) + start.len();
        let block = &source[from..];
        let block = &block[..block.find(end).expect(end)];
        block
            .lines()
            .map(|line| line.split("//").next().unwrap_or_default())
            .flat_map(|line| {
                line.split('"')
                    .skip(1)
                    .step_by(2)
                    .map(str::to_owned)
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    #[test]
    fn the_themes_are_theme_names_ts() {
        let ts = include_str!("../../../../../../src/shared/theme-names.ts");
        let sets = quoted(ts, "export const THEME_SETS = [", "] as const;");
        let mut expected = Vec::new();
        for set in sets.chunks(3) {
            expected.push((set[1].clone(), true));
            expected.push((set[2].clone(), false));
        }
        let ours: Vec<(String, bool)> = THEMES.iter().map(|&(id, l)| (id.to_owned(), l)).collect();
        assert_eq!(ours, expected);
    }
}
