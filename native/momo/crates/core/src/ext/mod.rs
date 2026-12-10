//! The extensions of this computer's omp, for the updater that keeps them current (was the rules of
//! `src/main/ext-update/`), run in process by the tools hub: what an MCP server's configured launch is (`mcp`), the
//! row each marketplace, plugin, skill and MCP server gets, with the method that keeps it current or the reason it is
//! left alone (`seeds`), what the file a server's command resolves to says about itself (`binary_facts`), whether an
//! update must wait for a running server or CLI (`running`), and the newest version in a registry lookup's output
//! (`latest`).
//!
//! Plugin UI contributions (`ext.pluginUi.*`, `plugin_ui.rs`): the panels and file editors a plugin declares, checked,
//! and the person's consent to each, held again when an update grows one.
//!
//! Main keeps the schedule, stock's inventory and upgrades, the spawn PATH lookup and package-manager commands.
//! CLI updates, MCP updates and setup all read installed package ownership through `binary_facts`.

mod binary;
pub(crate) mod builtin_packs;
pub(crate) mod install;
pub(crate) mod latest;
pub(crate) mod mcp;
pub(crate) mod plan;
pub(crate) mod plugin_ui;
pub(crate) mod running;
pub(crate) mod seeds;

use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::value::RawValue;

use crate::server::{Fault, Registry, Reply, on_pool};
use std::collections::BTreeMap;
use std::path::PathBuf;

/// JavaScript's LineTerminator: what `.` does not match and `^` follows under the `m` flag.
fn is_line_end(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

/// The params as `T`. A mismatch says where it is and never what stood there: a server's arguments and URL, and
/// the command lines of the running processes, can carry a token.
fn params<T: DeserializeOwned>(params: &RawValue) -> Result<T, Fault> {
    serde_json::from_str(params.get()).map_err(|error| {
        Fault::new(
            "invalid_params",
            format!(
                "The parameters are not what the method takes ({:?} error at column {})",
                error.classify(),
                error.column()
            ),
        )
    })
}

/// What the file a command resolves to says about itself (the tools hub's install reads), as JSON.
pub(crate) fn binary_facts(params: serde_json::Value) -> Result<serde_json::Value, Fault> {
    let params: install::Params = serde_json::from_value(params).map_err(Fault::invalid_params)?;
    serde_json::to_value(install::facts(&params)).map_err(Fault::internal)
}

pub fn register(registry: &mut Registry) {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct PackDirs {
        builtin_dir: PathBuf,
        user_data_dir: Option<PathBuf>,
    }

    registry.add("ext.builtinPackDirs", |call| {
        Box::pin(async move {
            let dirs: PackDirs = params(&call.params)?;
            let paths = on_pool(
                move || {
                    builtin_packs::discover(&dirs.builtin_dir, dirs.user_data_dir.as_deref())
                        .into_iter()
                        .map(|pack| (pack.id, pack.active_dir))
                        .collect::<BTreeMap<_, _>>()
                },
                "Built-in pack discovery panicked",
            )
            .await?;
            Reply::json(&paths)
        })
    });
    plugin_ui::register(registry);
}

/// A table of `captured.json`: what the TypeScript answered for the same inputs before it was deleted.
#[cfg(test)]
fn captured(table: &str) -> Vec<serde_json::Value> {
    let rows: serde_json::Value = serde_json::from_str(include_str!("captured.json")).unwrap();
    rows[table].as_array().unwrap().clone()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;

    #[test]
    fn a_refused_shape_tells_nothing_of_what_it_held() {
        // A server whose arguments came as one string: serde's own words would quote it.
        let text = r#"{"servers":[{"name":"s","type":"stdio","command":"npx","args":"--token=hunter2","url":null,"enabled":true}]}"#;
        let raw = RawValue::from_string(text.into()).unwrap();
        #[derive(Deserialize)]
        struct ClassesParams {
            #[serde(rename = "servers")]
            _servers: Vec<mcp::Server>,
        }
        let fault = params::<ClassesParams>(&raw).err().unwrap();
        assert_eq!(fault.code, "invalid_params");
        assert!(!fault.message.contains("hunter2"), "{}", fault.message);
        assert!(fault.message.contains("column"), "{}", fault.message);
    }
}
