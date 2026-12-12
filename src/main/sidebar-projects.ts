/** Main's synchronous mirror and session-index inputs for the core's sidebar project service. */
import * as path from "node:path";
import { isDeepStrictEqual } from "node:util";
import { inBotRoot } from "../shared/bot-row-owners";
import { codedError } from "../shared/ipc-error-codes";
import type { SessionInfo } from "../shared/ipc-types";
import { chatWorkspaces } from "../shared/momo-paths";
import type { ProfilesState } from "../shared/profiles";
import type { AutopilotRun, WorktreeKind } from "../shared/project-origin";
import {
	parseSidebarProjects,
	type SidebarLayout,
	type SidebarLayoutChange,
	type SidebarProjectsRequest,
	type SidebarProjectsState,
	sameProjectPath,
} from "../shared/sidebar-projects";
import { isChatSession } from "../shared/sidebar-rows";
import { directoryExists } from "./canonical-cwd";
import { core } from "./core/process";
import { readProjectOrigin } from "./local/git/origin";
import type { SidebarLayoutSight } from "./prefs-store";
import type { RuntimeLogReport } from "./runtime-log-core";

/** How long the list waits after the session index last changed before it looks for new folders. */
export const SIDEBAR_PROJECTS_SYNC_DELAY_MS = 1_500;

export type SidebarProjectsSession = Pick<
	SessionInfo,
	"id" | "path" | "cwd" | "kind" | "botChatId" | "created" | "messageCount" | "title" | "firstMessage"
>;

export interface SidebarProjectsDeps {
	botsRoot?: string;
	read: () => unknown;
	write: (state: SidebarProjectsState) => void;
	/** This computer's stored sessions; null while they cannot be read (no usable omp yet), never taken as none. */
	sessions: () => Promise<readonly SidebarProjectsSession[] | null>;
	/** The no-project Work workspace: its sessions are the sidebar's chats, never a project's. */
	defaultWorkspace: () => string;
	/** Resolve real aliases only for a fixture that uses the filesystem. Synthetic folders keep their spelling. */
	canonical?: (cwd: string) => string;
	/** The project a folder belongs to (a linked worktree's main checkout, else the folder), null when it is gone. */
	projectOf?: (cwd: string) => Promise<string | null>;
	/** Whether a listed project's folder is still there (a missing one stays listed, dimmed). */
	exists?: (path: string) => Promise<boolean>;
	/** What a linked worktree folder is, by its branch (an agent's, an Autopilot run's, any other); null when unknown. */
	worktreeKindOf?: (cwd: string) => Promise<WorktreeKind | null>;
	/** The Autopilot run a linked worktree's branch names, null for any other folder. */
	autopilotRunOf?: (cwd: string) => Promise<AutopilotRun | null>;
	/** The worktrees this computer's own tabs are bound to (folder, branch, main checkout): a run git cannot read yet. */
	worktreeBindings?: () => ReadonlyArray<{ path: string; branch: string; baseCwd: string }>;
	/**
	 * The session files of the tab whose scratch folder `folder` is or lies in (`SessionScratch.sessionsOf`); null for
	 * any other folder. A session an agent opened there (a test tab) is a row of that tab's project, never a project.
	 */
	scratchSessions?: (folder: string) => readonly string[] | null;
	/** The projects the person pinned on this computer: one only sessions brought in stays while pinned. */
	pinned?: () => readonly string[];
	/**
	 * The stored layout as this list sees it, and a peer's change to it scoped the same way: only the visible slots of
	 * an order move (`PrefsStore.sidebarLayout` / `updateSidebarLayout`).
	 */
	layout?: {
		read(sight: SidebarLayoutSight): SidebarLayout;
		write(sight: SidebarLayoutSight, change: SidebarLayoutChange): void;
	};
	onState: (state: SidebarProjectsState) => void;
	/**
	 * The list seen from the active local profile (the core's `profiles.view`, which also gives the active profile any
	 * listed project nobody owns yet): the projects another profile owns. Null when it cannot be read: the last answer
	 * stays.
	 */
	profileView?: (paths: string[], worktrees: Record<string, string>) => Promise<{ foreign: string[] } | null>;
	/**
	 * A project leaving the list lets go of its profile (the core's `profiles.release`), so an emptied profile can be
	 * deleted and another profile can list the folder: `active` when the person removed it (refused with
	 * `profile_project_foreign` for another profile's), `ended` when its last session ended (whoever owns it).
	 */
	profileRelease?: (paths: string[], scope: "active" | "ended") => Promise<void>;
	now?: () => number;
}

async function sidebarFolder(cwd: string) {
	return (await core().call<{ linkedRoot: string | null } | null>("fs.sidebarFolder", { cwd })).result;
}

/**
 * The main checkout a linked worktree's `.git` file points at (`gitdir: <main>/.git/worktrees/<name>`), read without git:
 * a git that could not answer (not installed yet, slow at startup on Windows) once listed every agent worktree as a
 * project of its own (the user's report, 23 Oct 2026: a paired Windows host's section was a column of `gui-agent-…`).
 */
export async function linkedWorktreeRoot(cwd: string): Promise<string | null> {
	return (await sidebarFolder(path.resolve(cwd)))?.linkedRoot ?? null;
}

/** A linked worktree names its main checkout; any other folder is its own project; a folder that is gone, none. */
export async function projectOfFolder(cwd: string): Promise<string | null> {
	const origin = await readProjectOrigin(cwd);
	if (origin?.worktree) return (await directoryExists(cwd)) ? origin.root : null;
	const folder = await sidebarFolder(cwd);
	return folder ? (folder.linkedRoot ?? cwd) : null;
}

type Sources = Pick<
	SidebarProjectsDeps,
	"botsRoot" | "read" | "sessions" | "defaultWorkspace" | "worktreeBindings" | "scratchSessions" | "onState"
>;

type Action = SidebarProjectsRequest | { action: "profilesChanged" | "layoutChanged" };

abstract class ProjectClient {
	protected current: SidebarProjectsState;
	#ownerFolders = new Set<string>();
	#timer: NodeJS.Timeout | undefined;
	#running: Promise<void> | null = null;
	#again = false;
	protected disposed = false;

	constructor(protected readonly sources: Sources) {
		this.current = parseSidebarProjects(sources.read());
		delete this.current.layout;
		if (sources.botsRoot) this.current.botsRoot = sources.botsRoot;
	}

	state(): SidebarProjectsState {
		return this.current;
	}

	protected roots() {
		return { chats: chatWorkspaces(this.sources.defaultWorkspace()), botsRoot: this.sources.botsRoot };
	}

	/** The index and pool are main's. No project request or layout mutation crosses this read. */
	async listKnown() {
		const rows = await this.sources.sessions().catch(() => null);
		const sessions =
			rows?.map(({ id, path, cwd, kind, botChatId, created, messageCount, title, firstMessage }) => ({
				id,
				path,
				cwd,
				kind,
				botChatId,
				created,
				messageCount,
				title,
				firstMessage,
			})) ?? null;
		const owners = [...this.#ownerFolders];
		const scratch: Record<string, readonly string[]> = Object.create(null);
		if (this.sources.scratchSessions) {
			const folders = new Set([
				...owners,
				...(sessions?.map(row => row.cwd) ?? Object.keys(this.current.worktrees)),
				...this.current.projects.map(p => p.path),
			]);
			for (const folder of folders) {
				const files = this.sources.scratchSessions(folder);
				if (files) scratch[folder] = files;
			}
		}
		const bindings = Object.fromEntries((this.sources.worktreeBindings?.() ?? []).map(b => [b.path, b.branch]));
		return { sessions, owners, scratch, bindings };
	}

	observeOwnerSessions(rows: readonly SessionInfo[]): void {
		const workspace = this.sources.defaultWorkspace();
		const folders = new Set(
			rows
				.filter(
					row =>
						(row.catalogHistory || row.ownerStatus) &&
						row.cwd &&
						!row.botChatId &&
						!inBotRoot(row.cwd, this.sources.botsRoot) &&
						!isChatSession(row, workspace),
				)
				.map(row => row.cwd),
		);
		if (folders.size === this.#ownerFolders.size && [...folders].every(cwd => this.#ownerFolders.has(cwd))) return;
		this.#ownerFolders = folders;
		this.schedule();
	}

	schedule(): void {
		if (this.disposed || this.#timer) return;
		this.#timer = setTimeout(() => {
			this.#timer = undefined;
			void this.sync();
		}, SIDEBAR_PROJECTS_SYNC_DELAY_MS);
		this.#timer.unref?.();
	}

	async sync(): Promise<void> {
		if (this.#running) {
			this.#again = true;
			return this.#running;
		}
		this.#running = (async () => {
			do {
				this.#again = false;
				await this.command({ action: "get" }).catch(() => undefined);
			} while (this.#again && !this.disposed);
		})().finally(() => {
			this.#running = null;
		});
		return this.#running;
	}

	dispose(): void {
		this.disposed = true;
		clearTimeout(this.#timer);
	}

	abstract command(request: Action): Promise<SidebarProjectsState>;
	async profilesChanged(): Promise<void> {
		await this.command({ action: "profilesChanged" });
	}
	layoutChanged(): void {
		void this.command({ action: "layoutChanged" }).catch(() => undefined);
	}
}

interface Update {
	state: SidebarProjectsState | null;
	profiles: ProfilesState | null;
	prefs: boolean;
	log: RuntimeLogReport | null;
}

interface LocalSources extends Sources {
	userData: string;
	file: string;
	onProfiles(state: ProfilesState): void;
	onPrefs(): void;
	log(report: RuntimeLogReport): void;
}

/** The desktop, phone and host link share this core instance, including after a core restart. */
export class LocalSidebarProjects extends ProjectClient {
	readonly #unsubscribe: (() => void)[];
	constructor(sources: LocalSources) {
		super(sources);
		const attach = () => {
			void core()
				.call("sidebarProjects.attach", {
					userData: sources.userData,
					file: sources.file,
					roots: this.roots(),
					list: this.current,
				})
				.catch(() => undefined);
		};
		this.#unsubscribe = [
			core().on("sidebarProjects.changed", data => {
				const { state, profiles, prefs, log } = data as Update;
				if (log) sources.log(log);
				if (prefs) sources.onPrefs();
				if (profiles) sources.onProfiles(profiles);
				if (state) {
					this.current = state;
					sources.onState(state);
				}
			}),
			core().on("ready", attach),
		];
		attach();
	}

	async command(request: Action): Promise<SidebarProjectsState> {
		const catalog =
			request.action === "layout" || (request.action === "get" && !request.registeredOnly)
				? await this.listKnown()
				: undefined;
		return (await core().call<SidebarProjectsState>("sidebarProjects.command", { request, catalog })).result;
	}

	override dispose(): void {
		super.dispose();
		for (const off of this.#unsubscribe) off();
	}
}

/** An isolated client for the parity suites' in-memory stores and synthetic folders.
 * Production uses LocalSidebarProjects above. Both use the same Rust list transition. */
export class SidebarProjects extends ProjectClient {
	#sessions: readonly SidebarProjectsSession[] = [];
	constructor(private readonly deps: SidebarProjectsDeps) {
		super(deps);
	}

	async add(path: string): Promise<void> {
		await this.command({ action: "add", path });
	}
	async remove(path: string): Promise<void> {
		await this.command({ action: "remove", path });
	}

	#sight(): SidebarLayoutSight {
		const workspace = this.deps.defaultWorkspace();
		return {
			projects: this.current.projects.map(p => p.path),
			removed: this.current.removed,
			worktrees: this.current.worktrees,
			sessions: this.#sessions.map(row => ({ ...row, chat: isChatSession(row, workspace) })),
		};
	}

	async #folders(paths: Set<string>, removed: readonly string[]) {
		const real = this.deps.canonical ?? ((path: string) => path);
		const aliases = Object.fromEntries(
			[...paths, ...removed]
				.map(path => [path, real(path)] as const)
				.filter(([path, canonical]) => path !== canonical),
		);
		const candidates = new Set([...paths].map(real));
		const deps = this.deps;
		const projects: Record<string, string | null> = Object.create(null);
		const kinds: Record<string, WorktreeKind> = Object.create(null);
		const runs: Record<string, AutopilotRun> = Object.create(null);
		const missing: string[] = [];
		for (const path of candidates) {
			const root = await (deps.projectOf ?? projectOfFolder)(path);
			projects[path] = root;
			if (root && root !== path) {
				const kind = await deps.worktreeKindOf?.(path);
				const run = await deps.autopilotRunOf?.(path);
				if (kind) kinds[path] = kind;
				if (run) runs[path] = run;
			}
		}
		for (const path of new Set([...candidates, ...Object.values(projects)])) {
			if (path && !(await (deps.exists ?? directoryExists)(path))) missing.push(path);
		}
		return { projects, kinds, runs, missing, aliases };
	}

	async command(request: Action): Promise<SidebarProjectsState> {
		const deps = this.deps;
		const before = this.current;
		const read = request.action === "get" && !request.registeredOnly;
		const catalog = read || request.action === "layout" ? await this.listKnown() : undefined;
		if (catalog) this.#sessions = catalog.sessions ?? [];
		if (request.action === "layout") {
			if (!deps.layout) throw new Error("Sidebar layout is unavailable");
			if (!catalog?.sessions) throw new Error("The host session list is unavailable");
			deps.layout.write(this.#sight(), request.change);
		}
		const { layout, foreign, botsRoot, ...list } = before;
		const candidates = new Set(
			read
				? [
						...list.projects.map(p => p.path),
						...this.#sessions.map(row => row.cwd),
						...(catalog?.owners ?? []),
						...Object.keys(list.worktrees),
					]
				: request.action === "add"
					? [request.path, ...list.projects.map(p => p.path)]
					: [],
		);
		const { result: next } = await core().call<{
			list: SidebarProjectsState;
			claim: string | null;
			remove: string | null;
			ended: string[];
		}>("sidebarProjects.plan", {
			list,
			request,
			roots: this.roots(),
			catalog: catalog ?? {},
			folders: await this.#folders(candidates, candidates.size ? list.removed : []),
			pinned: deps.pinned?.() ?? [],
			foreign: foreign ?? [],
			now: (deps.now ?? Date.now)(),
		});
		if (next.claim) {
			const path = next.claim;
			const view = await deps.profileView?.([path], {}).catch(() => null);
			if (view?.foreign.some(f => sameProjectPath(f, path)))
				throw codedError("profile_project_foreign", `${path} belongs to another profile`);
		}
		if (next.remove) await deps.profileRelease?.([next.remove], "active");
		if (this.disposed) return before;
		if (!isDeepStrictEqual(list, next.list)) deps.write(next.list);
		if (next.ended.length) await deps.profileRelease?.(next.ended, "ended").catch(() => undefined);
		const view = await deps
			.profileView?.(
				next.list.projects.map(p => p.path),
				next.list.worktrees,
			)
			.catch(() => null);
		const hidden = view?.foreign.sort() ?? foreign;
		this.current = { ...next.list, ...(botsRoot && { botsRoot }), ...(hidden?.length && { foreign: hidden }) };
		if (deps.layout) this.current.layout = deps.layout.read(this.#sight());
		if (isDeepStrictEqual(before, this.current)) this.current = before;
		if (request.action === "profilesChanged" || before !== this.current) deps.onState(this.current);
		return this.current;
	}
}
