//! The variable a hosted session's CLI proves its adapter start with (`control::session` in `momo-core` issues and
//! checks it), and the CLI such a session's MCP server runs.

use crate::agent::SessionSpec;

/// The session lease's variable.
pub const ENV: &str = "MOMO_SESSION_LEASE";

/// The `momo` CLI a hosted session with tools and a lease serves its MCP tools through.
pub fn mcp_cli(spec: &SessionSpec) -> Option<&str> {
    (spec.hosted && !spec.disable_tools && !spec.ephemeral && spec.env.contains_key(ENV))
        .then(|| spec.env.get("MOMO_CLI_COMMAND").map(String::as_str))
        .flatten()
}
