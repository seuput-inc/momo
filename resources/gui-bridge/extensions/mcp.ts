/** The host owns MCP registration and OAuth. This bridge only projects its servers into a live session. */
import type { MCPManager } from "@oh-my-pi/pi-coding-agent/mcp/manager";
import type { MCPServerConfig } from "@oh-my-pi/pi-coding-agent/mcp/types";
import type { AgentSession } from "@oh-my-pi/pi-coding-agent/session/agent-session";
import { guard } from "../health";
import type { BridgeMethods } from "../types";
import { botMcpScope, scopeAllows, scopeRefusal } from "./mcp-bot-scope";
import type { McpSyncResult } from "./mcp-contracts";
import { sessionMcp } from "./native-hubs";
import { paramsOf } from "./shared";

async function mcpManager() {
	const stock = await import("../omp/pi-coding-agent/mcp/manager");
	return stock.MCPManager.instance();
}

/** A sync, a scope change and the updater must never reconnect the same server concurrently. */
let mcpReloadChain: Promise<void> = Promise.resolve();
export function serializeMcpReload<T>(reload: () => Promise<T>): Promise<T> {
	// Every path that (re)connects servers runs here, stock's reload and toggle included: a bot chat's scope is
	// enforced again before the next one starts.
	const run = async (): Promise<T> => {
		try {
			return await reload();
		} finally {
			await dropOutOfScope().catch(() => {});
		}
	};
	const result = mcpReloadChain.then(run, run);
	mcpReloadChain = result.then(
		() => undefined,
		() => undefined,
	);
	return result;
}

// ── A bot chat's host MCP scope ─────────────────────────────────────────────
// The core hands a bot's chat the servers its owner allows (`BotContext.hostMcp`, modes/bots.ts sets it). This
// session keeps no other connection: a server outside the scope is disconnected here whenever it connects (startup,
// a reload, a toggle, stock's own reconnect), so its tools, resources and eval namespace are gone, and a call that
// slips between connect and drop is refused by the bots module's `tool_call` guard. With a shared MCP daemon only this
// session's attachment goes; another bot's chat on the same server keeps it.

/** The session whose tools follow the scope (the main session of this omp). */
let scopeSession: AgentSession | undefined;
let watchedManager: unknown;

/** Disconnects every server the scope leaves out; their tools leave the session at once. */
async function dropOutOfScope(): Promise<string[]> {
	const allowed = botMcpScope();
	const session = scopeSession;
	if (allowed === null || !session) return [];
	const manager = await mcpManager();
	if (!manager) return [];
	const dropped: string[] = [];
	for (const name of manager.getAllServerNames()) {
		if (scopeAllows(allowed, name)) continue;
		await manager.disconnectServer(name);
		dropped.push(name);
	}
	if (dropped.length > 0) await session.refreshMCPTools(manager.getTools());
	return dropped;
}

/** Drops an out-of-scope server as soon as anything connects it (stock's reconnect never asks the bridge). */
function watchScope(manager: MCPManager): void {
	if (watchedManager === manager) return;
	watchedManager = manager;
	manager.addConnectionStatusListener(event => {
		if (event.type !== "connected" || scopeAllows(botMcpScope(), event.serverName)) return;
		void serializeMcpReload(async () => {}).catch(() => {});
	});
}

/**
 * Makes the session match the scope modes/bots.ts just set (`setBotMcpScope`, before any await, so its `tool_call`
 * guard holds it at once): what it no longer allows is dropped before this returns (the core answers the owner only
 * after), what it newly allows (`widened`) connects in the background.
 */
export async function applyBotMcpScope(session: AgentSession, widened: boolean): Promise<{ dropped: string[] }> {
	scopeSession = session;
	const next = botMcpScope();
	const manager = await mcpManager();
	if (!manager) return { dropped: [] };
	watchScope(manager);
	const dropped = next === null ? [] : await serializeMcpReload(dropOutOfScope);
	if (widened) void syncMcpServers(session, next ?? undefined).catch(() => {});
	return { dropped };
}

/** The `tool_call` guard's question for a scoped bot chat: why this call must not run, or undefined. */
export async function scopedToolRefusal(toolName: string, input: unknown): Promise<string | undefined> {
	const allowed = botMcpScope();
	if (allowed === null) return undefined;
	const manager = await mcpManager();
	return scopeRefusal(allowed, toolName, input, manager?.getTools() ?? [], manager?.getConnectedServers() ?? []);
}

/**
 * Bring this session's MCP connections to what the configuration and credentials on disk say now, for the named
 * servers (all known and configured ones when `names` is omitted). The host changed them: an add, remove,
 * enable or disable in another tab, an adopted server, a sign-in whose credential another process wrote. A server
 * no longer configured is disconnected; one configured but not connected (never was, or failed for want of a
 * sign-in) is connected; one connected with a config that changed is connected again; one connected with the same
 * config is left alone, so the tab that made the change does nothing twice. Stock's `/mcp reload` would drop and
 * reconnect every server of the session; this touches only what moved.
 */
async function syncMcpServers(session: AgentSession, names?: readonly string[]): Promise<McpSyncResult> {
	const manager = await mcpManager();
	const result: McpSyncResult = { connected: [], disconnected: [], unchanged: [], failed: [] };
	if (!manager) return result;
	return serializeMcpReload(async () => {
		const { configs, sources } = await sessionMcp(session.sessionManager.getCwd());
		const known = new Set(manager.getAllServerNames());
		const targets = names ?? [...new Set([...known, ...Object.keys(configs)])];
		const connect: Record<string, MCPServerConfig> = Object.create(null);
		const allowed = botMcpScope();
		for (const name of targets) {
			// Outside a bot chat's scope a server counts as not configured here: disconnected, never connected.
			const config = scopeAllows(allowed, name) ? configs[name] : undefined;
			const status = manager.getConnectionStatus(name);
			if (!config) {
				if (known.has(name) || status !== "disconnected") {
					await manager.disconnectServer(name);
					result.disconnected.push(name);
				} else result.unchanged.push(name);
				continue;
			}
			if (known.has(name)) {
				if (status !== "disconnected" && Bun.deepEquals(manager.getServerConfig(name), config)) {
					result.unchanged.push(name);
					continue;
				}
				await manager.disconnectServer(name);
			}
			connect[name] = config;
		}
		const connecting = Object.keys(connect);
		if (connecting.length > 0) {
			await manager.connectServers(
				connect,
				Object.fromEntries(connecting.flatMap(name => (sources[name] ? [[name, sources[name]]] : []))),
			);
			for (const name of connecting) {
				(manager.getConnectionStatus(name) === "disconnected" ? result.failed : result.connected).push(name);
			}
		}
		if (connecting.length > 0 || result.disconnected.length > 0) await session.refreshMCPTools(manager.getTools());
		return result;
	});
}

export const methods: BridgeMethods = {
	...guard("mcp", {
		get_mcp_servers: async () => {
			const manager = await mcpManager();
			if (!manager) return { servers: [] };
			const tools = manager.getTools();
			const servers = manager
				.getAllServerNames()
				.filter(name => scopeAllows(botMcpScope(), name))
				.map(name => {
					const toolNames = tools.filter(tool => tool.mcpServerName === name).map(tool => tool.mcpToolName);
					return {
						name,
						status: manager.getConnectionStatus(name),
						enabled: true,
						transport: manager.getServerConfig(name)?.type ?? "stdio",
						toolNames,
						toolCount: toolNames.length,
					};
				});
			return { servers };
		},
	}),
	...guard("mcpSync", {
		mcp_sync: async (params, env) => {
			const raw = paramsOf(params).names;
			if (raw !== undefined && !(Array.isArray(raw) && raw.every(name => typeof name === "string" && name !== "")))
				throw new Error("names must be a list of server names");
			return await syncMcpServers(env.session(), raw as string[] | undefined);
		},
	}),
};
