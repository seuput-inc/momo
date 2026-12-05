/**
 * Which host MCP servers a bot's chat may use (the core's `BotRecord.host_mcp`, handed in `BotContext.hostMcp`), as
 * this omp process holds it, and the pure rules that enforce it. Dependency-free: index.ts seeds it from the spawn's
 * `OMP_GUI_BOT_HOST_MCP`, modes/bots.ts sets it from each payload (or the journal), the `tool_call` guard
 * (mcp-bot-guard.ts) refuses by it, the MCP module (extensions/mcp.ts) drops the servers it leaves out and lists them
 * as `botScope`, and the GUI's vitest loads it directly.
 *
 * One omp process runs one session and owns one MCP manager, so the scope is process-wide; every subagent of the
 * session shares it. Null = every host server (an ordinary chat, a bot whose owner never narrowed it).
 */

let scope: readonly string[] | null = null;
/** Whether the core has said this omp's scope (at spawn or since): from then on a journal's copy no longer counts. */
let told = false;

export function botMcpScope(): readonly string[] | null {
	return scope;
}

/** Whether the scope this omp holds is the core's word (spawn seed or a payload), not a journal's older copy. */
export function botMcpScopeTold(): boolean {
	return told;
}

/**
 * Replaces the scope; returns the names a narrowing took away and whether it allows a server it did not before.
 * `from: "journal"`: the newest scope the session's journal kept, which stands only until the core says one.
 */
export function setBotMcpScope(
	next: readonly string[] | null,
	from: "core" | "journal" = "core",
): { revoked: string[]; widened: boolean } {
	if (from === "core") told = true;
	const before = scope;
	scope = next === null ? null : [...new Set(next)];
	if (before === null) return { revoked: [], widened: false };
	if (scope === null) return { revoked: [], widened: true };
	const kept = scope;
	return {
		revoked: before.filter(name => !kept.includes(name)),
		widened: kept.some(name => !before.includes(name)),
	};
}

/**
 * The scope a bot chat's omp starts with (the core's `bot_launch_for`, set at every spawn in a bot's folder): JSON
 * null for every server or a list of names. Absent outside a bot's folder.
 */
export const BOT_HOST_MCP_ENV = "OMP_GUI_BOT_HOST_MCP";

/** `BOT_HOST_MCP_ENV`'s value: undefined when absent, else what `parseHostMcp` reads (unreadable allows nothing). */
export function parseHostMcpSeed(raw: string | undefined): string[] | null | undefined {
	if (raw === undefined) return undefined;
	try {
		return parseHostMcp(JSON.parse(raw));
	} catch {
		return [];
	}
}

/**
 * Holds this omp to the scope its spawn carried, from the extension factory on (index.ts): a fresh bot chat has no
 * journal yet and its first payload comes only with the core's next bot pass. A payload since then wins.
 */
export function seedBotMcpScope(raw: string | undefined): void {
	const seed = parseHostMcpSeed(raw);
	if (seed !== undefined && !told) setBotMcpScope(seed);
}

/**
 * Momo's own MCP servers, mounted from the extension roots Momo hands every session (`-e`), not host servers the
 * person configured: memory through Momo's MCP hub (the core's `aimemory/service/root.rs` `ROOT_SERVER`) and computer
 * use (`resources/momo-builtin/agent-desktop/.mcp.json`). Their own switches govern them; a bot's scope never drops
 * them (the memory proxy's boundary stays the hub's).
 */
export const MOMO_OWN_MCP_SERVERS: readonly string[] = ["momo-memory", "agent-desktop"];

/** Whether `server` may be used under `allowed` (null: every one). Names compare exactly, as MCP config keys do. */
export function scopeAllows(allowed: readonly string[] | null, server: string): boolean {
	return allowed === null || allowed.includes(server) || MOMO_OWN_MCP_SERVERS.includes(server);
}

/** The scope a payload carries: null or a list of names; anything else allows nothing (fail closed). */
export function parseHostMcp(value: unknown): string[] | null {
	if (value === null || value === undefined) return null;
	if (!Array.isArray(value)) return [];
	// Trimmed like the core's `host_mcp_of`, so a hand-edited journal names the same servers.
	return [
		...new Set(
			value
				.filter((name): name is string => typeof name === "string")
				.map(name => name.trim())
				.filter(Boolean),
		),
	];
}

/** Stock's MCP tool names start so (`mcp__<server>_<tool>`, `tool-bridge.ts`). */
const MCP_TOOL_PREFIX = "mcp__";

interface McpToolFacts {
	name: string;
	mcpServerName?: unknown;
}

/**
 * The host server a tool call reaches: its name for a tool the manager holds, null for an MCP-named tool the manager
 * does not hold (a dropped server's, or one still connecting), undefined for any other tool.
 */
export function mcpServerOfTool(toolName: string, tools: readonly McpToolFacts[]): string | null | undefined {
	const tool = tools.find(candidate => candidate.name === toolName);
	if (tool && typeof tool.mcpServerName === "string") return tool.mcpServerName;
	return toolName.startsWith(MCP_TOOL_PREFIX) ? null : undefined;
}

export function botScopeRefusal(server: string | null): string {
	return server === null
		? "Blocked: this bot may use only the MCP servers its owner allows, and this tool's server is not one of them now."
		: `Blocked: this bot's owner has not allowed the MCP server "${server}" for it. Only the owner changes that, in the bot's Settings; do not try it another way.`;
}

/**
 * Why a call must not run in a scoped bot chat, or undefined. `connected` names the servers connected now: an
 * `mcp://` resource read could reach any of them, so it waits until every one is allowed.
 */
export function scopeRefusal(
	allowed: readonly string[] | null,
	toolName: string,
	input: unknown,
	tools: readonly McpToolFacts[],
	connected: readonly string[],
): string | undefined {
	if (allowed === null) return undefined;
	const server = mcpServerOfTool(toolName, tools);
	if (server === null) return botScopeRefusal(null);
	if (server !== undefined) return scopeAllows(allowed, server) ? undefined : botScopeRefusal(server);
	const path = typeof input === "object" && input !== null ? (input as Record<string, unknown>).path : undefined;
	if (typeof path === "string" && path.trimStart().toLowerCase().startsWith("mcp://")) {
		const outside = connected.find(name => !scopeAllows(allowed, name));
		if (outside !== undefined) return botScopeRefusal(outside);
	}
	return undefined;
}

/** The line a bot's turn note carries while its owner narrowed its host MCP servers; empty otherwise. */
export function scopeLine(allowed: readonly string[] | null | undefined): string {
	if (allowed === null || allowed === undefined) return "";
	return allowed.length
		? `Host MCP servers your owner allows you: ${allowed.join(", ")}. Others are off for you; ask the owner for more.`
		: "Your owner allows you no host MCP servers; ask the owner if a task needs one.";
}
