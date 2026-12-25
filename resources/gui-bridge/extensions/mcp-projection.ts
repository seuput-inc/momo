/** Momo's one-way MCP projection. No stock imports: the updater reads the same definitions. */
import { lstat, readFile, realpath } from "node:fs/promises";
import { homedir } from "node:os";
import { dirname, join, sep } from "node:path";
import { fileURLToPath } from "node:url";
import { MCP_AUTH_ENV, MCP_HUB_ENV, MEMORY_HUB_ENTRY } from "../mcp-hub-contracts";
import { AGENT_DESKTOP_ENV, AGENT_DESKTOP_SERVER, COMPUTER_USE_ENV } from "../modes/computer-use-contracts";
import { botMcpScope, MOMO_OWN_MCP_SERVERS, scopeAllows } from "./mcp-bot-scope";

/** As the core's `momo_home` (base/src/paths/roots.rs): a test's home, a private profile's, else the person's. */
export const momoRoot = () =>
	join(process.env.MOMO_TEST_MOMO_HOME || process.env.MOMO_PRIVATE_HOME || homedir(), ".momo");

function record(value: unknown): Record<string, unknown> {
	return value && typeof value === "object" && !Array.isArray(value) ? (value as Record<string, unknown>) : {};
}

async function read(path: string): Promise<Record<string, unknown>> {
	try {
		// Like the host's MCP store, ignore redirects into legacy stores and non-regular/oversized files.
		const dir = dirname(path);
		const [folder, file, canonical] = await Promise.all([lstat(dir), lstat(path), realpath(dir)]);
		if (!folder.isDirectory() || !file.isFile() || file.size > 4 * 1024 * 1024) return {};
		if ([dir, canonical].some(value => value.toLowerCase().split(sep).includes(".omp"))) return {};
		return record(JSON.parse((await readFile(path, "utf8")).replace(/^\uFEFF/, "")));
	} catch {
		// A broken config contributes nothing. Never fall back to a backend's discovery or credential store.
		return {};
	}
}

interface ProjectionOptions {
	enableProjectConfig?: boolean;
	allowedServers?: readonly string[];
	/** Only a live session expands values and receives credentials and Momo's built-ins. */
	expand?: <T>(value: T) => T;
}

type Fields = Record<string, string>;
type Config =
	| {
			type: "stdio";
			command: string;
			args?: string[];
			cwd?: string;
			env?: Fields;
			envPolicy?: "literal";
			timeout?: number;
	  }
	| { type: "http" | "sse"; url: string; headers?: Fields; headerPolicy?: "origin-locked"; timeout?: number };

function server(
	entry: Record<string, unknown>,
	credentials: Record<string, unknown>,
	expand?: ProjectionOptions["expand"],
): Config | undefined {
	const raw = expand ? expand(entry) : entry;
	const type = raw.type ?? (raw.command ? "stdio" : "http");
	if (type !== "stdio" && type !== "http" && type !== "sse") return;
	const key = type === "stdio" ? "env" : "headers";
	const literal = type === "stdio" ? raw.envPolicy === "literal" : raw.headerPolicy === "origin-locked";
	const values = Object.entries(record((literal ? entry : raw)[key])).filter(
		(pair): pair is [string, string] => typeof pair[1] === "string",
	);
	// Never let the backend execute a dynamic !command in a Momo definition.
	if (!literal && values.some(([, value]) => value.trimStart().startsWith("!"))) return;
	const timeout = typeof raw.timeout === "number" ? { timeout: raw.timeout } : {};
	if (type === "stdio") {
		if (typeof raw.command !== "string" || !raw.command.trim()) return;
		return {
			type,
			command: raw.command,
			...(Array.isArray(raw.args) ? { args: raw.args.filter(arg => typeof arg === "string") } : {}),
			...(typeof raw.cwd === "string" ? { cwd: raw.cwd } : {}),
			...(values.length ? { env: Object.fromEntries(values) } : {}),
			...(literal ? { envPolicy: "literal" } : {}),
			...timeout,
		};
	}
	const url = raw.url;
	if (typeof url !== "string" || !/^https?:\/\//i.test(url)) return;
	const oauth = record(raw.auth).type === "oauth" || raw.oauth !== undefined;
	const hasHeader = values.some(([key]) => key.toLowerCase() === "authorization");
	let headers = Object.fromEntries(values);
	if (expand && (!hasHeader || oauth)) {
		const token = record(credentials[url]);
		if (typeof token.access === "string" && token.access) {
			if (typeof token.expires === "number" && token.expires <= Date.now() + 30_000) return;
			headers = Object.fromEntries(values.filter(([key]) => key.toLowerCase() !== "authorization"));
			headers.Authorization = `Bearer ${token.access}`;
		} else if (oauth && !hasHeader) return;
	}
	return {
		type,
		url,
		...(Object.keys(headers).length ? { headers } : {}),
		...(literal ? { headerPolicy: "origin-locked" } : {}),
		...timeout,
	};
}

export async function loadMomoMcp(cwd: string, options: ProjectionOptions = {}) {
	const { expand } = options;
	const root = momoRoot();
	const userPath = join(root, "mcp.json");
	const projectPath = join(cwd, ".momo", "mcp.json");
	const [user, auth] = await Promise.all([read(userPath), expand ? read(join(root, "mcp-auth.json")) : {}]);
	const project =
		options.enableProjectConfig !== false && user.enableProjectConfig !== false && projectPath !== userPath
			? await read(projectPath)
			: record(undefined);
	const disabled = new Set(Array.isArray(user.disabledServers) ? user.disabledServers : []);
	const enabled = new Set(Array.isArray(user.enabledServers) ? user.enabledServers : []);
	const configured = new Set<string>();
	const configs: Record<string, Config> = Object.create(null);
	const sources: Record<string, { provider: string; providerName: string; level: "user" | "project"; path: string }> =
		Object.create(null);
	for (const [level, path, data] of [
		["project", projectPath, project],
		["user", userPath, user],
	] as const) {
		for (const [name, entry] of Object.entries(record(data.mcpServers))) {
			// A disabled project entry still shadows its user counterpart.
			if (configured.has(name)) continue;
			configured.add(name);
			if (
				!/^[-._:\p{L}\p{N}]+$/u.test(name) ||
				name === "prototype" ||
				Object.hasOwn(Object.prototype, name) ||
				name.toLowerCase() === "momo" ||
				MOMO_OWN_MCP_SERVERS.includes(name)
			)
				continue;
			if (disabled.has(name) || !scopeAllows(botMcpScope(), name)) continue;
			if (options.allowedServers?.length && !options.allowedServers.includes(name)) continue;
			const raw = record(entry);
			if (
				(raw.enabled === false ||
					(typeof raw.enabled === "string" && raw.enabled.toLowerCase() === "false") ||
					raw.enabled === "0") &&
				!enabled.has(name)
			)
				continue;
			const config = server(raw, auth, expand);
			if (!config) continue;
			configs[name] = config;
			sources[name] = { provider: "momo", providerName: "Momo", level, path };
		}
	}
	if (expand && process.env[MCP_HUB_ENV] && process.env[MCP_AUTH_ENV]) {
		configs["momo-memory"] = expand(MEMORY_HUB_ENTRY);
	}
	if (expand && process.env[COMPUTER_USE_ENV] === "agent-desktop" && process.env[AGENT_DESKTOP_ENV]) {
		const path = fileURLToPath(new URL("../../momo-builtin/agent-desktop/.mcp.json", import.meta.url));
		const root = await read(path);
		const desktop = server(record(record(root.mcpServers)[AGENT_DESKTOP_SERVER]), {}, expand);
		if (desktop) configs[AGENT_DESKTOP_SERVER] = desktop;
	}
	return { configs, sources, exaApiKeys: [] };
}
