/**
 * The app's own pages ask a tab things that belong to its computer, not to its conversation: omp's settings, skills,
 * model roles and usage, the folder's directories and security scans, omp's worktrees and update check. A tab on
 * another backend (Claude Code, Codex CLI, Antigravity, a direct API) runs no omp and no bridge, and its lane refuses
 * every omp command (`unsupported_backend_command`), so these are answered here instead:
 * - by a ready omp tab of this computer (`ompTab`): the tab's own folder's first, any folder's for omp's user-wide
 *   settings, skills, roles and usage, only the same folder's for what belongs to a folder;
 * - by this computer's omp CLI, when installed, for the worktree list and the update check;
 * - else with the empty answer the page shows as "nothing here" (no omp settings, no skills, no scans), and the update
 *   check says omp is not installed. A change needs an omp to make it and is refused with `omp_required`.
 * Runs on the computer the tab runs on, so a paired device's view of a host's tab is answered by the host.
 */
import type { RpcAgentWorktreeList, RpcCommand, RpcOmpUpdateResult, RpcResponse } from "../../shared/rpc-types";
import { listAgentWorktrees } from "../agent-worktrees";
import type { RpcClient } from "../rpc-client";
import { ompFact, ompLaunch } from "./misc";
import type { OmpRuntime } from "./types";

export interface AgentHostContext {
	/** The tab's folder. */
	cwd: string;
	/** A ready omp tab of this computer: one in `cwd` when there is one, else (unless `sameFolder`) any. */
	ompTab(sameFolder: boolean): Pick<RpcClient, "command"> | null;
	/** This computer's omp, or null when none is installed. */
	omp(): Promise<OmpRuntime | null>;
}

interface Route {
	/** Only an omp tab in the same folder answers it. */
	folder?: true;
	/** What it answers with no omp tab to ask; none: a change, refused with `omp_required`. */
	empty?: (ctx: AgentHostContext) => unknown;
}

const ROUTES: Record<string, Route> = {
	get_settings_schema: { empty: () => ({ entries: [], tabs: [] }) },
	get_settings: { empty: () => ({ values: {} }) },
	set_setting: {},
	get_skills: { empty: () => ({ skills: [] }) },
	get_skill_detail: {},
	set_skill_enabled: {},
	manage_skill: {},
	get_model_roles: { empty: () => ({ roles: [] }) },
	get_model_role_metadata: { empty: () => ({ roles: [] }) },
	set_model_role: {},
	get_usage: { empty: () => ({ reports: [] }) },
	get_directories: { folder: true, empty: () => ({ directories: [] }) },
	get_security_dashboard: {
		folder: true,
		empty: ctx => ({ enabled: false, modelReady: false, repositoryRoot: ctx.cwd, scans: [], operations: [] }),
	},
	get_security_scan: { folder: true },
};

/** The omp CLI's own answers, which need no session: this computer's omp runs them in the tab's folder. */
const CLI: Record<string, (omp: OmpRuntime | null, cwd: string) => Promise<unknown>> = {
	get_agent_worktrees: async (omp, cwd) =>
		omp ? listAgentWorktrees(ompLaunch({ omp }, "worktrees"), cwd) : ({ entries: [] } satisfies RpcAgentWorktreeList),
	get_omp_update: async (omp, cwd) => (omp ? ompFact("omp.checkUpdate", { omp, cwd }) : ompNotInstalled()),
};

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
		return ctx
			.omp()
			.then(omp => cli(omp, ctx.cwd))
			.then(
				data => answered(command, data),
				(error: unknown) =>
					refused(command, error instanceof Error ? error.message : String(error), errorCode(error) ?? "failed"),
			);
	const route = ROUTES[type];
	if (!route) return undefined;
	const tab = ctx.ompTab(route.folder === true);
	if (tab) return tab.command(command, timeoutMs);
	if (route.empty) return Promise.resolve(answered(command, route.empty(ctx)));
	return Promise.resolve(
		refused(
			command,
			"This changes omp's own settings, and no omp session runs on this computer. Open an omp session to change it.",
			"omp_required",
		),
	);
}

function errorCode(error: unknown): string | undefined {
	const code = (error as { code?: unknown } | null)?.code;
	return typeof code === "string" ? code : undefined;
}
