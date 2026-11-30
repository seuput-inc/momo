/**
 * Contract for GUI-side ("local") RPC commands: commands the GUI renderer sends
 * that stock omp does not implement. The sidecar's dispatcher answers them in
 * the main process instead of forwarding them to omp.
 */
import type { LeftProcesses } from "../../../resources/gui-bridge/restart-core";
import type { WorktreeWaitFrame } from "../../shared/rpc-types";
import type { SessionProcessHandle } from "../session-processes";

/** The user's installed omp CLI, resolved and version-checked once. */
export interface OmpRuntime {
	/** Absolute path to the omp executable (or `.cmd` shim on Windows). */
	bin: string;
	/** PATH used to resolve this install. Injected runtimes that only implement `run` have no native launcher. */
	basePath?: string;
	/** `omp --version` semver, e.g. `18.6.1`. */
	version: string;
	/** Run a short-lived `omp …` subcommand to completion. Never rejects on a non-zero exit; rejects on spawn failure or timeout. */
	run(
		args: string[],
		opts?: { cwd?: string; input?: string; timeoutMs?: number; env?: Record<string, string> },
	): Promise<{ code: number; stdout: string; stderr: string }>;
}

/**
 * Main-side client of the gui-bridge extension running inside the sidecar: each request goes through the tab's lane
 * in the core, which owns the socket (`SidecarManager`'s relay). The frames the bridge pushes reach main as the tab's
 * frames, in order with omp's own.
 */
export interface BridgeClient {
	/** Call a bridge method; rejects with the bridge's error message, or when disconnected. */
	request<T = unknown>(method: string, params?: unknown, options?: { timeoutMs?: number }): Promise<T>;
	readonly connected: boolean;
}

export interface LocalCommandContext {
	/** The sidecar's current working directory. */
	cwd: string;
	/** Registered account id bound to this sidecar, when running under an isolated/registered account. */
	accountId?: string;
	/** Owning tab ID for this sidecar, when attached to a tab/hosted tab. */
	tabId?: string;
	/** This sidecar's own account selection, for a cross-account switch to roll back to (R11 P1-7). */
	currentSelection?: () => {
		accountId?: string;
		backend?: import("../../shared/ipc-types").IpcAgentBackendId;
		model?: string;
		subProvider?: string | null;
	};
	/** Applies a resolved account/model switch onto this sidecar (used by cross-account `set_model`). */
	applyAccountSelection?: (selection: {
		accountId: string;
		backend: import("../../shared/ipc-types").IpcAgentBackendId;
		model?: string | null;
		subProvider?: string | null;
		env?: Record<string, string>;
		reopen?: boolean;
		preserveSession?: boolean;
		initialHistory?: Array<{ role: string; content: string }>;
	}) => boolean;
	/** Snapshots compact conversation history before a reopening account switch. */
	snapshotHistoryForSwitch?: (
		timeoutMs?: number,
	) => Promise<{ ok: true; history: Array<{ role: string; content: string }> } | { ok: false; error: string }>;
	/** Waits for replacement lane settlement (`ready` vs `error`/`waiting`/timeout). */
	waitForSwitchSettlement?: (timeoutMs?: number) => Promise<{ ok: boolean; error?: string }>;
	/** Detaches a bound account if an initial launch fails and rolls back to empty state. */
	invalidateAccount?: (accountId: string) => boolean;
	/** Live session file, when the session is persisted. */
	sessionFile?: string;
	omp: OmpRuntime;
	/** Forward to the stock sidecar; resolves with response.data, rejects with Error(response.error). */
	send<T = unknown>(command: { type: string; [k: string]: unknown }): Promise<T>;
	bridge: BridgeClient;
	worktreeWait?(frame: WorktreeWaitFrame): void;
	/**
	 * What the session's commands left running across the last relaunch, once this launch ended what of it had no
	 * reader of its output; absent for a tab that took over nothing (`SessionProcesses`' handle `leftover`).
	 */
	leftProcesses?(): Promise<LeftProcesses | undefined>;
	/** The tab's processes on this computer and what they listen on (`SessionProcesses`' handle); absent without a tag. */
	processes?: Pick<SessionProcessHandle, "ports" | "endPort">;
}

/** The returned value becomes `response.data`; a throw becomes `success: false` with the error message. */
export type LocalHandler = (
	command: { type: string; id?: string; [k: string]: unknown },
	ctx: LocalCommandContext,
) => Promise<unknown>;

/** Throw from a handler to fail with a machine-readable `response.code`. */
export class LocalCommandError extends Error {
	constructor(
		message: string,
		readonly code: string,
	) {
		super(message);
		this.name = "LocalCommandError";
	}
}
