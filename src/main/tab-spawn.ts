/**
 * SPAWN_TAB decision logic, extracted from ipc.ts so the refusal contracts
 * are directly testable without an Electron runtime. The handler stays a
 * thin shell: the caller's window + this call.
 *
 * Three refusal codes, mirroring the F-OWN shape:
 * - `owned` — the session file is already attached to a tab (double-attach).
 * - `kind-mismatch` — the payload's requested kind disagrees with the file's
 *   stamped kind (I3: reject, never degrade). When the payload omits `kind`,
 *   the file's kind wins instead of refusing.
 * - `folder-missing` — a stored session opens in the folder its file records
 *   (stock's header cwd), whatever folder the caller is in; when that folder
 *   is gone it is refused (`folder`) instead of opening anywhere else. Stock
 *   would relocate a removed worktree's session into the launch folder, the
 *   repository's main checkout (v0.46.0 reopened one there).
 *
 * When a paired web device's window is involved (the caller or the owner),
 * an owned session is not refused: the caller's window views the owner's tab
 * (`attached`). Between Electron windows the owner keeps it and is focused.
 *
 * A session a paired device's tab runs on THIS computer (LocalHostServices,
 * `hosted`) is viewed too: the window gets that tab's omp as a hosted view
 * (`attached`), never a second omp on the file.
 *
 * A payload `device` opens the tab on a paired host: the session file, its
 * kind and the cwd are the host's, so they are looked up there, and the cwd
 * is left for the host to canonicalize.
 *
 * A closed CLI tab (Claude, Codex, Antigravity, a direct API) reopens on the session its backend keeps, not on a
 * stock file: its `sessionPath` is the backend's conversation id (an Antigravity journal's `momo-pending-…` id
 * included), which the stock index cannot read (`nativeCliResume`). Ownership still applies; its folder is the one
 * its resume handle records, refused when gone like a stock file's. On a paired host the backend and handle ride the
 * host's `tab.open`, which checks them and the folder there.
 *
 * A paired host's conversation id with no handle (its row for a tab one of its windows runs on another backend) names
 * no stock file either: the host's `tab.open` resolves it to the tab that holds it there (a view), the one it closed
 * for this device, or refuses it (`session_not_open`), so no file kind or folder is looked up for it. This computer's
 * own such id is looked up as a stock file, which the stock worker refuses.
 *
 * A chat tab is a full agent outside any project: whatever the caller's
 * folder, it always runs in the GUI-owned default workspace (the host's for
 * a remote tab), exactly like an explicit `defaultWorkspace` request.
 */

import { parseIpcAgentBackendId } from "../shared/agent-backend-channels";
import type { SavedWorktree } from "../shared/disk-care";
import { codedError } from "../shared/ipc-error-codes";
import type { IpcSavedFolder, IpcSpawnTabPayload, IpcSpawnTabResult, SessionKind } from "../shared/ipc-types";
import { isChatWorkspace } from "../shared/momo-paths";
import { isNativeSessionId, nativeCliResume } from "../shared/native-session";
import { isOrchestrationRole } from "../shared/orchestration";
import { isIssuedWslSessionRef, isWslSessionRef, requireFileSession } from "../shared/wsl-session-ref";
import { canonicalCwd, directoryExists } from "./canonical-cwd";
import type { SessionIndex } from "./session-index";
import type { SidecarPool } from "./sidecar-pool";
import type { SidecarLike } from "./sidecar-types";
import { nextSnowflake } from "./snowflake";
import { type ClientWindow, isWebWindow } from "./web/client-window";

/** Where a stored session belongs and whether it can open there (`sessionFolderState`). */
export interface SessionFolderState {
	/** The folder its file records, or null when it records none. */
	folder: string | null;
	/** The recorded folder is gone (after a restore that was asked for, if any). */
	missing: boolean;
	/** With `missing`: disk care saved that folder before removing it. */
	saved: IpcSavedFolder | null;
}

/** What `sessionFolderState` reads: this computer's session index and saved worktrees. */
export interface SessionFolderSources {
	recordedCwd(sessionPath: string): Promise<string | null>;
	savedWorktrees?: SpawnTabDeps["savedWorktrees"];
}

/**
 * The folder a stored session opens in, read on the computer that holds its file: this one for a local open, a paired
 * host for its own (`sessions.folder` in remote/host-services.ts), so a device's open follows the same rule. A failed
 * read throws (never "none recorded"); `restore` puts back a folder disk care saved before saying it is missing.
 */
export async function sessionFolderState(
	sources: SessionFolderSources,
	sessionPath: string,
	restore: boolean,
): Promise<SessionFolderState> {
	requireFileSession(sessionPath);
	const folder = await sources.recordedCwd(sessionPath);
	if (!folder) return { folder: null, missing: false, saved: null };
	if (await directoryExists(folder)) return { folder, missing: false, saved: null };
	// Not knowing whether disk care saved it (its store not read yet) still refuses: only the offer is missing.
	const saved = (await sources.savedWorktrees?.find(folder).catch(() => null)) ?? null;
	if (saved && restore) {
		await sources.savedWorktrees?.restore(saved.id);
		if (await directoryExists(folder)) return { folder, missing: false, saved: null };
	}
	return {
		folder,
		missing: true,
		saved: saved ? { id: saved.id, branch: saved.branch, removedAt: saved.removedAt } : null,
	};
}

/** Host-side lookups for a tab on a paired device. */
export interface SpawnTabRemote {
	kindFor(device: string, sessionPath: string): Promise<SessionKind>;
	defaultWorkspace(device: string): Promise<string>;
	/** `sessionFolderState` on that host; rejects on a host too old to answer, whose own `tab.open` still refuses. */
	sessionFolder?(device: string, sessionPath: string, restore: boolean): Promise<SessionFolderState>;
}

export type SpawnTabDeps = {
	sidecarPool: Pick<SidecarPool, "sessionOwner" | "acquire" | "attachViewer" | "acquireHostedView">;
	sessionIndex: Pick<SessionIndex, "kindFor" | "recordedCwd"> & Partial<Pick<SessionIndex, "nativeResume">>;
	/**
	 * The caller's cwd when its tab runs on `device` (undefined = this
	 * machine), else null; a local spawn then falls back to the app's initial cwd.
	 */
	fallbackCwd: (device: string | undefined) => string | null;
	/** The app's initial cwd, for a local spawn with no caller cwd. */
	initialCwd: () => string | Promise<string>;
	/** GUI-owned Work workspace, created on demand. */
	defaultWorkspace: () => string | Promise<string>;
	remote: SpawnTabRemote;
	/**
	 * Test hook (env `MOMO_TEST_VIEWER_WINDOWS=1`): any window, not only a paired web device's, views a
	 * session another window holds. It lets the two-window e2e run on Electron windows.
	 */
	anyWindowViews?: boolean;
	/** The tabs this computer runs for paired devices: a view of the one holding a session, else null. */
	hosted?: {
		viewSession(sessionPath: string): SidecarLike | null;
		claimCatalog?<T>(claim: () => Promise<T>): Promise<T>;
		catalogLane?(ref: string): Promise<{ owner?: { local?: string; lane: { ownerRef: string } }; path: string }>;
	};
	/** Worktrees disk care saved before removing them (`disk/saved-worktrees.ts`): what a gone folder can come back from. */
	savedWorktrees?: {
		/** The saved record of exactly that folder, if disk care took it. */
		find(folder: string): Promise<Pick<SavedWorktree, "id" | "branch" | "removedAt"> | null>;
		restore(id: string): Promise<unknown>;
	};
};

export async function spawnTabForWindow(
	deps: SpawnTabDeps,
	win: ClientWindow,
	payload: IpcSpawnTabPayload,
	opener?: string,
	reservedTabId?: string,
): Promise<IpcSpawnTabResult | null> {
	const ref = payload?.sessionPath;
	if (
		!payload.device &&
		typeof ref === "string" &&
		(ref.startsWith("momo-live:") || ref.startsWith("momo-journal:")) &&
		deps.hosted?.claimCatalog
	) {
		return deps.hosted.claimCatalog(() => spawn(deps, win, payload, opener, reservedTabId));
	}
	return spawn(deps, win, payload, opener, reservedTabId);
}
async function spawn(
	deps: SpawnTabDeps,
	win: ClientWindow,
	payload: IpcSpawnTabPayload,
	opener?: string,
	reservedTabId?: string,
): Promise<IpcSpawnTabResult | null> {
	const device = typeof payload?.device === "string" && payload.device ? payload.device : undefined;
	let sessionPath = typeof payload?.sessionPath === "string" && payload.sessionPath ? payload.sessionPath : undefined;
	if (!device && sessionPath && (sessionPath.startsWith("momo-live:") || sessionPath.startsWith("momo-journal:"))) {
		const selection = await deps.hosted?.catalogLane?.(sessionPath);
		const lane = selection?.owner;
		if (selection) sessionPath = selection.path;
		if (!lane && sessionPath.startsWith("momo-live:"))
			throw codedError("session_not_open", "This session has ended.");
		if (lane?.local) {
			if (deps.sidecarPool.attachViewer(win, lane.local)) return { tabId: lane.local, attached: true };
			throw codedError("session_not_open", "This session has ended.");
		}
		if (lane) {
			const view = deps.hosted?.viewSession(lane.lane.ownerRef);
			if (!view) throw codedError("session_not_open", "This session has ended.");
			const tabId = reservedTabId ?? nextSnowflake();
			if (deps.sidecarPool.acquireHostedView(win, tabId, view, sessionPath)) return { tabId, attached: true };
			view.dispose();
			return null;
		}
	}
	const closedCatalogJournal = !device && !!sessionPath?.startsWith("momo-journal:");
	if (closedCatalogJournal && sessionPath) {
		const journal = await deps.sessionIndex.nativeResume?.(sessionPath);
		if (!journal) throw codedError("session_not_open", "This conversation is available as read-only history.");
		payload = { ...payload, backend: journal.backend, resumeHandle: journal.resumeHandle };
		sessionPath = journal.resumeHandle.nativeId;
	}
	const registeredGuest = sessionPath !== undefined && isWslSessionRef(sessionPath);
	let kind: SessionKind = payload?.kind === "chat" ? "chat" : "agent";
	let home: string | undefined;
	// A backend this build does not know is refused, never handed on: the core would start an OMP session instead.
	const backend = payload?.backend === undefined ? undefined : parseIpcAgentBackendId(payload.backend);
	if (payload?.backend !== undefined && !backend)
		throw codedError("invalid_agent_backend", "Unknown agent backend for this tab.");
	/** A stored local chat's own chats folder (`~/momo/chats` or an older Momo's `~/.omp/work`). */
	let chatHome: string | undefined;
	// A closed non-OMP tab's conversation id with its handle: on a paired device, its host checks the same again.
	const cliResume = sessionPath ? nativeCliResume(backend, payload.resumeHandle, sessionPath) : null;
	// A conversation id asked to reopen on a non-OMP backend with a handle that does not name it (another backend, another
	// conversation, an unsafe folder) is refused here; read as a stock session it would open a new OMP session instead.
	if (
		sessionPath &&
		!cliResume &&
		backend &&
		backend.kind !== "omp" &&
		payload.resumeHandle !== undefined &&
		isNativeSessionId(sessionPath)
	)
		throw codedError("invalid_agent_backend", "The resume handle does not name this conversation.");
	const held = (sessionPath: string): IpcSpawnTabResult | null | undefined => {
		// F-OWN first: a live owner wins over every other consideration.
		const owner = closedCatalogJournal ? null : deps.sidecarPool.sessionOwner(sessionPath, device);
		if (owner) {
			const callerId = win.webContents.id;
			const shared =
				owner.winId !== callerId &&
				(deps.anyWindowViews === true || isWebWindow(callerId) || isWebWindow(owner.winId));
			if (shared && deps.sidecarPool.attachViewer(win, owner.tabId)) return { tabId: owner.tabId, attached: true };
			return { tabId: null, ownerTabId: owner.tabId, ownerWinId: owner.winId, refusal: "owned" };
		}
		const view = device || closedCatalogJournal ? null : (deps.hosted?.viewSession(sessionPath) ?? null);
		if (view) {
			// Agent and chat sessions never convert, here either.
			if (payload?.kind !== undefined && payload.kind !== view.kind) {
				view.dispose();
				return { tabId: null, refusal: "kind-mismatch" };
			}
			const tabId = nextSnowflake();
			if (deps.sidecarPool.acquireHostedView(win, tabId, view, sessionPath)) return { tabId, attached: true };
			view.dispose();
			return null;
		}
		return undefined;
	};
	if (sessionPath) {
		const result = held(sessionPath);
		if (result !== undefined) return result;
	}
	if (cliResume) {
		// Its backend keeps the conversation: no stock file to read a kind or folder from. A paired host checks its own
		// folder (`tab.open`), as it does a stored session's.
		if (cliResume.cwd) {
			if (!device && !(await directoryExists(cliResume.cwd)))
				return { tabId: null, refusal: "folder-missing", folder: cliResume.cwd };
			if (kind !== "chat") home = cliResume.cwd;
		}
	} else if (device && sessionPath && (isNativeSessionId(sessionPath) || isIssuedWslSessionRef(sessionPath))) {
		// No handle reopens it: the host's `tab.open` names the tab that holds it there, with its kind (the payload's,
		// from that host's row). It has no stock file there to read a kind or folder from.
	} else if (sessionPath) {
		// Older peers can interpret a missing file as a new conversation.
		if (device) requireFileSession(sessionPath);
		// F-KIND: the file's stamped kind is authoritative. Refuse a mismatched
		// explicit request; defer to the file when the payload omits kind.
		const fileKind = device
			? await deps.remote.kindFor(device, sessionPath)
			: await deps.sessionIndex.kindFor(sessionPath);
		if (payload?.kind !== undefined && fileKind !== kind) {
			return { tabId: null, refusal: "kind-mismatch" };
		}
		kind = fileKind;
		// A stored agent session runs where its file says, never where the caller happens to be: read on the computer
		// that holds the file. A host too old to answer a plain lookup still refuses a gone folder in its own
		// `tab.open`; a restore that fails or outlasts its wait opens nothing (its worktree may be half put back).
		if (registeredGuest) {
			// Only the host catalog can choose this folder. A missing record cannot fall back to the caller's cwd.
			const folder = await deps.sessionIndex.recordedCwd(sessionPath);
			if (!folder) throw codedError("wsl_session_unavailable", "No host record for this WSL session.");
			if (!(await directoryExists(folder))) return { tabId: null, refusal: "folder-missing", folder };
			home = folder;
		} else if (kind === "chat") {
			// A chat an older Momo ran in `~/.omp/work` reopens there, where its files and tool history are; a new chat
			// and any other stored one run in `~/momo/chats`.
			const recorded = device ? null : await deps.sessionIndex.recordedCwd(sessionPath);
			if (recorded && isChatWorkspace(recorded, await deps.defaultWorkspace()) && (await directoryExists(recorded)))
				chatHome = recorded;
		} else {
			const restore = payload.restoreSaved === true;
			const asked = device ? deps.remote.sessionFolder?.(device, sessionPath, restore) : undefined;
			const state = device
				? restore
					? await asked
					: await asked?.catch(() => null)
				: await sessionFolderState(
						{ recordedCwd: path => deps.sessionIndex.recordedCwd(path), savedWorktrees: deps.savedWorktrees },
						sessionPath,
						restore,
					);
			if (state?.missing)
				return {
					tabId: null,
					refusal: "folder-missing",
					...(state.folder ? { folder: state.folder } : {}),
					...(state.saved ? { saved: state.saved } : {}),
				};
			if (!device && state?.folder) home = state.folder;
		}
	}
	const requested = typeof payload?.cwd === "string" && payload.cwd.length > 0 ? payload.cwd : undefined;
	const neutral = (payload.defaultWorkspace === true && !registeredGuest) || kind === "chat";
	// A host's paths are canonicalized by the host; with no explicit or
	// same-device caller cwd, a remote tab opens in the host's Work workspace.
	const callerCwd = deps.fallbackCwd(device);
	const cwd = device
		? neutral
			? await deps.remote.defaultWorkspace(device)
			: (home ?? requested ?? callerCwd ?? (await deps.remote.defaultWorkspace(device)))
		: canonicalCwd(
				neutral
					? (chatHome ?? (await deps.defaultWorkspace()))
					: (home ?? requested ?? callerCwd ?? (await deps.initialCwd())),
			);
	// Folder, backend and remote probes above can yield to an open by another viewer.
	if (sessionPath) {
		const result = held(sessionPath);
		if (result !== undefined) return result;
	}
	const tabId = reservedTabId ?? nextSnowflake();
	// A no-path tab is an explicit New Tab action. It must start empty even
	// when the CLI's persistent autoResume setting is enabled for the project.
	const task = typeof payload?.task === "string" && payload.task ? payload.task : undefined;
	const explicitRole = payload?.role;
	const role = isOrchestrationRole(explicitRole) ? explicitRole : opener ? ("worker" as const) : undefined;
	return deps.sidecarPool.acquire(
		cwd,
		win,
		tabId,
		sessionPath,
		kind,
		payload?.worktree,
		!sessionPath,
		payload?.placeholder === true && !sessionPath,
		false,
		undefined,
		device,
		task || opener || role || payload.background
			? {
					task,
					opener,
					role,
					...(!sessionPath && payload.workerRoute ? { workerRoute: payload.workerRoute } : {}),
					...(payload.background ? { background: true } : {}),
				}
			: undefined,
		undefined,
		backend,
		cliResume ? payload.resumeHandle : undefined,
	)
		? neutral
			? { tabId, cwd }
			: { tabId }
		: null;
}

/**
 * Where `sessions.openNewWindow` starts a session's window, and with which kind (`spawnWindow`; the window's omp must
 * spawn with its session's kind). A stored session's kind is its file's and it runs in the folder its file records,
 * both read on the computer that holds it; a chat runs in the default workspace. A paired host's conversation id names
 * no file there (a host row's child on another backend): it keeps the caller's kind and its host's `tab.open` resolves
 * it, as `spawnTabForWindow` leaves it, so a host is never asked a file kind or folder of it (a v0.7.4 host refuses).
 */
export async function newWindowSession(
	deps: Pick<SpawnTabDeps, "sessionIndex" | "initialCwd" | "defaultWorkspace" | "remote" | "savedWorktrees">,
	target: {
		sessionPath?: string;
		device?: string;
		kind?: SessionKind;
		/** The project asked for, used unless the session's file names its own. */
		cwd?: string;
		/** The caller's folder on `device`, else null. */
		callerCwd: string | null;
	},
): Promise<{ cwd: string; kind: SessionKind | undefined }> {
	const { sessionPath, device } = target;
	const hostNative = device !== undefined && sessionPath !== undefined && isNativeSessionId(sessionPath);
	const kind: SessionKind | undefined = !sessionPath
		? undefined
		: hostNative
			? target.kind === "chat"
				? "chat"
				: "agent"
			: device
				? await deps.remote.kindFor(device, sessionPath)
				: await deps.sessionIndex.kindFor(sessionPath);
	const remoteWork = (host: string) => deps.remote.defaultWorkspace(host);
	// A chat runs outside any project, in the default workspace.
	const cwd =
		kind === "chat"
			? device
				? await remoteWork(device)
				: await deps.defaultWorkspace()
			: (target.cwd ?? target.callerCwd ?? (device ? await remoteWork(device) : await deps.initialCwd()));
	// Its boot switch_session runs in the window's omp, which stock refuses for a session recorded in another folder: a
	// stored session's window starts where its file says (spawnTabForWindow's rule), never elsewhere.
	const folder =
		sessionPath && kind !== "chat" && !hostNative
			? device
				? await deps.remote.sessionFolder?.(device, sessionPath, false).catch(() => null)
				: await sessionFolderState(
						{ recordedCwd: path => deps.sessionIndex.recordedCwd(path), savedWorktrees: deps.savedWorktrees },
						sessionPath,
						false,
					)
			: null;
	if (folder?.missing)
		throw codedError(
			"session_folder_missing",
			`The folder this session belongs in no longer exists: ${folder.folder}`,
		);
	return { cwd: folder?.folder ?? cwd, kind };
}
