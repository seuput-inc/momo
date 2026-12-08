/**
 * MCP changes without a session, for a tab on another backend (Claude Code, Codex CLI, Antigravity, a direct API)
 * when no omp tab of this computer runs in its folder (`src/main/local/agent-host.ts`). Its lane runs no omp and no
 * bridge, so `mcp_add`, `mcp_reauth` and `mcp_test` used to be refused there as omp-only, and an agent in such a chat
 * could neither install a remote server nor sign in to it (Mobbin, 9 Dec 2026).
 *
 * Every step is stock's, as the live bridge's (`extensions/mcp.ts`) is:
 * - `mcp.add`: stock's `addMCPServer` into the user or project mcp.json, then one anonymous request says whether the
 *   server challenges for a sign-in (`authState`).
 * - `mcp.signIn`: stock's `findMcpServerForAuth` + `reauthorizeMcpServer` (RFC 9728 resource metadata, RFC 8414
 *   server metadata, dynamic client registration, PKCE, the loopback callback, the credential row in agent.db, the
 *   config write-back). The authorize page opens in this computer's browser with stock's `openPath`, as stock's TUI
 *   does: the callback listens on this computer's loopback. One at a time per worker; `mcp.signInCancel` ends it.
 * - `mcp.test`: a live connection and `tools/list` with stock's `MCPManager.prepareConfig`, which refreshes an
 *   expired token with the stored refresh token first.
 * - `mcpAuthStates`: the auth state `folder.mcpServers` lists, by the bridge's rule (`authStateOf`).
 * Every omp session of this computer reads the same mcp.json and credential store; main tells the live ones
 * (`noteMcpChange`). These methods run beside the stock worker's serial queue (a sign-in waits on the person for
 * minutes), and none of them touches the discovery cache the queued reads bind.
 */

import { installMcpConfigRenameRetry } from "../extensions/mcp-config-rename";
import { authStateOf, inputToServerConfig, type McpAuthState } from "../extensions/mcp-core";
import { loadOmpModule } from "../omp-package";
import type { HelperMethods } from "./dispatch";

// Stock's config writer renames over mcp.json; on Windows a held file is tried again (as in the bridge).
installMcpConfigRenameRetry();

/** A stock MCP server config: only what these methods read. */
type ServerConfig = Record<string, unknown> & {
	type?: string;
	url?: string;
	enabled?: boolean;
	auth?: { type?: string };
	oauth?: unknown;
};
interface McpConfigFile {
	mcpServers?: Record<string, ServerConfig>;
}
interface AuthStorage {
	credentials: { reload(): Promise<void> };
	close?(): void;
}
interface Connection {
	readonly __connection: unique symbol;
}

interface SdkModule {
	discoverAuthStorage(): Promise<AuthStorage>;
}
interface UtilsModule {
	getMCPConfigPath(scope: "user" | "project", cwd: string): string;
}
interface ConfigWriterModule {
	addMCPServer(filePath: string, name: string, config: ServerConfig): Promise<void>;
	readMCPConfigFile(filePath: string): Promise<McpConfigFile>;
}
interface CredentialsModule {
	lookupMcpOAuthCredential(
		storage: AuthStorage,
		config: ServerConfig,
	): { credential: { expires: number } } | undefined;
	hasMcpAuthorizationHeader(config: ServerConfig): boolean;
}
interface ReauthModule {
	findMcpServerForAuth(
		name: string,
		cwd: string,
		manager: undefined,
		options: { enableProjectConfig: boolean },
	): Promise<{ config: ServerConfig } | null>;
	reauthorizeMcpServer(
		name: string,
		found: { config: ServerConfig },
		options: {
			authStorage: AuthStorage;
			cwd: string;
			signal: AbortSignal;
			silent: boolean;
			onAuth(info: { url: string }): void;
			onProgress(message: string): void;
		},
	): Promise<unknown>;
	MCPOAuthCancelledError: new () => Error;
}
interface ManagerModule {
	MCPManager: new (
		cwd: string,
	) => {
		setAuthStorage(storage: AuthStorage): void;
		prepareConfig(config: ServerConfig): Promise<ServerConfig>;
	};
}
interface ClientModule {
	connectToServer(
		name: string,
		config: ServerConfig,
		options: { signal: AbortSignal; cwd: string; live: boolean },
	): Promise<Connection>;
	listTools(connection: Connection, options: { signal: AbortSignal }): Promise<Array<{ name: string }>>;
	disconnectServer(connection: Connection): Promise<void>;
}
interface McpSettingsModule {
	cfgMcpEnableProjectConfig: { get(settings: unknown): boolean };
}
interface SettingsModule {
	Settings: { loadReadOnly(options: { cwd: string }): Promise<unknown> };
}
interface OpenModule {
	openPath(target: string): void;
}

/** How long an anonymous request may take to say whether a server challenges for a sign-in. */
const CHALLENGE_PROBE_MS = 3_000;
/** A listing asks a server again only after this long. */
const CHALLENGE_TTL_MS = 60_000;
const TEST_TIMEOUT_MS = 30_000;

function record(params: unknown): Record<string, unknown> {
	return typeof params === "object" && params !== null ? (params as Record<string, unknown>) : {};
}

function cwdOf(params: unknown): string {
	const cwd = record(params).cwd;
	if (typeof cwd !== "string" || !/^(?:\/|[A-Za-z]:[\\/]|\\\\)/.test(cwd))
		throw new Error("`cwd` must be an absolute folder path");
	return cwd;
}

function nameOf(params: unknown): string {
	const name = record(params).name;
	if (typeof name !== "string" || !name.trim()) throw new Error("Server name cannot be empty");
	return name;
}

function errorText(error: unknown): string {
	return error instanceof Error ? error.message : String(error);
}

/** Stock's credential store for one call, closed again: no sqlite handle outlives it. */
async function withAuthStorage<T>(fn: (storage: AuthStorage) => Promise<T>): Promise<T> {
	const sdk = await loadOmpModule<SdkModule>("pi-coding-agent/sdk", "discoverAuthStorage");
	const storage = await sdk.discoverAuthStorage();
	try {
		await storage.credentials.reload();
		return await fn(storage);
	} finally {
		storage.close?.();
	}
}

const challenges = new Map<string, { at: number; challenged: Promise<boolean> }>();

/**
 * Whether an http/sse server refuses an anonymous MCP `initialize` with 401 (a server added by its url alone declares
 * no auth: Mobbin answers `401` with `WWW-Authenticate: Bearer resource_metadata=…`). Unreachable reads as no.
 */
export function challengedAnonymously(url: string, now = Date.now()): Promise<boolean> {
	const cached = challenges.get(url);
	if (cached && now - cached.at < CHALLENGE_TTL_MS) return cached.challenged;
	const challenged = fetch(url, {
		method: "POST",
		headers: { "Content-Type": "application/json", Accept: "application/json, text/event-stream" },
		body: JSON.stringify({
			jsonrpc: "2.0",
			id: 0,
			method: "initialize",
			params: {
				protocolVersion: "2025-06-18",
				capabilities: {},
				clientInfo: { name: "momo", version: "1" },
			},
		}),
		signal: AbortSignal.timeout(CHALLENGE_PROBE_MS),
	}).then(
		async response => {
			await response.body?.cancel().catch(() => {});
			return response.status === 401;
		},
		() => false,
	);
	challenges.set(url, { at: now, challenged });
	return challenged;
}

/** Each named server's auth state, as the live bridge lists it (`authStateOf`), for a folder without a session. */
export async function mcpAuthStates(
	configs: ReadonlyMap<string, ServerConfig>,
): Promise<Map<string, { authState: McpAuthState; authed: boolean }>> {
	const credentials = await loadOmpModule<CredentialsModule>(
		"pi-coding-agent/mcp/oauth-credentials",
		"lookupMcpOAuthCredential",
		"hasMcpAuthorizationHeader",
	);
	return await withAuthStorage(async storage => {
		const rows = await Promise.all(
			[...configs].map(async ([name, config]) => {
				const credential = credentials.lookupMcpOAuthCredential(storage, config);
				const headerAuth = credentials.hasMcpAuthorizationHeader(config);
				const remote = (config.type === "http" || config.type === "sse") && typeof config.url === "string";
				const challenged =
					remote && !credential && !headerAuth && config.enabled !== false
						? await challengedAnonymously(config.url as string)
						: false;
				const authState = authStateOf({
					configured: true,
					credential: credential ? { valid: credential.credential.expires > Date.now() } : undefined,
					headerAuth,
					declaresOAuth: config.auth?.type === "oauth" || config.oauth !== undefined,
					challenged,
				});
				return [name, { authState, authed: credential !== undefined || headerAuth }] as const;
			}),
		);
		return new Map(rows);
	});
}

/** The server as it is configured for `cwd`: project shadows user, a disabled one is not there. */
async function configuredServer(cwd: string, name: string): Promise<ServerConfig | undefined> {
	const [writer, utils] = await Promise.all([
		loadOmpModule<ConfigWriterModule>("pi-coding-agent/mcp/config-writer", "readMCPConfigFile"),
		loadOmpModule<UtilsModule>("pi-utils", "getMCPConfigPath"),
	]);
	const [user, project] = await Promise.all([
		writer.readMCPConfigFile(utils.getMCPConfigPath("user", cwd)),
		writer.readMCPConfigFile(utils.getMCPConfigPath("project", cwd)),
	]);
	for (const hit of [project.mcpServers?.[name], user.mcpServers?.[name]])
		if (hit && hit.enabled !== false) return hit;
	return undefined;
}

/** A row like `get_mcp_servers`' for one server just written, with whether it needs a sign-in. */
async function serverRow(name: string, config: ServerConfig, scope: "user" | "project") {
	const auth = (await mcpAuthStates(new Map([[name, config]]))).get(name);
	return {
		name,
		transport: config.type ?? "stdio",
		status: "disconnected" as const,
		toolCount: 0,
		enabled: config.enabled !== false,
		authed: auth?.authed ?? false,
		scope,
		...(typeof config.url === "string" ? { url: config.url } : {}),
		authState: auth?.authState ?? "none",
	};
}

async function add(params: unknown) {
	const cwd = cwdOf(params);
	const name = nameOf(params);
	const scope = record(params).scope === "user" ? "user" : "project";
	const [writer, utils] = await Promise.all([
		loadOmpModule<ConfigWriterModule>("pi-coding-agent/mcp/config-writer", "addMCPServer"),
		loadOmpModule<UtilsModule>("pi-utils", "getMCPConfigPath"),
	]);
	const config = inputToServerConfig(record(params).config) as ServerConfig;
	await writer.addMCPServer(utils.getMCPConfigPath(scope, cwd), name, config);
	if (typeof config.url === "string") challenges.delete(config.url);
	return { added: true, server: await serverRow(name, config, scope) };
}

/** The one sign-in this worker runs. */
let active: { name: string; abort: AbortController } | undefined;

async function signIn(params: unknown) {
	const cwd = cwdOf(params);
	const name = nameOf(params);
	if (active) return { busy: active.name };
	const abort = new AbortController();
	active = { name, abort };
	try {
		const [reauth, mcpSettings, settings, open] = await Promise.all([
			loadOmpModule<ReauthModule>(
				"pi-coding-agent/mcp/oauth-reauth",
				"findMcpServerForAuth",
				"reauthorizeMcpServer",
				"MCPOAuthCancelledError",
			),
			loadOmpModule<McpSettingsModule>("pi-coding-agent/mcp/settings", "cfgMcpEnableProjectConfig"),
			loadOmpModule<SettingsModule>("pi-coding-agent/config/settings", "Settings"),
			loadOmpModule<OpenModule>("pi-coding-agent/utils/open", "openPath"),
		]);
		const enableProjectConfig = mcpSettings.cfgMcpEnableProjectConfig.get(
			await settings.Settings.loadReadOnly({ cwd }),
		);
		const found = await reauth.findMcpServerForAuth(name, cwd, undefined, { enableProjectConfig });
		if (!found) return { ok: false, error: `Server "${name}" not found.` };
		try {
			await withAuthStorage(authStorage =>
				reauth.reauthorizeMcpServer(name, found, {
					authStorage,
					cwd,
					signal: abort.signal,
					silent: true,
					onAuth: info => open.openPath(info.url),
					onProgress: () => {},
				}),
			);
		} catch (error) {
			if (error instanceof reauth.MCPOAuthCancelledError || abort.signal.aborted)
				return { ok: false, error: "cancelled" };
			throw error;
		}
		if (typeof found.config.url === "string") challenges.delete(found.config.url);
		return { ok: true };
	} catch (error) {
		return { ok: false, error: errorText(error) };
	} finally {
		if (active?.abort === abort) active = undefined;
	}
}

async function signInCancel(params: unknown) {
	const name = nameOf(params);
	if (!active || active.name !== name) return { cancelled: false };
	active.abort.abort("Reauthorization cancelled by user");
	return { cancelled: true };
}

/** Never throws: every outcome rides `{ ok, error }`, like the bridge's `mcp_test`. */
async function test(params: unknown) {
	try {
		const cwd = cwdOf(params);
		const p = record(params);
		const named = typeof p.name === "string";
		if (named === (p.config !== undefined))
			return {
				ok: false,
				error: "Provide exactly one of `name` (configured server) or `config` (inline definition).",
			};
		const config = named
			? await configuredServer(cwd, p.name as string)
			: (inputToServerConfig(p.config) as ServerConfig);
		if (!config) return { ok: false, error: `Server "${p.name}" not found.` };
		const [manager, client] = await Promise.all([
			loadOmpModule<ManagerModule>("pi-coding-agent/mcp/manager", "MCPManager"),
			loadOmpModule<ClientModule>("pi-coding-agent/mcp/client", "connectToServer", "listTools", "disconnectServer"),
		]);
		const signal = AbortSignal.timeout(TEST_TIMEOUT_MS);
		return await withAuthStorage(async storage => {
			const prepare = new manager.MCPManager(cwd);
			prepare.setAuthStorage(storage);
			// Stock's own token handling: an expired access token is refreshed with the stored refresh token first.
			const resolved = await prepare.prepareConfig(config);
			const connection = await client.connectToServer(
				named ? (p.name as string) : `mcp_test_${Date.now()}`,
				resolved,
				{
					signal,
					cwd,
					live: true,
				},
			);
			try {
				const tools = await client.listTools(connection, { signal });
				return { ok: true, toolNames: tools.map(tool => tool.name), toolCount: tools.length };
			} finally {
				await client.disconnectServer(connection).catch(() => {});
			}
		});
	} catch (error) {
		return { ok: false, error: errorText(error) };
	}
}

export const methods: HelperMethods = {
	"mcp.add": add,
	"mcp.signIn": signIn,
	"mcp.signInCancel": signInCancel,
	"mcp.test": test,
};

/** Beside the stock worker's serial queue: a sign-in waits on the person, a cancel must reach it meanwhile. */
export const UNQUEUED_METHODS: Readonly<Record<string, true>> = {
	"mcp.add": true,
	"mcp.signIn": true,
	"mcp.signInCancel": true,
	"mcp.test": true,
};
