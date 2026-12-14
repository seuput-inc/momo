/**
 * MCP changes without a session, for a tab on another backend (Claude Code, Codex CLI, Antigravity, a direct API)
 * through the core's `pool/desktop_gui/mcp.rs`. Its lane runs no omp and no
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
 * - `liveStates`: what a live connection showed (connected, its tool count, else its error), which `folder.mcpServers`
 *   lists instead of a blanket "disconnected, 0 tools": a sign-in tests the server at once, and a listing tests the
 *   remote servers that need no sign-in within a short budget (#186: Mobbin signed in, listed `disconnected, 0 tools`).
 * - `mcp.refresh`: stock's refresh of every stored MCP sign-in that runs out soon. Nothing but an omp session refreshed
 *   them, so with only Claude Code, Codex or Antigravity tabs open the token ran out within the hour and the server
 *   fell out of their launches (`agent::user_mcp` reads the store, never refreshes it); main runs it for those tabs.
 * Every omp session of this computer reads the same mcp.json and credential store; the desktop tells the live ones
 * (`mcp_changed`). These methods run beside the stock worker's serial queue (a sign-in waits on the person for
 * minutes), and none of them touches the discovery cache the queued reads bind.
 */

import { botScopeRefusal, parseHostMcp, scopeAllows } from "../extensions/mcp-bot-scope";
import { installMcpConfigRenameRetry } from "../extensions/mcp-config-rename";
import {
	authStateOf,
	editedConfig,
	inputToServerConfig,
	type McpAuthState,
	mcpDisplayUrl,
} from "../extensions/mcp-core";
import { externalServers } from "../extensions/mcp-external";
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
	disabledServers?: string[];
	enabledServers?: string[];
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
	setMcpServerEnabled(options: {
		userPath: string;
		projectPath: string;
		name: string;
		enabled: boolean;
	}): Promise<void>;
	removeMCPServer(filePath: string, name: string): Promise<void>;
	updateMCPServer(filePath: string, name: string, config: ServerConfig): Promise<void>;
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
/** How long a listing waits on the live tests it starts; one still running lists as `connecting` and is kept. */
const LISTING_PROBE_MS = 6_000;
/** A live test's result stands this long for a listing. */
const LIVE_TTL_MS = 5 * 60_000;
/**
 * A stored sign-in that runs out within this long is refreshed (`mcp.refresh`): stock's own lead
 * (`refreshStoredManagedMcpOAuthCredential`'s 5 minutes), inside which `prepareConfig` refreshes. Main runs a pass more
 * often than that (`MCP_REFRESH_EVERY_MS`), so no token runs out between two.
 */
const REFRESH_AHEAD_MS = 5 * 60_000;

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

/** The core supplies the bot owner's allowlist from the tab's folder, never from the page. */
export function mcpAllowed(params: unknown, name: string): boolean {
	return scopeAllows(parseHostMcp(record(params).hostMcp), name);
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

/** What the last live connection to a server showed. */
export interface LiveState {
	toolNames?: string[];
	status: "connected" | "connecting" | "disconnected";
	toolCount: number;
	lastError?: string;
}

interface LiveEntry {
	toolNames?: string[];
	/** The config it was made with (`liveKey`): another url or command is another server. */
	key: string;
	at: number;
	ok: boolean;
	toolCount: number;
	error?: string;
}

const live = new Map<string, LiveEntry>();
const probing = new Map<string, Promise<unknown>>();

function liveKey(config: ServerConfig): string {
	return JSON.stringify([config.type ?? "stdio", config.url ?? null, config.command ?? null, config.args ?? null]);
}

function remember(name: string, config: ServerConfig, result: TestResult, now = Date.now()): void {
	live.set(name, {
		key: liveKey(config),
		at: now,
		ok: result.ok,
		toolNames: result.ok ? result.toolNames : undefined,
		toolCount: result.ok ? result.toolCount : 0,
		...(result.ok ? {} : { error: result.error }),
	});
}

/** The last live test of `name` with this `config`, while it stands. */
function liveEntry(name: string, config: ServerConfig, now = Date.now()): LiveEntry | undefined {
	const entry = live.get(name);
	return entry && entry.key === liveKey(config) && now - entry.at < LIVE_TTL_MS ? entry : undefined;
}

/**
 * Each enabled server's live state for a listing: a remote one that needs no sign-in (`authState` none or authorized)
 * and has no standing result is tested now, the listing waiting at most `budgetMs` for it; a stdio one is never
 * started for a listing (it is a program), and a server needing a sign-in stays disconnected.
 */
export async function liveStates(
	cwd: string,
	configs: ReadonlyMap<string, ServerConfig>,
	auth: ReadonlyMap<string, { authState: McpAuthState }> | undefined,
	budgetMs = LISTING_PROBE_MS,
): Promise<Map<string, LiveState>> {
	const started: Promise<unknown>[] = [];
	for (const [name, config] of configs) {
		const remote = (config.type === "http" || config.type === "sse") && typeof config.url === "string";
		const state = auth?.get(name)?.authState ?? "none";
		if (!remote || config.enabled === false || (state !== "none" && state !== "authorized")) continue;
		if (liveEntry(name, config)) continue;
		let running = probing.get(name);
		if (!running) {
			running = connectAndList(cwd, name, config, TEST_TIMEOUT_MS)
				.then(result => remember(name, config, result))
				.finally(() => probing.delete(name));
			probing.set(name, running);
		}
		started.push(running);
	}
	if (started.length > 0) {
		const { promise: timeout, resolve } = Promise.withResolvers<void>();
		const timer = setTimeout(resolve, budgetMs);
		await Promise.race([Promise.allSettled(started), timeout]);
		clearTimeout(timer);
	}
	const states = new Map<string, LiveState>();
	for (const [name, config] of configs) {
		const entry = liveEntry(name, config);
		if (entry)
			states.set(name, {
				status: entry.ok ? "connected" : "disconnected",
				toolCount: entry.toolCount,
				toolNames: entry.toolNames,
				...(entry.error ? { lastError: entry.error } : {}),
			});
		else if (probing.has(name)) states.set(name, { status: "connecting", toolCount: 0 });
	}
	return states;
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
	return (await configuredServers(cwd)).get(name);
}

/** A row like `get_mcp_servers`' for one server just written, with whether it needs a sign-in. */
async function serverRow(params: unknown, name: string, config: ServerConfig, scope: "user" | "project") {
	const allowed = mcpAllowed(params, name);
	const auth = allowed ? (await mcpAuthStates(new Map([[name, config]]))).get(name) : undefined;
	return {
		name,
		transport: config.type ?? "stdio",
		status: "disconnected" as const,
		toolCount: 0,
		enabled: allowed && config.enabled !== false,
		authed: auth?.authed ?? false,
		scope,
		...(typeof config.url === "string" ? { url: mcpDisplayUrl(config.url) } : {}),
		authState: auth?.authState ?? "none",
		...(!allowed ? { offReason: { kind: "botScope" } } : {}),
	};
}

/** Read both scopes even if a project is disabled so its rows can still explain why. */
export async function mcpFiles(cwd: string) {
	const [writer, utils] = await Promise.all([
		loadOmpModule<ConfigWriterModule>("pi-coding-agent/mcp/config-writer", "readMCPConfigFile"),
		loadOmpModule<UtilsModule>("pi-utils", "getMCPConfigPath"),
	]);
	const userPath = utils.getMCPConfigPath("user", cwd);
	const projectPath = utils.getMCPConfigPath("project", cwd);
	const [user, project] = await Promise.all([
		writer.readMCPConfigFile(userPath),
		writer.readMCPConfigFile(projectPath),
	]);
	return { userPath, projectPath, user, project };
}

/** A test or refresh can run beside another folder's discovery, so it cannot rebind stock's global discovery cache. */
async function configuredServers(cwd: string): Promise<Map<string, ServerConfig>> {
	const [{ user, project }, settings] = await Promise.all([
		mcpFiles(cwd),
		loadOmpModule<SettingsModule>("pi-coding-agent/config/settings", "Settings"),
	]);
	const useProject = await projectMcpEnabled(await settings.Settings.loadReadOnly({ cwd }));
	const servers = new Map<string, ServerConfig>();
	for (const file of useProject ? [project, user] : [user])
		for (const [name, config] of Object.entries(file.mcpServers ?? {}))
			if (!servers.has(name)) servers.set(name, config);
	for (const [name, config] of servers)
		if (user.disabledServers?.includes(name) || (config.enabled === false && !user.enabledServers?.includes(name)))
			servers.delete(name);
	return servers;
}

/**
 * `mcp.refresh`: stock's own refresh (`MCPManager.prepareConfig`, which stores a rotated token) of every remote server
 * for `cwd` whose stored sign-in runs out within `REFRESH_AHEAD_MS`. Never throws; names what it refreshed.
 */
async function refresh(params: unknown) {
	try {
		const cwd = cwdOf(params);
		const servers = await configuredServers(cwd);
		const [credentials, manager] = await Promise.all([
			loadOmpModule<CredentialsModule>("pi-coding-agent/mcp/oauth-credentials", "lookupMcpOAuthCredential"),
			loadOmpModule<ManagerModule>("pi-coding-agent/mcp/manager", "MCPManager"),
		]);
		return await withAuthStorage(async storage => {
			const prepare = new manager.MCPManager(cwd);
			prepare.setAuthStorage(storage);
			const refreshed: string[] = [];
			for (const [name, config] of servers) {
				if (config.type !== "http" && config.type !== "sse") continue;
				const found = credentials.lookupMcpOAuthCredential(storage, config);
				if (!found || found.credential.expires > Date.now() + REFRESH_AHEAD_MS) continue;
				await prepare.prepareConfig(config).catch(() => undefined);
				refreshed.push(name);
			}
			return { refreshed };
		});
	} catch (error) {
		return { refreshed: [], error: errorText(error) };
	}
}

async function add(params: unknown) {
	const cwd = cwdOf(params);
	const name = nameOf(params);
	const scope = record(params).scope === "user" ? "user" : "project";
	const [writer, utils] = await Promise.all([
		loadOmpModule<ConfigWriterModule>(
			"pi-coding-agent/mcp/config-writer",
			"addMCPServer",
			"updateMCPServer",
			"readMCPConfigFile",
		),
		loadOmpModule<UtilsModule>("pi-utils", "getMCPConfigPath"),
	]);
	const path = utils.getMCPConfigPath(scope, cwd);
	const input = record(params).config;
	const editing = record(input).edit === true;
	const config: ServerConfig = editing
		? editedConfig((await writer.readMCPConfigFile(path)).mcpServers?.[name], input)
		: inputToServerConfig(input);
	if (editing) await writer.updateMCPServer(path, name, config);
	else await writer.addMCPServer(path, name, config);
	if (typeof config.url === "string") challenges.delete(config.url);
	live.delete(name);
	return { added: true, server: await serverRow(params, name, config, scope) };
}

/** A folder without a live manager uses stock's config writer. Reconnect replaces its last live result. */
async function action(params: unknown) {
	const cwd = cwdOf(params);
	const name = nameOf(params);
	const { action, scope } = record(params);
	if (action === "adopt") {
		if (!mcpAllowed(params, name)) throw new Error(botScopeRefusal(name));
		const source = (await externalServers()).get(name);
		if (!source) throw new Error("External MCP server not found.");
		const { userPath, project } = await mcpFiles(cwd);
		if (Object.hasOwn(project.mcpServers ?? {}, name)) throw new Error("Already configured in this project.");
		const writer = await loadOmpModule<ConfigWriterModule>("pi-coding-agent/mcp/config-writer", "addMCPServer");
		await writer.addMCPServer(userPath, name, source.config);
		live.delete(name);
		return { name, action, from: source.tool };
	}
	if (action === "reconnect") {
		const result = await test(params);
		if (!result.ok) throw new Error(result.error);
		return { name, action, status: "connected" };
	}
	if (action !== "enable" && action !== "disable" && action !== "remove")
		throw new Error("This server cannot be imported here. Add the server directly in Settings.");
	const [writer, { userPath, projectPath, user, project }] = await Promise.all([
		loadOmpModule<ConfigWriterModule>(
			"pi-coding-agent/mcp/config-writer",
			action === "remove" ? "removeMCPServer" : "setMcpServerEnabled",
		),
		mcpFiles(cwd),
	]);
	if (action === "remove") {
		await writer.removeMCPServer(scope === "user" ? userPath : projectPath, name);
	} else {
		if (
			!Object.hasOwn(user.mcpServers ?? {}, name) &&
			!Object.hasOwn(project.mcpServers ?? {}, name) &&
			!user.disabledServers?.includes(name)
		)
			throw new Error(`Server "${name}" not found.`);
		await writer.setMcpServerEnabled({ userPath, projectPath, name, enabled: action === "enable" });
	}
	live.delete(name);
	return { name, action };
}

/** The one sign-in this worker runs. */
let active: { name: string; abort: AbortController } | undefined;

/**
 * A sign-in, then at once a live test with the stored token (`mcp.test`), so the answer and the next listing say
 * whether the server connects and with how many tools, instead of `disconnected, 0 tools` (#186).
 */
async function signIn(params: unknown) {
	const result = await signInOnce(params);
	if (result.ok !== true) return result;
	const tested = await test(params);
	return tested.ok
		? { ok: true, connected: true, toolCount: tested.toolCount }
		: { ok: true, connected: false, connectError: tested.error };
}

export async function projectMcpEnabled(settings: unknown): Promise<boolean> {
	const mcpSettings = await loadOmpModule<McpSettingsModule>(
		"pi-coding-agent/mcp/settings",
		"cfgMcpEnableProjectConfig",
	);
	return mcpSettings.cfgMcpEnableProjectConfig.get(settings);
}

async function signInOnce(params: unknown): Promise<{ ok?: boolean; error?: string; busy?: string }> {
	const cwd = cwdOf(params);
	const name = nameOf(params);
	if (!mcpAllowed(params, name)) return { ok: false, error: botScopeRefusal(name) };
	if (active) return { busy: active.name };
	const abort = new AbortController();
	active = { name, abort };
	try {
		const [reauth, settings, open] = await Promise.all([
			loadOmpModule<ReauthModule>(
				"pi-coding-agent/mcp/oauth-reauth",
				"findMcpServerForAuth",
				"reauthorizeMcpServer",
				"MCPOAuthCancelledError",
			),
			loadOmpModule<SettingsModule>("pi-coding-agent/config/settings", "Settings"),
			loadOmpModule<OpenModule>("pi-coding-agent/utils/open", "openPath"),
		]);
		const enableProjectConfig = await projectMcpEnabled(await settings.Settings.loadReadOnly({ cwd }));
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

type TestResult = { ok: true; toolNames: string[]; toolCount: number } | { ok: false; error: string };

/** A live connection to `config` and its `tools/list`, with stock's token handling. Never throws. */
async function connectAndList(
	cwd: string,
	label: string,
	config: ServerConfig,
	timeoutMs: number,
): Promise<TestResult> {
	try {
		const [manager, client] = await Promise.all([
			loadOmpModule<ManagerModule>("pi-coding-agent/mcp/manager", "MCPManager"),
			loadOmpModule<ClientModule>("pi-coding-agent/mcp/client", "connectToServer", "listTools", "disconnectServer"),
		]);
		const signal = AbortSignal.timeout(timeoutMs);
		return await withAuthStorage(async storage => {
			const prepare = new manager.MCPManager(cwd);
			prepare.setAuthStorage(storage);
			// Stock's own token handling: an expired access token is refreshed with the stored refresh token first.
			const resolved = await prepare.prepareConfig(config);
			const connection = await client.connectToServer(label, resolved, { signal, cwd, live: true });
			try {
				const tools = await client.listTools(connection, { signal });
				return { ok: true as const, toolNames: tools.map(tool => tool.name), toolCount: tools.length };
			} finally {
				await client.disconnectServer(connection).catch(() => {});
			}
		});
	} catch (error) {
		return { ok: false, error: errorText(error) };
	}
}

/** Never throws: every outcome rides `{ ok, error }`, like the bridge's `mcp_test`. A configured server's is kept. */
async function test(params: unknown): Promise<TestResult> {
	try {
		const cwd = cwdOf(params);
		const p = record(params);
		const named = typeof p.name === "string";
		if (named === (p.config !== undefined))
			return {
				ok: false,
				error: "Provide exactly one of `name` (configured server) or `config` (inline definition).",
			};
		if (typeof p.name === "string" && !mcpAllowed(params, p.name))
			return { ok: false, error: botScopeRefusal(p.name) };
		const config = named
			? await configuredServer(cwd, p.name as string)
			: (inputToServerConfig(p.config) as ServerConfig);
		if (!config) return { ok: false, error: `Server "${p.name}" not found.` };
		const result = await connectAndList(
			cwd,
			named ? (p.name as string) : `mcp_test_${Date.now()}`,
			config,
			TEST_TIMEOUT_MS,
		);
		if (named) remember(p.name as string, config, result);
		return result;
	} catch (error) {
		return { ok: false, error: errorText(error) };
	}
}

export const methods: HelperMethods = {
	"mcp.add": add,
	"mcp.action": action,
	"mcp.signIn": signIn,
	"mcp.signInCancel": signInCancel,
	"mcp.test": test,
	"mcp.refresh": refresh,
};

/** Beside the stock worker's serial queue: a sign-in waits on the person, a cancel must reach it meanwhile. */
export const UNQUEUED_METHODS: Readonly<Record<string, true>> = {
	"mcp.add": true,
	"mcp.signIn": true,
	"mcp.signInCancel": true,
	"mcp.test": true,
	"mcp.refresh": true,
};
