/**
 * This computer's sidebar project list (contract `src/shared/sidebar-projects.ts`): the folders the person opened or
 * added, and every folder this computer's sessions ran in. A project the person opened or added outlives its last
 * session; one only sessions brought in (`by: "sessions"`) leaves with it, unless pinned. Kept in main because a
 * paired device reads and edits it too (`host.projects.command`), whether or not a window here is open.
 *
 * Sessions bring their folder in by themselves: `sync` runs once at start (which also lists every folder that had
 * sessions before the list existed) and again after the session index changes. A folder the person removed stays out
 * until they open it again (`add`); a removed project's sessions are not touched.
 *
 * Local profiles (`src/shared/profiles.ts`) split the list: the core says which listed projects another profile owns
 * (`profileView`), and the state names them in `foreign`, so every window hides them with their sessions. The stored
 * list stays whole, so a profile switch shows them again without reading anything back. Only the active profile's
 * projects are added or removed here (another profile's is refused as `profile_project_foreign`, by any spelling of its
 * folder), and a project that leaves the list lets go of its profile (`profileRelease`).
 */

import * as path from "node:path";
import { inBotRoot } from "../shared/bot-row-owners";
import { codedError } from "../shared/ipc-error-codes";
import type { SessionInfo } from "../shared/ipc-types";
import {
	type AutopilotRun,
	autopilotRunOf,
	isMomoWorktreeFolder,
	MOMO_WORKTREE_FOLDER,
	pathBaseName,
	type WorktreeKind,
} from "../shared/project-origin";
import type { SidebarPrefs } from "../shared/sidebar-prefs";
import {
	parseSidebarProjects,
	type SidebarLayout,
	type SidebarLayoutChange,
	type SidebarProject,
	type SidebarProjectsRequest,
	type SidebarProjectsState,
	sameProjectPath,
} from "../shared/sidebar-projects";
import { canonicalCwd, directoryExists } from "./canonical-cwd";
import { core } from "./core/process";
import { readProjectOrigin } from "./local/git/origin";
import { sessionKey } from "./session-scratch";
import { SidebarLayoutScope } from "./sidebar-layout";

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
	/** The project a folder belongs to (a linked worktree's main checkout, else the folder), null when it is gone. */
	projectOf?: (cwd: string) => Promise<string | null>;
	/** Whether a listed project's folder is still there (a missing one stays listed, dimmed). */
	exists?: (path: string) => Promise<boolean>;
	/**
	 * Where stock puts a project's worktrees and the repo hash it names them by (`gui-<name>-<hash7>`): a removed
	 * worktree's project is read off its folder name when no pass saw the folder while it was there. Null when unknown.
	 */
	worktreeLocation?: (project: string) => Promise<{ root: string; hash: string } | null>;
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
	layout?: {
		read(): SidebarPrefs;
		write(change: SidebarLayoutChange): void;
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

/** A linked worktree's kind by its branch (git's answer, cached by `readProjectOrigin`); null for any other folder. */
async function worktreeKindOfFolder(cwd: string): Promise<WorktreeKind | null> {
	return (await readProjectOrigin(cwd))?.worktree?.kind ?? null;
}

/** The Autopilot run a linked worktree's branch names (its own, or one of its children's); null for any other folder. */
async function autopilotRunOfFolder(cwd: string): Promise<AutopilotRun | null> {
	return autopilotRunOf((await readProjectOrigin(cwd))?.worktree?.branch ?? null);
}

export class SidebarProjects {
	readonly #deps: SidebarProjectsDeps;
	readonly #projectOf: (cwd: string) => Promise<string | null>;
	readonly #kindOf: (cwd: string) => Promise<WorktreeKind | null>;
	readonly #runOf: (cwd: string) => Promise<AutopilotRun | null>;
	readonly #now: () => number;
	#state: SidebarProjectsState;
	/** Listed projects another local profile owns (never stored with the list). */
	#foreign: string[] = [];
	#sessions: readonly SidebarProjectsSession[] = [];
	#layout: SidebarLayout | undefined;
	/**
	 * What each session folder resolved to while it was there: whether a folder is a linked worktree does not change,
	 * and a worktree removed since still names the project it was cut from.
	 */
	readonly #resolved = new Map<string, string | null>();
	/** Each project's worktree root and repo hash, once known. */
	readonly #locations = new Map<string, { root: string; hash: string }>();
	#timer: NodeJS.Timeout | undefined;
	#running: Promise<void> | null = null;
	#again = false;
	#disposed = false;

	constructor(deps: SidebarProjectsDeps) {
		this.#deps = deps;
		this.#projectOf = deps.projectOf ?? projectOfFolder;
		this.#kindOf = deps.worktreeKindOf ?? worktreeKindOfFolder;
		this.#runOf = deps.autopilotRunOf ?? autopilotRunOfFolder;
		this.#now = deps.now ?? Date.now;
		this.#state = parseSidebarProjects(deps.read());
		delete this.#state.layout;
	}

	state(): SidebarProjectsState {
		const state = this.#foreign.length > 0 ? { ...this.#state, foreign: this.#foreign } : this.#state;
		if (!this.#layout && !this.#deps.botsRoot) return state;
		return {
			...state,
			...(this.#layout && { layout: this.#layout }),
			...(this.#deps.botsRoot && { botsRoot: this.#deps.botsRoot }),
		};
	}

	/** The active profile changed or a project moved between profiles: read the view again and tell every window. */
	async profilesChanged(): Promise<void> {
		await this.#refreshProfiles(true);
	}

	async #refreshProfiles(announce = false): Promise<void> {
		const view = this.#deps.profileView;
		if (!view || this.#disposed) return;
		const answer = await view(
			this.#state.projects.map(entry => entry.path),
			this.#state.worktrees,
		).catch(() => null);
		if (!answer || this.#disposed) return;
		const foreign = [...answer.foreign].sort();
		if (!announce && JSON.stringify(foreign) === JSON.stringify(this.#foreign)) return;
		this.#foreign = foreign;
		this.#publish(true);
	}

	/** Recompute on a local preference change or a session-list change, even when the project list stayed put. */
	layoutChanged(): void {
		this.#publish(false);
	}

	#publish(projectsChanged: boolean): void {
		const layout = this.#deps.layout;
		if (layout) {
			const prefs = layout.read();
			const next = this.#scope(prefs).read(prefs);
			if (!projectsChanged && JSON.stringify(this.#layout) === JSON.stringify(next)) return;
			this.#layout = next;
		} else if (!projectsChanged) return;
		this.#deps.onState(this.state());
	}

	#scope(prefs: SidebarPrefs): SidebarLayoutScope {
		return new SidebarLayoutScope(this.#state, this.#sessions, this.#deps.defaultWorkspace(), prefs.agentHidden);
	}

	async command(request: SidebarProjectsRequest): Promise<SidebarProjectsState> {
		if (request.action === "add") await this.add(request.path);
		else if (request.action === "remove") await this.remove(request.path);
		else if (request.action === "layout") {
			const layout = this.#deps.layout;
			if (!layout) throw new Error("Sidebar layout is unavailable");
			const sessions = await this.#deps.sessions();
			if (!sessions) throw new Error("The host session list is unavailable");
			this.#sessions = sessions;
			const prefs = layout.read();
			layout.write(this.#scope(prefs).change(request.change, prefs));
			this.layoutChanged();
		}
		// A read also notices a session folder or a project folder that went (or came back) since the last pass.
		else await this.sync();
		await this.#refreshProfiles();
		return this.state();
	}

	/**
	 * The person opened or added a folder: it is listed (its project, for a worktree) as theirs, removed or not before.
	 * It is listed by its real path, as every tab's cwd is (`canonical-cwd.ts`): a folder reached through a symlink
	 * (`/tmp` for `/private/tmp` on macOS) would otherwise list a second group beside its sessions' (v0.7.4).
	 */
	async add(asked: string): Promise<void> {
		this.#realPaths();
		const path = asked ? canonicalCwd(asked) : asked;
		if (!path || inBotRoot(path, this.#deps.botsRoot) || path === this.#deps.defaultWorkspace()) return;
		const project = (await this.#projectOf(path)) ?? path;
		if (project === this.#deps.defaultWorkspace()) return;
		// Another local profile's project stays that profile's: adding it here would show nothing. The core is asked too
		// (its view gives a folder nobody owns to the active profile): one this list no longer names may still be
		// another profile's.
		this.#refuseForeign(project);
		const view = await this.#deps.profileView?.([project], {}).catch(() => null);
		if (view?.foreign.some(foreign => sameProjectPath(foreign, project)))
			throw codedError("profile_project_foreign", `${project} belongs to another profile`);
		const entry = this.#state.projects.find(listed => listed.path === project);
		if (entry && !entry.by && !this.#state.removed.includes(project)) return;
		this.#commit({
			projects: entry
				? this.#state.projects.map(listed =>
						listed === entry ? { path: listed.path, addedAt: listed.addedAt } : listed,
					)
				: [...this.#state.projects, { path: project, addedAt: this.#now() }],
			removed: this.#state.removed.filter(removed => removed !== project),
		});
	}

	/**
	 * "Remove from sidebar": no file and no session is touched. Only the active profile's project: a window or a paired
	 * device still showing one that moved to another profile is refused, never obeyed. The active profile lets go of it
	 * first, so the list never drops a project the core still counts.
	 */
	async remove(path: string): Promise<void> {
		this.#refuseForeign(path);
		if (!this.#state.projects.some(entry => entry.path === path) && this.#state.removed.includes(path)) return;
		await this.#deps.profileRelease?.([path], "active");
		this.#refuseForeign(path);
		this.#commit({
			projects: this.#state.projects.filter(entry => entry.path !== path),
			removed: [...this.#state.removed.filter(entry => entry !== path), path],
		});
	}

	#refuseForeign(path: string): void {
		if (this.#foreign.some(foreign => sameProjectPath(foreign, path)))
			throw codedError("profile_project_foreign", `${path} belongs to another profile`);
	}

	/** The session index changed: look for new folders once it has been quiet a moment. */
	schedule(): void {
		if (this.#disposed || this.#timer) return;
		this.#timer = setTimeout(() => {
			this.#timer = undefined;
			void this.sync();
		}, SIDEBAR_PROJECTS_SYNC_DELAY_MS);
		this.#timer.unref?.();
	}

	/** Lists every folder sessions ran in that is neither listed nor removed. One pass at a time; a call meanwhile reruns it. */
	async sync(): Promise<void> {
		if (this.#running) {
			this.#again = true;
			return this.#running;
		}
		this.#running = (async () => {
			do {
				this.#again = false;
				await this.#syncOnce().catch(() => undefined);
				await this.#refreshProfiles();
			} while (this.#again && !this.#disposed);
		})().finally(() => {
			this.#running = null;
		});
		return this.#running;
	}

	dispose(): void {
		this.#disposed = true;
		clearTimeout(this.#timer);
		this.#timer = undefined;
	}

	async #syncOnce(): Promise<void> {
		this.#realPaths();
		const workspace = this.#deps.defaultWorkspace();
		const sessions = await this.#deps.sessions();
		this.#sessions = sessions ?? [];
		// Each folder once, with its newest session's start: that is where it sorts until a session there sorts it.
		const newest = new Map<string, number>();
		for (const session of sessions ?? []) {
			// A file stock wrote before the first message is no conversation yet (the sidebar's `sessionHasContent`).
			const content = session.messageCount > 0 || Boolean(session.title?.trim() || session.firstMessage?.trim());
			if (
				session.botChatId ||
				inBotRoot(session.cwd, this.#deps.botsRoot) ||
				session.kind === "chat" ||
				session.cwd === workspace ||
				!session.cwd ||
				!content
			)
				continue;
			const created = Date.parse(session.created);
			newest.set(session.cwd, Math.max(newest.get(session.cwd) ?? 0, Number.isNaN(created) ? 0 : created));
		}
		const cwdOf = new Map((sessions ?? []).map(session => [sessionKey(session.path), session.cwd]));
		const found = new Map<string, number>();
		// A linked worktree's folder → its project: a paired device groups the host's sessions by it (git runs here). A
		// removed worktree keeps naming its project, so a session of it a tab still holds is a row of that project there.
		const worktrees: Record<string, string> = {};
		// What each live one is: a paired device folds an agent worktree's sessions into their project as this computer does.
		const worktreeKinds: Record<string, WorktreeKind> = {};
		// Which Autopilot run each live autopilot worktree belongs to: a device groups a run's children under its row.
		const autopilotRuns: Record<string, AutopilotRun> = {};
		// Session folders that are gone: a paired device places their sessions by `sidebarRows`, as this computer's does.
		const gone: string[] = [];
		const exists = this.#deps.exists ?? directoryExists;
		for (const [cwd, created] of newest) {
			const known = this.#resolved.get(cwd);
			// A folder seen before is asked again only once it is gone: a worktree removed while this app runs (disk care,
			// a landed child) left a project here that the next pass must not keep listing as there.
			const project = known != null && (await exists(cwd)) ? known : await this.#projectOfFolder(cwd, cwdOf);
			// A gone folder may come back (a restored worktree): asked again next pass.
			if (project !== null) this.#resolved.set(cwd, project);
			if (project === null) {
				gone.push(cwd);
				const was =
					(known != null && known !== cwd ? known : undefined) ??
					this.#state.worktrees[cwd] ??
					(await this.#projectByRepoHash(cwd, [...found.keys()]));
				if (was !== undefined && was !== workspace) worktrees[cwd] = was;
				continue;
			}
			if (project === workspace) continue;
			if (project !== cwd) {
				worktrees[cwd] = project;
				const kind = await this.#kindOf(cwd);
				if (kind) worktreeKinds[cwd] = kind;
				// Git's reading of the branch, else the branch of the tab bound to this folder: a worktree being made is not
				// readable yet, and the host's own sidebar falls back to that binding the same way.
				const bound = this.#deps.worktreeBindings?.().find(binding => binding.path === cwd);
				const run = (await this.#runOf(cwd)) ?? autopilotRunOf(bound?.branch ?? null);
				if (run) autopilotRuns[cwd] = run;
			}
			found.set(project, Math.max(found.get(project) ?? 0, created));
		}
		if (this.#disposed) return;
		// A listed folder that is a linked worktree (listed by a pass whose git could not tell) gives way to its project.
		const moved = new Map<string, string>();
		for (const { path: listedPath, missing } of this.#state.projects) {
			if (missing) continue;
			let project = this.#resolved.get(listedPath);
			if (project === undefined) {
				project = await this.#projectOfFolder(listedPath, cwdOf);
				this.#resolved.set(listedPath, project);
			}
			if (project && project !== listedPath && project !== workspace) moved.set(listedPath, project);
		}
		for (const [from, to] of moved) {
			worktrees[from] = to;
			found.set(
				to,
				Math.max(found.get(to) ?? 0, this.#state.projects.find(entry => entry.path === from)?.addedAt ?? 0),
			);
		}
		if (this.#disposed) return;
		// A project only sessions brought in leaves with its last one, unless pinned. One with no recorded origin (an older
		// Momo listed it) may be the person's, so it stays. Never on a list that could not be read.
		const pinned = new Set(this.#deps.pinned?.() ?? []);
		const ended = new Set(
			sessions === null
				? []
				: this.#state.projects
						.filter(entry => entry.by === "sessions" && !moved.has(entry.path) && !found.has(entry.path))
						.filter(entry => !pinned.has(entry.path))
						.map(entry => entry.path),
		);
		for (const entry of this.#state.projects) if (inBotRoot(entry.path, this.#deps.botsRoot)) ended.add(entry.path);
		const listed = new Set(this.#state.projects.filter(entry => !moved.has(entry.path)).map(entry => entry.path));
		const added: SidebarProject[] = [];
		for (const [path, addedAt] of found) {
			if (listed.has(path) || this.#state.removed.includes(path)) continue;
			added.push({ path, addedAt: addedAt || this.#now(), by: "sessions" });
		}
		await this.#checkFolders(added, ended, worktrees, worktreeKinds, autopilotRuns, moved, gone.sort());
	}

	/**
	 * A folder's project. A tab's scratch folder, or a folder inside it, belongs to the project of the session that
	 * tab ran (the newest one known that worked outside the scratch root); with no such session it is the Work
	 * workspace, so never a project of its own.
	 */
	async #projectOfFolder(cwd: string, cwdOf: ReadonlyMap<string, string>): Promise<string | null> {
		const owners = this.#deps.scratchSessions?.(cwd);
		if (!owners) return this.#projectOf(cwd);
		for (const file of [...owners].reverse()) {
			const owner = cwdOf.get(sessionKey(file));
			if (owner && !this.#deps.scratchSessions?.(owner)) return this.#projectOf(owner);
		}
		return this.#deps.defaultWorkspace();
	}

	/**
	 * The project a gone Momo worktree folder was cut from, by its name: stock names each worktree
	 * `<root>/gui-<name>-<hash7>` with its repository's hash, so the listed project (or one found this pass) whose
	 * worktree root is the folder's parent and whose hash is the folder's own is it. Undefined when none is.
	 */
	async #projectByRepoHash(cwd: string, found: readonly string[]): Promise<string | undefined> {
		const hash = MOMO_WORKTREE_FOLDER.exec(pathBaseName(cwd))?.[2];
		const location = this.#deps.worktreeLocation;
		if (!hash || !location) return undefined;
		const parent = path.resolve(path.dirname(cwd));
		const candidates = new Set([
			...this.#state.projects.filter(entry => !entry.missing).map(entry => entry.path),
			...found,
		]);
		for (const project of candidates) {
			let known = this.#locations.get(project);
			if (!known) {
				const read = await location(project).catch(() => null);
				// Unknown (omp not ready yet): asked again next pass.
				if (!read) continue;
				known = read;
				this.#locations.set(project, read);
			}
			if (known.hash === hash && path.resolve(known.root) === parent) return project;
		}
		return undefined;
	}

	/**
	 * Marks each listed project whose folder is gone (and unmarks one that came back); commits with `added` in and
	 * `ended` out.
	 */
	async #checkFolders(
		added: readonly SidebarProject[],
		ended: ReadonlySet<string>,
		worktrees: Record<string, string>,
		worktreeKinds: Record<string, WorktreeKind>,
		autopilotRuns: Record<string, AutopilotRun>,
		moved: ReadonlyMap<string, string>,
		gone: readonly string[],
	): Promise<void> {
		const exists = this.#deps.exists ?? directoryExists;
		const before = this.#state;
		const kept = before.projects.filter(entry => !moved.has(entry.path) && !ended.has(entry.path));
		const checked = (
			await Promise.all(
				[...kept, ...added].map(async ({ path, addedAt, by }): Promise<SidebarProject> => {
					const entry: SidebarProject = { path, addedAt, ...(by ? { by } : {}) };
					return (await exists(path)) ? entry : { ...entry, missing: true };
				}),
			)
		)
			// A checkout Momo made (`gui-<name>-<hash7>`) that is gone was a worktree, never a project: it leaves.
			.filter(entry => !(entry.missing && isMomoWorktreeFolder(entry.path)));
		// Something else changed the list meanwhile: the next pass checks again.
		if (this.#disposed || this.#state !== before) return;
		const changed =
			added.length > 0 ||
			ended.size > 0 ||
			moved.size > 0 ||
			checked.length !== kept.length + added.length ||
			checked.some((entry, index) => entry.missing !== kept[index]?.missing) ||
			JSON.stringify(worktrees) !== JSON.stringify(before.worktrees) ||
			JSON.stringify(worktreeKinds) !== JSON.stringify(before.worktreeKinds ?? {}) ||
			JSON.stringify(autopilotRuns) !== JSON.stringify(before.autopilotRuns ?? {}) ||
			JSON.stringify(gone) !== JSON.stringify(before.gone ?? []);
		if (!changed) {
			this.layoutChanged();
			return;
		}
		this.#commit({
			projects: checked,
			worktrees,
			worktreeKinds: Object.keys(worktreeKinds).length > 0 ? worktreeKinds : undefined,
			autopilotRuns: Object.keys(autopilotRuns).length > 0 ? autopilotRuns : undefined,
			...(gone.length > 0 ? { gone: [...gone] } : { gone: undefined }),
		});
		// A project that left the list by itself (its last session ended, a worktree that gave way to its project, a gone
		// Momo checkout) lets go of whichever profile owned it: no profile shows it any more.
		const stays = new Set(checked.map(entry => entry.path));
		const left = before.projects.map(entry => entry.path).filter(path => !stays.has(path));
		if (left.length > 0) await this.#deps.profileRelease?.(left, "ended").catch(() => undefined);
	}

	/**
	 * The stored list by real paths, as `add` lists a folder now: v0.7.4 kept a folder as the person reached it, so a
	 * `/tmp/x` it stored stayed beside the `/private/tmp/x` its sessions name, two groups of one folder, and the core's
	 * profile check saw two folders. An entry that resolves to one already listed merges into it: the person's own entry
	 * (no `by`) wins over one only sessions brought in, the earlier `addedAt` stays, and it is missing only when both
	 * were. A missing or unreadable folder keeps its path.
	 */
	#realPaths(): void {
		const merged = new Map<string, SidebarProject>();
		let changed = false;
		for (const entry of this.#state.projects) {
			const path = canonicalCwd(entry.path);
			if (path !== entry.path) changed = true;
			const kept = merged.get(path);
			if (!kept) {
				merged.set(path, { ...entry, path });
				continue;
			}
			changed = true;
			merged.set(path, {
				path,
				addedAt: Math.min(kept.addedAt, entry.addedAt),
				...(kept.missing && entry.missing && { missing: true as const }),
				...(kept.by && entry.by && { by: kept.by }),
			});
		}
		const removed = [...new Set(this.#state.removed.map(canonicalCwd))];
		if (removed.length !== this.#state.removed.length || removed.some((path, i) => path !== this.#state.removed[i]))
			changed = true;
		if (changed) this.#commit({ projects: [...merged.values()], removed });
	}

	#commit(next: Partial<SidebarProjectsState>): void {
		this.#state = { ...this.#state, ...next };
		this.#deps.write(this.#state);
		this.#publish(true);
		// A project new to the list goes to the active profile (or shows as another's): `foreign` follows.
		void this.#refreshProfiles();
	}
}
