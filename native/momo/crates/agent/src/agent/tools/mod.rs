//! Shared host tool names and local workspace tools for Direct LLM API sessions.

pub mod local_executor;

pub use local_executor::{
    DEFAULT_COMMAND_TIMEOUT_SECS, DEFAULT_MAX_COMMAND_OUTPUT_BYTES, DEFAULT_MAX_LIST_ENTRIES,
    DEFAULT_MAX_READ_BYTES, DEFAULT_MAX_WRITE_BYTES, LocalToolExecutor, LocalToolPolicy,
    builtin_tool_schemas, resolve_confined_path,
};

/// Only the current name goes in tool catalogs. Earlier sessions can still call the old name.
pub const MOMO_UI: &str = "momo_ui";
pub const LEGACY_MOMO_UI: &str = "momo_a2ui";

/// Resolve a bare tool name within Momo's GUI tools. Never strip an external server's prefix.
pub fn canonical_gui_tool(name: &str) -> &str {
    match name {
        LEGACY_MOMO_UI => MOMO_UI,
        _ => name,
    }
}

pub fn is_momo_ui(name: &str) -> bool {
    canonical_gui_tool(name) == MOMO_UI
}
