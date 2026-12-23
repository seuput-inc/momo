import type { ToolSource } from "./context-inspect-core";

type MountedEntry = { name: string; summary: string };

/** Since omp 19.8.2 a large MCP server can appear as one synthetic `mcp-<server>` command.
 * Only its members have registry entries. A real extension can itself use the same prefix. */
export function toolSource(
	session: { hasBuiltInTool(name: string): boolean; getToolByName(name: string): unknown },
	name: string,
): ToolSource {
	if (name.startsWith("mcp__") || (name.startsWith("mcp-") && !session.getToolByName(name))) return "mcp";
	return session.hasBuiltInTool(name) ? "builtin" : "extension";
}

/** Stock renamed mounted devices to tool commands in 19.1; their catalog entries kept the same shape. */
export function mountedToolEntries(
	session: { getToolCommandEntries(): MountedEntry[] } | { getXdevToolEntries(): MountedEntry[] },
): MountedEntry[] {
	return "getToolCommandEntries" in session ? session.getToolCommandEntries() : session.getXdevToolEntries();
}
