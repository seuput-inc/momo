/**
 * The app's own pages ask a tab things that belong to its computer, not to its conversation: omp's settings, skills,
 * hooks, context files and MCP servers, model roles and usage, the folder's directories and security scans, omp's
 * worktrees and update check. A tab on another backend (Claude Code, Codex CLI, Antigravity, a direct API) runs no omp
 * and no bridge, and its lane refuses every omp command (`unsupported_backend_command`), so these are answered here:
 * - by a ready omp tab of this computer (`ompTab`) in the tab's own folder, for what belongs to a folder (settings,
 *   skills and the rest read the folder's project files): never by an omp tab of another folder;
 * - else from disk, for the tab's folder: omp's own modules in the stock helper (`stock-helper/folder.ts`) read the
 *   same files a session would, with no session; the folder's directories are the tab's own folder;
 * - by any omp tab, else Momo's core, for what is the user's alone: usage (the core's ledger) and providers (the
 *   accounts registered in Momo, with their models);
 * - by this computer's omp CLI for the worktree list, its cleanup and the update check.
 * - by any omp tab, else main or the stock helper, for what is this computer's and needs no session: stock's speech
 *   models (else the person's speech service), omp's session pins, a take's cancel and a link's hover card;
 * - by the tab's own lane for the approval mode it enforces (`tools.approvalMode`), read and written.
 * - MCP changes (add, test, sign in) by an omp tab in its folder, else by the stock helper with stock's own modules
 *   (`stock-helper/mcp.ts`); a sign-in always by the helper, which opens the authorize page in this computer's
 *   browser and takes the loopback callback, since no omp of this tab presents it, and tests the server at once.
 *   Every live omp session then follows (`noteMcpChange`); a tab on another backend takes the change at its next
 *   turn (its backend reads the servers at each launch, and Antigravity and Codex reopen on a change).
 * - the MCP list with what the tab's own backend gets of it (`session`, the lane's `get_session_mcp`): whether each
 *   server reaches its agent, else why not, so a listing never reads as the omp session's (#186).
 * With omp not installed, a folder read is refused with `omp_unavailable` (not answered as "nothing here"), and the
 * update check says omp is not installed. A change needs a live omp to make it and is refused with `omp_required`.
 * Runs on the computer the tab runs on, so a paired device's view of a host's tab is answered by the host.
 */
import { accountDisplayIdentity, parseAccountsListResponse } from "../../shared/accounts";
import type {
	ModelInfo,
	ProviderInfo,
	ProvidersResult,
	RpcAgentWorktreeList,
	RpcCommand,
	RpcMcpServerInfo,
	RpcMcpServersResult,
	RpcOmpUpdateResult,
	RpcResponse,
	RpcSessionMcpResult,
	RpcWorkspaceDirectoriesResult,
} from "../../shared/rpc-types";
import { clearAgentWorktrees, listAgentWorktrees } from "../agent-worktrees";
import { noteMcpChange } from "../mcp-live";
import type { RpcClient } from "../rpc-client";
import { autopilotBranchStatus } from "./autopilot";
import { cancelTake, ompFact, ompLaunch, SPEECH_COMMANDS, speechWithoutOmp, webPeek } from "./misc";
import { LocalCommandError, type OmpRuntime } from "./types";

export interface AgentHostContext {
	lane(command: RpcCommand, timeoutMs?: number): Promise<RpcResponse>;
	/** The tab's folder. */
	cwd: string;
	/** A ready omp tab of this computer: one in `cwd` when there is one, else (unless `sameFolder`) any. */
	ompTab(sameFolder: boolean): Pick<RpcClient, "command"> | null;
	/** This computer's omp, or null when none is installed. */
	omp(): Promise<OmpRuntime | null>;
	/** This computer's stock helper (`stockHelperRequest`): rejects with `omp_unavailable` while omp is missing. */
	stock<T>(method: string, params: Record<string, unknown>, options?: { timeoutMs?: number }): Promise<T>;
	/** Momo's core (`core().call`), its `result`. */
	core<T>(method: string, params: Record<string, unknown>): Promise<T>;
}

type Answer = (command: RpcCommand, ctx: AgentHostContext) => Promise<unknown>;

interface Route {
	/** The user's alone (not a folder's): any omp tab may answer it, not only one in the tab's folder. */
	user?: true;
	/** The tab's own: answered here even with an omp tab in its folder, whose session is another one. */
	own?: true;
	/** Its answer with no omp tab to ask; none: a change, refused with `omp_required`. */
	answer?: Answer;
}

/** The folder's own answer from disk: the stock helper's `method` for the tab's folder, with the command's `keys`. */
function fromDisk(method: string, ...keys: string[]): Answer {
	return (command, ctx) => {
		const params: Record<string, unknown> = { cwd: ctx.cwd };
		for (const key of keys) params[key] = (command as Record<string, unknown>)[key];
		return ctx.stock(method, params);
	};
}

async function accountCatalog(ctx: AgentHostContext): Promise<ProvidersResult> {
	return registeredProviders(await ctx.core("accounts.list", {}));
}

/** Stock's sign-in waits on the person up to 5 minutes (`runMcpOAuthFlow`); the helper's answer comes after it. */
const MCP_SIGN_IN_TIMEOUT_MS = 6 * 60_000;
/** The helper's live test bounds itself at 30 s. */
const MCP_TEST_TIMEOUT_MS = 40_000;
/** The lane answers `get_session_mcp` from disk at once; a list never waits longer on it, and goes without it. */
const SESSION_MCP_WAIT_MS = 3_000;

function mcpName(command: RpcCommand): string {
	const name = (command as Record<string, unknown>).name;
	if (typeof name !== "string" || !name.trim())
		throw new LocalCommandError("MCP server name must be a non-empty string", "invalid_params");
	return name;
}

/** `mcp_add` without an omp tab: stock's writer into the folder's or the user's mcp.json. */
const mcpAdd: Answer = async (command, ctx) => {
	const name = mcpName(command);
	const { scope, config } = command as Record<string, unknown>;
	const result = await ctx.stock("mcp.add", { cwd: ctx.cwd, name, scope, config });
	noteMcpChange({ names: [name] });
	return result;
};

/** `mcp_reauth` for this tab: stock's sign-in in the helper, the same answers as the bridge's (`oauth_busy`). */
const mcpSignIn: Answer = async (command, ctx) => {
	const name = mcpName(command);
	const result = await ctx.stock<{ busy?: string; ok?: boolean; error?: string }>(
		"mcp.signIn",
		{ cwd: ctx.cwd, name },
		{ timeoutMs: MCP_SIGN_IN_TIMEOUT_MS },
	);
	if (typeof result.busy === "string")
		throw new LocalCommandError(
			`MCP OAuth reauthorization already in progress for "${result.busy}". Complete or cancel it before starting another.`,
			"oauth_busy",
		);
	if (result.ok === true) noteMcpChange({ names: [name] });
	return result;
};

/** Each listed server with what the tab's own backend gets of it (`session`). */
export function withSessionMcp(listing: RpcMcpServersResult, own: RpcSessionMcpResult): RpcMcpServersResult {
	// An answer of another shape (an older lane or helper) leaves the list as it is.
	if (!Array.isArray(listing?.servers) || !Array.isArray(own?.servers) || typeof own.backend !== "string")
		return listing;
	const byName = new Map(own.servers.map(server => [server.name, server]));
	return {
		...listing,
		servers: listing.servers.map((server): RpcMcpServerInfo => {
			const session = byName.get(server.name);
			return session ? { ...server, session: { ...session, backend: own.backend } } : server;
		}),
	};
}

const ROUTES: Record<string, Route> = {
	autopilot_branch_status: { own: true, answer: autopilotBranchStatus },
	get_settings_schema: { answer: fromDisk("folder.settingsSchema") },
	get_settings: { answer: fromDisk("folder.settings", "paths") },
	set_setting: {},
	get_skills: { answer: fromDisk("folder.skills") },
	get_skill_detail: { answer: fromDisk("folder.skillDetail", "name") },
	set_skill_enabled: {},
	manage_skill: {},
	get_hooks: { answer: fromDisk("folder.hooks") },
	get_context_files: { answer: fromDisk("folder.contextFiles") },
	get_mcp_servers: { answer: fromDisk("folder.mcpServers") },
	mcp_add: { answer: mcpAdd },
	mcp_test: {
		answer: (command, ctx) => {
			const { name, config } = command as Record<string, unknown>;
			return ctx.stock("mcp.test", { cwd: ctx.cwd, name, config }, { timeoutMs: MCP_TEST_TIMEOUT_MS });
		},
	},
	mcp_reauth: { own: true, answer: mcpSignIn },
	mcp_reauth_cancel: {
		own: true,
		answer: (command, ctx) => ctx.stock("mcp.signInCancel", { name: mcpName(command) }),
	},
	// The roles a session resolves from its models; with no session there are none to show.
	get_model_roles: { answer: async () => ({ roles: [] }) },
	get_model_role_metadata: { answer: async () => ({ roles: [] }) },
	set_model_role: {},
	get_directories: {
		own: true,
		answer: async (_command, ctx) =>
			({ directories: [{ path: ctx.cwd, primary: true }] }) satisfies RpcWorkspaceDirectoriesResult,
	},
	get_security_dashboard: { answer: fromDisk("folder.securityDashboard") },
	get_security_scan: { answer: fromDisk("folder.securityScan", "scanId") },
	get_usage: { user: true, answer: (_command, ctx) => ctx.core("usage.reports", {}) },
	get_providers: { user: true, answer: (_command, ctx) => accountCatalog(ctx) },
	get_available_models: {
		own: true,
		answer: async (_command, ctx) => {
			const { models, discoveryStates, refreshPending, generation } = await accountCatalog(ctx);
			return { models, discoveryStates, refreshPending, generation };
		},
	},
	// omp's pins file is the user's: any omp tab writes it, else the stock helper with omp's own lock.
	set_session_pinned: {
		user: true,
		answer: (command, ctx) =>
			ctx.stock("sessions.setPinned", {
				sessionId: (command as Record<string, unknown>).sessionId,
				pinned: (command as Record<string, unknown>).pinned === true,
			}),
	},
	// Main's own: the person's speech service and a link's hover card need no omp.
	transcribe_cancel: { own: true, answer: command => cancelTake(command) },
	web_peek: { own: true, answer: command => webPeek(command) },
	// Stock's speech models are this computer's, not a session's: any omp tab runs them, else the person's speech
	// service where one is chosen (`speechWithoutOmp`).
	...Object.fromEntries(
		[...SPEECH_COMMANDS].map(type => [
			type,
			{ user: true, answer: command => speechWithoutOmp(command) } satisfies Route,
		]),
	),
};

/** The omp CLI's own answers, which need no session: this computer's omp runs them in the tab's folder. */
const CLI: Record<string, (omp: OmpRuntime | null, cwd: string) => Promise<unknown>> = {
	get_agent_worktrees: async (omp, cwd) =>
		omp ? listAgentWorktrees(ompLaunch({ omp }, "worktrees"), cwd) : ({ entries: [] } satisfies RpcAgentWorktreeList),
	clear_agent_worktrees: async (omp, cwd) =>
		omp ? clearAgentWorktrees(ompLaunch({ omp }, "worktrees"), cwd) : { removed: 0, failed: 0, results: [] },
	get_omp_update: async (omp, cwd) => (omp ? ompFact("omp.checkUpdate", { omp, cwd }) : ompNotInstalled()),
};

/**
 * The providers of the accounts registered in Momo, with each one's cached models: what a session would list. Each row
 * names the account that serves it (`accountId`), so a `set_model` of it (the picker, `momo_session_open`'s model) runs
 * on that account's backend: `google/…` on Antigravity, `openai-codex/…` on Codex, never `claude_code/<that id>`.
 */
export function registeredProviders(raw: unknown): ProvidersResult {
	const providers = new Map<string, ProviderInfo>();
	const models = new Map<string, ModelInfo & { accountId: string }>();
	// A ready account's models and status win over a signed-out sibling of the same provider.
	const accounts = parseAccountsListResponse(raw)
		.accounts.filter(account => account.enabled)
		.sort((a, b) => Number(b.status.state === "ready") - Number(a.status.state === "ready"));
	for (const account of accounts) {
		const ready = account.status.state === "ready";
		for (const model of account.cachedModels) {
			const key = `${model.provider}/${model.id}`;
			if (models.has(key)) continue;
			models.set(key, {
				provider: model.provider,
				id: model.id,
				name: model.name,
				accountId: account.id,
				...(model.subProvider ? { subProvider: model.subProvider } : {}),
				...(model.reasoning !== undefined ? { reasoning: model.reasoning } : {}),
				...(model.contextWindow != null ? { contextWindow: model.contextWindow } : {}),
			});
			const provider = providers.get(model.provider);
			if (provider) provider.modelCount++;
			else
				providers.set(model.provider, {
					id: model.provider,
					name: model.provider,
					authenticated: ready,
					account: accountDisplayIdentity(account, accounts),
					loginAvailable: false,
					disabled: false,
					modelCount: 1,
				});
		}
	}
	return {
		providers: [...providers.values()],
		models: [...models.values()],
		discoveryStates: [],
		refreshPending: false,
		generation: 0,
	};
}

function ompNotInstalled(): RpcOmpUpdateResult {
	return {
		installed: false,
		currentVersion: "",
		latestVersion: "",
		updateAvailable: false,
		checkedAt: new Date().toISOString(),
		distribution: "system",
		installStrategy: "omp-update",
	};
}

function answered(command: RpcCommand, data: unknown): RpcResponse {
	return { id: command.id, type: "response", command: command.type, success: true, data };
}

function refused(command: RpcCommand, error: string, code: string): RpcResponse {
	return { id: command.id, type: "response", command: command.type, success: false, error, code };
}

function settle(command: RpcCommand, data: Promise<unknown>): Promise<RpcResponse> {
	return data.then(
		value => answered(command, value),
		(error: unknown) =>
			refused(command, error instanceof Error ? error.message : String(error), errorCode(error) ?? "failed"),
	);
}

/** True for a command this module answers for a tab on another backend. */
export function isAgentHostCommand(type: string): boolean {
	return type in ROUTES || type in CLI;
}

/** The answer to `command` for a tab on another backend, or undefined when it is the tab's own (its lane answers). */
export function agentHostCommand(
	command: RpcCommand,
	ctx: AgentHostContext,
	timeoutMs?: number,
): Promise<RpcResponse> | undefined {
	const type = command.type;
	const cli = CLI[type];
	if (cli)
		return settle(
			command,
			ctx.omp().then(omp => cli(omp, ctx.cwd)),
		);
	const route = ROUTES[type];
	if (!route) return undefined;
	const approval = "tools.approvalMode";
	// The lane enforces and owns this setting even when an OMP tab shares its folder.
	if (command.type === "set_setting" && command.path === approval) return undefined;
	if (command.type === "get_settings" && (!command.paths?.length || command.paths.includes(approval))) {
		if (command.paths?.every(path => path === approval) && command.paths.length) return undefined;
		const folder = { ...command, paths: command.paths?.filter(path => path !== approval) };
		const tab = ctx.ompTab(true);
		return Promise.all([
			tab ? tab.command(folder, timeoutMs) : settle(folder, fromDisk("folder.settings", "paths")(folder, ctx)),
			ctx.lane({ ...command, paths: [approval] }, timeoutMs),
		]).then(([other, own]) => {
			if (!own.success) return own;
			if (!other.success) return other;
			type Settings = { values?: Record<string, unknown>; provenance?: Record<string, unknown> };
			const host = other.data as Settings;
			const lane = own.data as Settings;
			return answered(command, {
				...host,
				values: { ...host?.values, ...lane.values },
				provenance: { ...host?.provenance, ...lane.provenance },
			});
		});
	}
	if (type === "get_mcp_servers") {
		const tab = ctx.ompTab(true);
		const listing = tab ? tab.command(command, timeoutMs) : settle(command, (route.answer as Answer)(command, ctx));
		const own = ctx
			.lane({ type: "get_session_mcp" }, Math.min(timeoutMs ?? SESSION_MCP_WAIT_MS, SESSION_MCP_WAIT_MS))
			.catch(() => undefined);
		return Promise.all([listing, own]).then(([list, lane]) =>
			list.success && lane?.success && list.data && lane.data
				? answered(command, withSessionMcp(list.data as RpcMcpServersResult, lane.data as RpcSessionMcpResult))
				: list,
		);
	}
	const tab = route.own ? null : ctx.ompTab(route.user !== true);
	if (tab) return tab.command(command, timeoutMs);
	if (route.answer) return settle(command, route.answer(command, ctx));
	return Promise.resolve(
		refused(
			command,
			"This changes omp's own settings, and no omp session runs in this folder. Open an omp session to change it.",
			"omp_required",
		),
	);
}

function errorCode(error: unknown): string | undefined {
	const code = (error as { code?: unknown } | null)?.code;
	return typeof code === "string" ? code : undefined;
}
