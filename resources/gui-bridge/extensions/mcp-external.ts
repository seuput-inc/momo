/** Stock's discovery/codex and discovery/claude now read project configs only.
 * Read just the user MCP sections, never a whole provider, and keep variable
 * references unresolved. A listing never starts a discovered process. */
import { readFile } from "node:fs/promises";
import { homedir } from "node:os";
import { join } from "node:path";
import { inputToServerConfig, type McpServerEntry } from "./mcp-core";

function record(value: unknown): Record<string, unknown> {
	return value && typeof value === "object" && !Array.isArray(value) ? (value as Record<string, unknown>) : {};
}

function reference(value: unknown) {
	return typeof value === "string" && /^[A-Za-z_][A-Za-z0-9_]*$/.test(value) ? `\${${value}}` : undefined;
}

interface External {
	provider: string;
	tool: string;
	config: McpServerEntry & { cwd?: string };
}

export async function externalServers(home = homedir()) {
	const result = new Map<string, External>();
	const [codex, claude] = await Promise.all([
		readFile(join(home, ".codex", "config.toml"), "utf8")
			.then(text => record(Bun.TOML.parse(text)).mcp_servers)
			.catch(() => undefined),
		readFile(join(home, ".claude.json"), "utf8")
			.then(text => record(JSON.parse(text)).mcpServers)
			.catch(() => undefined),
	]);
	for (const [provider, tool, items] of [
		["codex", "Codex", codex],
		["claude", "Claude Code", claude],
	] as const) {
		for (const [name, value] of Object.entries(record(items))) {
			if (
				result.has(name) ||
				!/^[\w.:-]{1,100}$/.test(name) ||
				name === "momo" ||
				Object.hasOwn(Object.prototype, name)
			)
				continue;
			const raw = record(value);
			if (typeof raw.command === "string" && raw.command) {
				const env = { ...record(raw.env) };
				for (const key of Array.isArray(raw.env_vars) ? raw.env_vars : [])
					if (reference(key)) env[key] = reference(key);
				const config = inputToServerConfig({ transport: "stdio", command: raw.command, args: raw.args, env });
				result.set(name, {
					tool,
					provider,
					config: { ...config, ...(typeof raw.cwd === "string" ? { cwd: raw.cwd } : {}) },
				});
			} else if (typeof raw.url === "string" && /^https?:\/\//i.test(raw.url)) {
				const headers = { ...record(raw.headers), ...record(raw.http_headers) };
				for (const [key, variable] of Object.entries(record(raw.env_http_headers)))
					if (reference(variable)) headers[key] = reference(variable);
				const bearer = reference(raw.bearer_token_env_var);
				if (bearer) headers.Authorization = `Bearer ${bearer}`;
				result.set(name, {
					tool,
					provider,
					config: inputToServerConfig({ transport: raw.type === "sse" ? "sse" : "http", url: raw.url, headers }),
				});
			}
		}
	}
	return result;
}

export async function withExternal<T extends { name: string; scope?: string }>(
	servers: T[],
	allowed: (name: string) => boolean,
) {
	const byName = new Map(servers.map(row => [row.name, row]));
	const extra = [];
	for (const [name, { config, provider, tool }] of await externalServers()) {
		const existing = byName.get(name);
		if (existing) {
			if (existing.scope) Object.assign(existing, { alsoIn: tool });
			continue;
		}
		extra.push({
			name,
			transport: config.type,
			status: "disconnected" as const,
			enabled: false,
			authed: false,
			toolCount: 0,
			...(config.type === "stdio" ? { command: config.command } : {}),
			offReason: allowed(name) ? { kind: "otherTool" as const, provider, tool } : { kind: "botScope" as const },
		});
	}
	return [...servers, ...extra];
}
