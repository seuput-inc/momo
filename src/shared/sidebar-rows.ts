/**
 * Which sessions and groups a sidebar lists, for every viewer of a computer's sessions: that computer's own sidebar (a
 * window, or the phone page it serves) and a paired device's section for it. A viewer only gathers what it knows (the
 * index's rows with what their computer says beside each, its own tabs there, what each folder is) and draws what
 * `sidebarRows` returns; no viewer decides a row itself, so one world reads the same everywhere.
 */

import { agentMessageSender } from "./agent-control";
import { type BotRowOwners, botFolderNamed, botFolderOf, inBotRoot, orphanBotRow } from "./bot-row-owners";
import type { SessionInfo, SessionKind } from "./ipc-types";
import { isChatWorkspace, workspaceRepoName } from "./momo-paths";
import { isMomoWorktreeFolder, pathBaseName, type WorktreeKind } from "./project-origin";
import {
	findSessionTab,
	indexBySessionPath,
	isWindowsDrivePath,
	normalizeSessionPathKey,
	type SessionPathMatchOptions,
	sameSessionPath,
} from "./session-path-match";
import type { SessionSort } from "./sidebar-prefs";
import type { SidebarProject } from "./sidebar-projects";
import { isWslSessionRef } from "./wsl-session-ref";

/**
 * How long a row does nothing before it sleeps: Orca stops an idle chat's agent after 30 minutes
 * (`DEFAULT_NATIVE_CHAT_IDLE_STOP_MINUTES`, shared/native-chat/settings/native-chat-idle-stop.ts:7) and Hide sleeping
 * then sweeps it away (shared/workspace-view/workspace-row-filters.ts:118-125).
 */
export const SESSION_SLEEP_AFTER_MS = 30 * 60_000;

/** What a row's run asks of the person now: it waits on them, it works, or neither (`null`). */
export type RowActivity = "waiting" | "working" | null;

/**
 * A row: a session the index lists, or one a tab holds before the index lists its file (`liveTabId`). `departed`: it
 * left a list the person points at, which keeps its place empty until the pointer leaves (`holdRows`).
 */
export type RowSession = SessionInfo & { liveTabId?: string; departed?: true };

/** A tab of the viewer's on the computer whose sessions these are (or a stand-in for one it runs for a device). */
export interface RowTab {
	botChatId?: string;
	id: string;
	sessionPath?: string;
	sessionId?: string;
	cwd: string;
	kind: SessionKind;
	/** What a row made from it reads before the index lists its session. */
	title: string | null;
	status: string;
	/** Last run's strip painted before main answers: nothing runs behind it. */
	ghost?: boolean;
	/** The person just picked the session and main still opens it (`SessionTab.opening`): in use, though a ghost. */
	opening?: boolean;
	/** A new session nobody wrote to yet: no session until its first run, though its folder keeps its group. */
	unstarted?: boolean;
	/** The empty start tab: no session and no group. */
	placeholder?: boolean;
	openedBy?: string;
	openedBySession?: string;
	openedByDevice?: string;
	/** When the viewer first saw it: a row made from it sorts by this until the index lists it. */
	seenAt: string;
	device?: string;
}

/** What a folder is, as its computer says. */
export interface FolderFacts {
	/** The project a linked worktree was cut from, live or removed: its sessions are that project's rows. */
	project?: string;
	/** The main checkout the folder is in, as git says (the folder under another spelling, or a parent). */
	root?: string;
	kind?: WorktreeKind;
	gone: boolean;
}

export interface RowOrder {
	pinnedSessions: readonly string[];
	pinnedGroups: readonly string[];
	groupOrder: readonly string[];
	/** The order the person set for a list (a group's key, or `CHATS_ORDER_KEY`). */
	sessionOrder: (list: string) => readonly string[] | undefined;
	/** The group a project is filed under (Orca's project groups); its projects then list together, under its name. */
	projectGroup?: (cwd: string) => string | undefined;
	/** The parent the person gave a session (session file → parent's file, `""` = none), over the automatic opener. */
	sessionParents?: Readonly<Record<string, string>>;
	/** How each list's rows sort below its pins; absent is `manual`. */
	sort?: SessionSort;
	/** Fold a project's sleeping rows (`RowGroup.sleeping`). */
	hideSleeping?: boolean;
}

export interface SidebarFacts {
	ownerCatalog?: boolean;
	/**
	 * The index's rows, with what their computer says beside each: `openedBySession` (the opener a record names, `null`
	 * for none known, absent from an older host: then no agent brief is read) and `heldOnHost` (a tab the viewer cannot
	 * see holds it).
	 */
	sessions: readonly SessionInfo[];
	tabs: readonly RowTab[];
	/**
	 * Sessions (file or id) a tab the viewer cannot see holds and uses: a paired device's tab this computer runs,
	 * whatever its state.
	 */
	usedThere: ReadonlySet<string>;
	/** Sessions main recorded closing (`agentClosedChildren`): one no opener row holds folds into its project. */
	closed: ReadonlySet<string>;
	/** Bot workers stay in their projects even when the bot has an open Home tab. */
	botWorkers?: ReadonlySet<string>;
	/** A review still waiting, running or needing attention on this viewer. */
	workerReview?: (session: RowSession) => boolean;
	/**
	 * The computer's bots' rows (`botRowOwners`): a listed chat belongs to its bot even when its journal names an earlier
	 * working folder, and any row in a bot's folder is the bot's, never a project row or a chat.
	 */
	botRows?: BotRowOwners;
	botsRoot?: string;
	projects: readonly SidebarProject[];
	removed: readonly string[];
	folder: (cwd: string) => FolderFacts;
	/** The computer's no-project workspace: a session there is a chat. */
	workspace: string | null;
	titleOf: (session: RowSession) => string;
	hasContent: (session: SessionInfo) => boolean;
	archived: ReadonlySet<string>;
	/** Session files and tab ids another section shows (a child nested under its opener elsewhere): no row here. */
	nested: ReadonlySet<string>;
	order: RowOrder;
	query: string;
	nameOf: (group: string) => string;
	/** What each row's run asks of the person now (its computer's summary): the Agent activity sort and the sleep rule. */
	activity?: (session: RowSession) => RowActivity;
	/** The session in front of the viewer (its focused tab): never asleep. */
	current?: (session: RowSession) => boolean;
	/** The clock the sleep rule reads, in ms; without it nothing sleeps. */
	now?: number;
	/** Host-platform session-path matching options (e.g. `{ windows: true }` for a paired Windows host). */
	pathOptions?: SessionPathMatchOptions;
}

export interface RowGroup {
	/** Automatically closed workers stay searchable without a row in the ordinary list. */
	searchOnly?: RowSession[];
	/** The group's key and where "new session here" starts: the folder, or a linked worktree's project. */
	cwd: string;
	/** Every folder whose sessions the group holds. */
	members: string[];
	sessions: RowSession[];
	/**
	 * Sessions an agent opened that no opener row holds: listed only while they need a look, or while a tab holds one
	 * (`SidebarRows.held`).
	 */
	folded: RowSession[];
	/** In the computer's project list: shown with no session too. */
	listed: boolean;
	/** A new, still empty tab works in it. */
	open: boolean;
	missing: boolean;
	/** The project group it is filed under: the groups' projects list together, at the place of the group's first. */
	section?: string;
	/**
	 * Paths of `sessions` that sleep (`hideSleeping`): idle past `SESSION_SLEEP_AFTER_MS`, and neither waiting, working,
	 * pinned, in use by a tab nor in front of the viewer. Drawn folded under the project's "N sleeping" line.
	 */
	sleeping: readonly string[];
}

export interface SidebarRows {
	/** Every row before families, folds and the filter take theirs. */
	sessions: RowSession[];
	/** The index's rows among them. */
	listed: RowSession[];
	/** Bot activity by owning folder. These sessions never become project, chat or family rows. */
	botSessions: ReadonlyMap<string, readonly RowSession[]>;
	/** The rows that are no chat. */
	code: RowSession[];
	/** Every group, filter or not. */
	allGroups: RowGroup[];
	/** The groups the filter shows. */
	groups: RowGroup[];
	chats: RowSession[];
	archived: RowSession[];
	/** An opener's path → the sessions it opened that are listed, oldest first. */
	children: ReadonlyMap<string, readonly RowSession[]>;
	/** An opened session's path → the session that started its chain. */
	rootOf: ReadonlyMap<string, string>;
	/** The listed code rows whose folder is gone (never the finished Momo worktrees, which no row lists). */
	folderMissing: ReadonlySet<string>;
	/**
	 * The rows a tab holds (the viewer's, any state, or one the computer says it holds). Holding never moves a row: it
	 * only keeps a loose child listed that would otherwise be hidden, in the place it already has.
	 */
	held: ReadonlySet<string>;
}

/** The key the sidebar orders a device's Chats section under. */
export const CHATS_ORDER_KEY = "\u0000chats";

/**
 * A chat, or a session in that machine's no-project workspace (`~/momo/chats`, or the `~/.omp/work` an older Momo
 * used, `isChatWorkspace`), is one of its chats (the Chats section); everything else sits under its project.
 */
export function isChatSession(session: { kind?: SessionKind; cwd: string }, workspace: string | null): boolean {
	return session.kind === "chat" || isChatWorkspace(session.cwd, workspace);
}

/**
 * Sidebar order of projects. Pinned items stay on top. Within each partition an item the user placed (by dragging or
 * Move up/down) keeps its place; items they never placed (new since the last move, or before any) come first, newest
 * first, so a freshly opened project is always in view. A list's sessions read the other way (`sidebarRows`).
 */
export function orderByManual<T>(
	items: readonly T[],
	key: (item: T) => string,
	options: { pinned: readonly string[]; manual: readonly string[]; recency: (item: T) => number },
): T[] {
	const manualIndex = new Map(options.manual.map((id, index) => [id, index]));
	const pinned = new Set(options.pinned);
	return items.toSorted((a, b) => {
		const aKey = key(a);
		const bKey = key(b);
		const aPinned = pinned.has(aKey) ? 0 : 1;
		const bPinned = pinned.has(bKey) ? 0 : 1;
		if (aPinned !== bPinned) return aPinned - bPinned;
		const aPlaced = manualIndex.get(aKey);
		const bPlaced = manualIndex.get(bKey);
		if (aPlaced !== undefined && bPlaced !== undefined) return aPlaced - bPlaced;
		if (aPlaced !== undefined) return 1;
		if (bPlaced !== undefined) return -1;
		return options.recency(b) - options.recency(a);
	});
}

/** The tab fields the opener rule reads. */
export interface FamilyTab {
	id: string;
	sessionPath?: string;
	sessionId?: string;
	openedBy?: string;
	openedBySession?: string;
	openedByDevice?: string;
	device?: string;
}

/** The session fields the opener rule reads. */
export interface FamilySession {
	path: string;
	id: string;
	liveTabId?: string;
}

export { findSessionTab, isWindowsDrivePath, normalizeSessionPathKey, type SessionPathMatchOptions, sameSessionPath };

type LookupTab = Pick<FamilyTab, "id" | "sessionPath" | "sessionId"> & {
	ghost?: boolean;
	/** A ghost of a session on its way in (`SessionTab.opening`): it holds its row like a live tab. */
	opening?: boolean;
	/** The reference it was opened by (`SessionTab.openedAs`), which its row still goes by until the next list. */
	openedAs?: string;
	backend?: { kind: string; provider?: string };
};
type LookupRow = FamilySession & Pick<SessionInfo, "sessionRef" | "device" | "ownerTabId" | "viewPath" | "backendKind">;

/** Last run's picture of a tab, before main's list replaces it: nothing runs behind it, so it holds no row. */
const isPictured = (tab: LookupTab) => tab.ghost === true && !tab.opening;

/**
 * Resolve every row against one tab list. A local owner, exact provider view or exact ref takes precedence over the
 * live tab, then an aliased path, then a session id (which stock can report late). Keep the first tab for each key
 * even if two windows' stand-ins name the same session.
 */
export function indexRowTabs<T extends LookupTab>(tabs: readonly T[], options?: SessionPathMatchOptions) {
	return indexTabs(
		tabs.filter(tab => !isPictured(tab)),
		options,
	);
}

/**
 * The tab a row is selected by: the one holding it (`held`, the list's `indexRowTabs`), else last run's picture of it.
 * The strip shows that picture as the focused tab from the window's first frame, so its row reads as selected in the
 * same frame instead of when main's list arrives (#1040). Every other question (who holds or uses the session, what its
 * menu may do) asks `indexRowTabs`.
 */
export function indexShownTabs<T extends LookupTab>(
	tabs: readonly T[],
	held: (session: LookupRow) => T | undefined,
	options?: SessionPathMatchOptions,
): (session: LookupRow) => T | undefined {
	const pictures = tabs.filter(isPictured);
	if (!pictures.length) return held;
	const pictured = indexTabs(pictures, options);
	return session => held(session) ?? pictured(session);
}

function indexTabs<T extends LookupTab>(tabs: readonly T[], options?: SessionPathMatchOptions) {
	const byId = new Map<string, T>();
	const byRef = new Map<string, T>();
	const byProvider = new Map<string, Map<string, T>>();
	const bySessionId = new Map<string, T>();
	const byOpened = new Map<string, T>();
	const byPath = indexBySessionPath(tabs, tab => tab.sessionPath, options);
	for (const tab of tabs) {
		if (tab.openedAs && !byOpened.has(tab.openedAs)) byOpened.set(tab.openedAs, tab);
		if (!byId.has(tab.id)) byId.set(tab.id, tab);
		if (tab.sessionId !== undefined && !bySessionId.has(tab.sessionId)) bySessionId.set(tab.sessionId, tab);
		if (!tab.sessionPath) continue;
		if (!byRef.has(tab.sessionPath)) byRef.set(tab.sessionPath, tab);
		const provider = tab.backend?.provider;
		if (!provider) continue;
		let views = byProvider.get(provider);
		if (!views) {
			views = new Map();
			byProvider.set(provider, views);
		}
		if (!views.has(tab.sessionPath)) views.set(tab.sessionPath, tab);
	}
	return (session: LookupRow): T | undefined =>
		(!session.device && session.ownerTabId ? byId.get(session.ownerTabId) : undefined) ??
		(session.viewPath && session.backendKind
			? byProvider.get(session.backendKind)?.get(session.viewPath)
			: undefined) ??
		(session.sessionRef ? byRef.get(session.sessionRef) : undefined) ??
		(session.liveTabId ? byId.get(session.liveTabId) : undefined) ??
		byPath(session.path) ??
		bySessionId.get(session.id) ??
		(session.sessionRef ? byOpened.get(session.sessionRef) : undefined) ??
		byOpened.get(session.path);
}

/** One-off lookup. List renders share the same index across rows. */
export function tabOfRow<T extends LookupTab>(
	tabs: readonly T[],
	session: LookupRow,
	options?: SessionPathMatchOptions,
): T | undefined {
	return indexRowTabs(tabs, options)(session);
}

/**
 * Which session each opened session nests under: child session path → the path of the session that started the chain.
 * A tab names its opener by tab id while both live, and by the opener's session file after a relaunch (every tab id is
 * new then, and the opener needs no tab: its stored session is enough). A session without a tab here is found by what
 * was recorded naming the opener's file (`recordedOpeners`: the closed-children record for one main closed after its
 * work landed, the review list for one another window holds, what a host says of its row). Whatever its folder or
 * worktree, an opened session goes under its opener; one opened by an opened session goes under the first
 * of them, so the family is one level deep. A session whose opener is not in the list (deleted, or in another lane) is
 * not nested, and a cycle nests nothing.
 */
export function openerOfSessions(
	tabs: readonly FamilyTab[],
	sessions: readonly FamilySession[],
	recordedOpeners: ReadonlyMap<string, string> = new Map(),
	/** The parent the person gave a session over every rule here (Orca's parent picker); `""` = none at all. */
	chosenParents: ReadonlyMap<string, string> = new Map(),
	options?: SessionPathMatchOptions,
): Map<string, string> {
	if (!recordedOpeners.size && !chosenParents.size && !tabs.some(tab => tab.openedBy || tab.openedBySession))
		return new Map();
	const sessionOf = new Map<string, FamilySession>();
	const tabFor = indexRowTabs(tabs, options);
	for (const session of sessions) {
		const tab = tabFor(session);
		if (tab && !sessionOf.has(tab.id)) sessionOf.set(tab.id, session);
	}
	const known = new Set(sessions.map(session => session.path));
	let byKey: Map<string, string> | undefined;
	const resolveKnown = (target: string | undefined): string | undefined => {
		if (!target) return undefined;
		if (known.has(target)) return target;
		if (!byKey) {
			byKey = new Map();
			for (const session of sessions) {
				const key = normalizeSessionPathKey(session.path, options);
				if (!byKey.has(key)) byKey.set(key, session.path);
			}
		}
		return byKey.get(normalizeSessionPathKey(target, options));
	};
	const direct = new Map<string, string>();
	const chosen = new Set<string>();
	const explicit = new Set<string>();
	for (const [rawChild, rawParent] of chosenParents) {
		const child = resolveKnown(rawChild);
		if (!child) continue;
		chosen.add(child);
		direct.delete(child);
		if (!rawParent) continue;
		const parent = resolveKnown(rawParent);
		if (parent && parent !== child) direct.set(child, parent);
	}
	for (const tab of tabs) {
		const child = sessionOf.get(tab.id);
		if (!child || chosen.has(child.path)) continue;
		if (tab.openedBy || tab.openedBySession) explicit.add(child.path);
		if (tab.openedByDevice && tab.openedByDevice !== tab.device) {
			explicit.add(child.path);
			continue;
		}
		const opener =
			(tab.openedBy ? tabs.find(entry => entry.id === tab.openedBy) : undefined) ??
			(tab.openedBySession
				? tabs.find(entry => sameSessionPath(entry.sessionPath, tab.openedBySession, options))
				: undefined);
		const parent = opener && opener.id !== tab.id ? sessionOf.get(opener.id)?.path : undefined;
		const path = parent ?? resolveKnown(tab.openedBySession);
		if (path && path !== child.path) direct.set(child.path, path);
	}
	for (const session of sessions) {
		if (direct.has(session.path) || chosen.has(session.path) || explicit.has(session.path)) continue;
		const opener = resolveKnown(recordedOpeners.get(session.path));
		if (opener && opener !== session.path) direct.set(session.path, opener);
	}
	const roots = new Map<string, string>();
	for (const child of direct.keys()) {
		const seen = new Set([child]);
		let root = direct.get(child);
		while (root && direct.has(root) && !seen.has(root)) {
			seen.add(root);
			root = direct.get(root);
		}
		if (root && !seen.has(root)) roots.set(child, root);
	}
	return roots;
}

/**
 * Tabs on a paired device that a session of this computer opened (`momo_session_open {device}`): child tab id → the
 * row it nests under, the one a local session that opener opened would nest under: the session that started the
 * opener's chain (`rows.rootOf`). The opener is found by tab id while it is open here, else by the session file a
 * relaunch kept when that file is one of this computer's. Such a child leaves its device's own list. A tab a session
 * on a paired device opened stays the device's.
 */
export function remoteOpenedChildren(
	tabs: readonly (FamilyTab & { device?: string })[],
	rows: Pick<SidebarRows, "sessions" | "rootOf">,
	options?: SessionPathMatchOptions,
): Map<string, string> {
	if (!tabs.some(tab => tab.device !== undefined && !tab.openedByDevice && (tab.openedBy || tab.openedBySession)))
		return new Map();
	const local = new Set(rows.sessions.map(session => session.path));
	const rootOf = (path: string): string | undefined => {
		const resolved = local.has(path)
			? path
			: rows.sessions.find(session => sameSessionPath(session.path, path, options))?.path;
		return resolved ? (rows.rootOf.get(resolved) ?? resolved) : undefined;
	};
	// An opener that wrote no message yet has no session file to be found by, and its row goes by the owner's live
	// reference (`momo-live:…`): the row the tab holds, found as a local child's opener is (`openerOfSessions`).
	const tabFor = indexRowTabs(
		tabs.filter(tab => tab.device === undefined),
		options,
	);
	const heldRow = (opener: FamilyTab): string | undefined => {
		const path = rows.sessions.find(session => tabFor(session)?.id === opener.id)?.path;
		return path && rootOf(path);
	};
	const children = new Map<string, string>();
	for (const tab of tabs) {
		if (tab.device === undefined || tab.openedByDevice) continue;
		const opener =
			(tab.openedBy ? tabs.find(entry => entry.id === tab.openedBy) : undefined) ??
			(tab.openedBySession
				? tabs.find(entry => sameSessionPath(entry.sessionPath, tab.openedBySession, options))
				: undefined);
		const path = opener
			? opener.device === undefined && ((opener.sessionPath && rootOf(opener.sessionPath)) || heldRow(opener))
			: tab.openedBySession && rootOf(tab.openedBySession);
		if (path) children.set(tab.id, path);
	}
	return children;
}

/**
 * The rows every view of one computer's sessions draws (its windows, its phone pages, a paired device's section of it):
 * `sidebarRows`, and where each tab a session of that computer opened on a paired device nests
 * (`remoteOpenedChildren`): a tab the view holds, or a stand-in for one another view of the computer holds.
 */
export function familyRows(
	facts: SidebarFacts,
	remoteTabs: readonly (FamilyTab & { device?: string })[],
): { rows: SidebarRows; remote: Map<string, string> } {
	const rows = sidebarRows(facts);
	return { rows, remote: remoteOpenedChildren(remoteTabs, rows, facts.pathOptions) };
}

/** Stock's own `created` (the session header's timestamp): fixed for a session's life, unlike `modified`. */
const createdTimes = new WeakMap<SessionInfo, number>();
function createdAt(session: SessionInfo): number {
	const cached = createdTimes.get(session);
	if (cached !== undefined) return cached;
	const timestamp = Date.parse(session.created);
	const time = Number.isFinite(timestamp) ? timestamp : 0;
	createdTimes.set(session, time);
	return time;
}

/** Oldest first; equal times break by path so the order never flickers. */
function byCreated(a: RowSession, b: RowSession): number {
	return createdAt(a) - createdAt(b) || (a.path < b.path ? -1 : a.path > b.path ? 1 : 0);
}

/**
 * The listed project a Momo worktree folder (`~/momo/workspaces/<repo>/<name>`) was cut from, by its `<repo>` folder's
 * name (the main checkout's folder name, or `<name>-<hash7>` on a clash): for a worktree its computer names no project
 * for any more (removed with its `.momo-repo` reading, dropped from a paired host's list). Undefined unless exactly one
 * listed project carries that name.
 */
export function workspaceProjectOf(cwd: string, projects: readonly string[]): string | undefined {
	const repo = workspaceRepoName(cwd);
	if (repo === null) return undefined;
	const named = (match: (name: string) => boolean) => {
		const found = projects.filter(project => match(pathBaseName(project)));
		return found.length === 1 ? found[0] : undefined;
	};
	return (
		named(name => name === repo) ??
		named(name => repo.startsWith(`${name}-`) && /^[0-9a-f]{7}$/.test(repo.slice(name.length + 1)))
	);
}

/**
 * The rows of one computer's sessions for one viewer.
 *
 * - A file stock wrote before the first message is no conversation yet, and lists nowhere; an open tab that owns it
 *   keeps its live row. A new tab nobody wrote to (`unstarted`) and the empty start tab have no row.
 * - Who holds a session: any tab of the viewer's (asleep and ghost ones too), and any the computer says it holds
 *   (`heldOnHost`, `usedThere`). Who uses it: those, but never a tab of the viewer's restored asleep or a ghost
 *   of last time's (one the person just picked, still opening, is used).
 * - A session's project is its own folder's. A session another session's agent opened is also a row of that opener's
 *   family, whatever its folder: only one in its opener's project lists there alone. One no opener row holds and
 *   nobody holds folds into its project's group, listed there only while it needs a look: one main recorded closing
 *   (`closed`), one an agent's brief opened, or one in an agent's worktree.
 * - A session whose Momo worktree is gone is finished: no row anywhere, neither a project's nor a family's, unless
 *   a tab the person uses holds it; then it is a row of the project the worktree was cut from.
 * - A Momo worktree folder is never a project of its own (#182): a session in one its computer names no project for
 *   is a row only under its opener, unless a tab the person uses holds it; then it is a row of the listed project its
 *   `<repo>` folder names (`workspaceProjectOf`), and with none still only under its opener.
 * - Any other gone folder is still a project (dimmed) with its sessions; a project the person removed takes its
 *   sessions with it, unless any tab holds one.
 */
export function sidebarRows(facts: SidebarFacts): SidebarRows {
	const heldKeys = new Set<string>();
	const usedKeys = new Set<string>();
	for (const tab of facts.tabs) {
		const keys = [tab.sessionPath, tab.sessionId].filter((key): key is string => Boolean(key));
		for (const key of keys) heldKeys.add(key);
		if ((tab.ghost === true && !tab.opening) || tab.status === "asleep") continue;
		usedKeys.add(tab.id);
		for (const key of keys) usedKeys.add(key);
	}
	const heldThere = (session: SessionInfo) =>
		session.heldOnHost === true || facts.usedThere.has(session.path) || facts.usedThere.has(session.id);
	const held = (session: RowSession) =>
		session.liveTabId !== undefined || heldThere(session) || heldKeys.has(session.path) || heldKeys.has(session.id);
	const inUse = (session: RowSession) =>
		heldThere(session) ||
		usedKeys.has(session.path) ||
		usedKeys.has(session.id) ||
		(session.liveTabId !== undefined && usedKeys.has(session.liveTabId));
	// A Momo worktree folder is never a project (`isMomoWorktreeFolder`), whatever its computer says of it (#182): one it
	// names no project for (removed, so git and `.momo-repo` say nothing; dropped from a paired host's list while the
	// viewer still lists a row there; or git has not answered yet) makes no group of its own. A session there a tab uses
	// is a row of the listed project its `<repo>` folder names; any other is only a row under its opener, if any.
	const listedProjects = facts.projects.filter(project => !project.missing).map(project => project.path);
	// A large group can have thousands of rows for the same folder. Its origin and worktree
	// status are constant during one projection, but can change on the next project update.
	const folders = new Map<
		string,
		{ info: FolderFacts; unnamed: boolean; project: string | undefined; worktree: boolean }
	>();
	const folderOf = (cwd: string) => {
		let known = folders.get(cwd);
		if (!known) {
			const info = facts.folder(cwd);
			const worktree = isMomoWorktreeFolder(cwd);
			const unnamed = worktree && info.project === undefined && !listedProjects.includes(cwd);
			known = { info, worktree, unnamed, project: unnamed ? workspaceProjectOf(cwd, listedProjects) : info.project };
			folders.set(cwd, known);
		}
		return known;
	};
	const projectOf = (cwd: string) => folderOf(cwd).project;
	const strayFolder = (cwd: string) => folderOf(cwd).unnamed && projectOf(cwd) === undefined;
	const stray = (session: RowSession) => {
		const folder = folderOf(session.cwd);
		return folder.unnamed && (!inUse(session) || folder.project === undefined);
	};
	const finished = (session: RowSession) => {
		const folder = folderOf(session.cwd);
		return folder.info.gone && folder.worktree && !inUse(session);
	};

	// Where a session sits never depends on who holds it: selecting a row opens or wakes a tab on it, and a row that
	// moved then (an archived one leaving the Archived section, a loose child joining its project's rows) moved under
	// the pointer and took the selection with it (the owner's report, 9 Nov 2026).
	const hasContent = (session: SessionInfo) =>
		session.catalogHistory || session.ownerStatus || facts.hasContent(session);
	const withContent = facts.sessions.filter(
		session =>
			!orphanBotRow(facts.botRows, session, facts.botsRoot) &&
			hasContent(session) &&
			!facts.nested.has(session.path),
	);
	// Split before resolving families. A bot has one row of its own, so a worker must never
	// leave its project to nest under an invisible opener, even when Home is held on this viewer.
	const botSessions = new Map<string, RowSession[]>();
	const ordinary = (session: RowSession) => {
		const folder = botFolderOf(facts.botRows, session, facts.botsRoot);
		if (!folder) return true;
		const activity = botSessions.get(folder);
		if (activity) activity.push(session);
		else botSessions.set(folder, [session]);
		return false;
	};
	const listed: RowSession[] = withContent.filter(session => !facts.archived.has(session.id) && ordinary(session));
	const made = new Set<string>();
	for (const session of withContent) {
		made.add(session.path);
		made.add(session.id);
	}
	const live: RowSession[] = [];
	for (const tab of facts.tabs) {
		const row = { cwd: tab.cwd, path: tab.sessionPath ?? "" };
		// The owner catalog leaves bot lanes to the Bots section, including before the first journal write.
		if (
			facts.ownerCatalog
				? !botFolderOf(facts.botRows, row, facts.botsRoot)
				: orphanBotRow(facts.botRows, row, facts.botsRoot)
		)
			continue;
		if (tab.placeholder === true || tab.unstarted === true || facts.nested.has(tab.id)) continue;
		if ((tab.sessionId && made.has(tab.sessionId)) || (tab.sessionPath && made.has(tab.sessionPath))) continue;
		const path = tab.sessionPath || `tab:${tab.id}`;
		made.add(path);
		live.push({
			path,
			id: tab.sessionId || `tab:${tab.id}`,
			title: tab.title,
			cwd: tab.cwd,
			created: tab.seenAt,
			modified: tab.seenAt,
			messageCount: 0,
			size: 0,
			status: "unknown",
			...(tab.kind === "chat" ? { kind: "chat" as const } : {}),
			firstMessage: "",
			...(tab.device === undefined ? {} : { device: tab.device }),
			liveTabId: tab.id,
			...(tab.botChatId && { botChatId: tab.botChatId }),
		});
	}
	const sessions = live.length === 0 ? listed : [...listed, ...live.filter(ordinary)];
	const isChat = (session: RowSession) => isChatSession(session, facts.workspace);
	const code = sessions.filter(session => !isChat(session));

	// What a record names, and whether an agent's brief may be read: never when the computer says nothing of a row (an
	// older host), nor for one a paired device's agent opened (its opener is on that device).
	const recorded = new Map<string, string>();
	const briefed = new Set<string>();
	for (const session of code) {
		const opener = session.openedBySession ?? session.restoredFamily;
		if (typeof opener === "string") recorded.set(session.path, opener);
		if (session.openedBySession !== undefined && !session.promptOriginDevice && !isWslSessionRef(session.path))
			briefed.add(session.path);
	}
	const rootOf = openerOfSessions(
		facts.tabs,
		code,
		recorded,
		new Map(Object.entries(facts.order.sessionParents ?? {})),
		facts.pathOptions,
	);
	const byPath = new Map<string, RowSession>();
	if (rootOf.size) for (const session of code) byPath.set(session.path, session);

	// git spells a main checkout its own way (macOS /var → /private/var), the sessions keep the folder as typed: a
	// project key that IS a session's folder under another spelling is that folder.
	const spelled = new Map<string, string>();
	for (const session of code) {
		const { project, root } = folderOf(session.cwd).info;
		if (project === undefined && root !== undefined && (root === session.cwd || root.endsWith(session.cwd)))
			spelled.set(root, session.cwd);
	}
	const keyOf = (path: string) => spelled.get(path) ?? path;
	// A linked worktree's session is a row of its project.
	const groupOf = (session: RowSession): string => {
		const project = projectOf(session.cwd);
		return project === undefined ? session.cwd : keyOf(project);
	};

	const foldedRoot = new Map<string, string>();
	for (const session of code) {
		// Finished or nested under an opener: never a loose child. A finished worktree's session is no row anywhere unless
		// a tab the person uses holds it, whatever a record says of the checkout its work went to.
		if (rootOf.has(session.path) || facts.botWorkers?.has(session.path) || finished(session) || stray(session))
			continue;
		const failed = session.status === "error" || session.status === "aborted";
		if (!failed && !session.childProblem && (session.restoredFamily !== undefined || session.liveTabId !== undefined))
			continue;
		const folder = folderOf(session.cwd).info;
		if (
			session.childProblem ||
			facts.closed.has(session.path) ||
			session.personClosedChild ||
			(briefed.has(session.path) && agentMessageSender(session.firstMessage) !== null) ||
			folder.kind === "agent"
		)
			foldedRoot.set(session.path, keyOf(projectOf(session.cwd) ?? folder.root ?? session.cwd));
	}

	const children = new Map<string, RowSession[]>();
	for (const session of code) {
		const root = rootOf.get(session.path);
		if (root === undefined || finished(session)) continue;
		const siblings = children.get(root);
		if (siblings) siblings.push(session);
		else children.set(root, [session]);
	}
	for (const siblings of children.values()) siblings.sort(byCreated);

	// Every session list reads oldest first, so a new session lands at the bottom (the owner's decision, 24 Nov 2026).
	// Pins stay on top; a row the person placed keeps its place, and one never placed follows the placed ones. Another
	// sort the person picked (Orca's Sort by, shared/workspace-view/workspace-row-sort.ts:50-70) orders below the pins.
	const pinnedSessions = new Set(facts.order.pinnedSessions);
	const activityOf = (session: RowSession): RowActivity => facts.activity?.(session) ?? null;
	const lastActive = (session: RowSession) => {
		const modified = Date.parse(session.modified);
		return Number.isFinite(modified) ? modified : createdAt(session);
	};
	const attention = (session: RowSession) => {
		const activity = activityOf(session);
		return activity === "waiting" ? 0 : activity === "working" ? 1 : 2;
	};
	const collator = new Intl.Collator(undefined, { sensitivity: "base", numeric: true });
	const bySort = (a: RowSession, b: RowSession): number => {
		switch (facts.order.sort) {
			case "smart":
				return attention(a) - attention(b) || lastActive(b) - lastActive(a);
			case "recent":
				return lastActive(b) - lastActive(a);
			case "name":
				return collator.compare(facts.titleOf(a), facts.titleOf(b));
			default:
				return 0;
		}
	};
	const inListOrder = (rows: readonly RowSession[], list: string): RowSession[] => {
		const manual = facts.order.sessionOrder(list) ?? [];
		const at = new Map(manual.map((path, index) => [path, index]));
		const place = (session: RowSession) => at.get(session.path) ?? manual.length;
		const pin = (session: RowSession) => (pinnedSessions.has(session.path) ? 0 : 1);
		return rows.toSorted((a, b) => pin(a) - pin(b) || bySort(a, b) || place(a) - place(b) || byCreated(a, b));
	};
	// A row sleeps when it has done nothing for `SESSION_SLEEP_AFTER_MS` (Orca's Hide sleeping sweeps a workspace with
	// no live terminal or agent, workspace-row-filters.ts:118-125). Never one that waits on the person or works (nor a
	// child of it does), a pinned one, one a tab uses, or the one in front of the viewer.
	const sleepBefore =
		facts.order.hideSleeping === true && facts.now !== undefined ? facts.now - SESSION_SLEEP_AFTER_MS : null;
	const asleep = (session: RowSession) =>
		sleepBefore !== null &&
		lastActive(session) < sleepBefore &&
		activityOf(session) === null &&
		!pinnedSessions.has(session.path) &&
		!inUse(session) &&
		facts.current?.(session) !== true &&
		!(children.get(session.path) ?? []).some(child => activityOf(child) !== null);

	const removed = new Set(facts.removed);
	const drafts = new Map<
		string,
		{ members: Set<string>; sessions: RowSession[]; folded: RowSession[]; searchOnly?: RowSession[] }
	>();
	const draftOf = (key: string, member: string) => {
		let draft = drafts.get(key);
		if (!draft) {
			draft = { members: new Set(), sessions: [], folded: [] };
			drafts.set(key, draft);
		}
		draft.members.add(member);
		return draft;
	};
	for (const session of code) {
		if (foldedRoot.has(session.path) || finished(session) || stray(session)) continue;
		const key = groupOf(session);
		// Nested under its opener: a row of its own project too, unless that is its opener's.
		const root = rootOf.get(session.path);
		const opener = root === undefined ? undefined : byPath.get(root);
		if (opener !== undefined && groupOf(opener) === key) continue;
		// A removed project takes its sessions with it, unless a tab holds one that no drawn opener's row lists: an
		// opener in a removed project of its own that nothing holds is no row either, so its held child stays in view.
		const listedUnderOpener =
			opener !== undefined && (!removed.has(groupOf(opener)) || held(opener)) && !finished(opener);
		if (removed.has(key) && (listedUnderOpener || !held(session))) continue;
		const draft = draftOf(key, session.cwd);
		// An opener on a paired row alone is not proof of automatic closure.
		// Older local owners also keep the closed-child preference.
		if (
			facts.botWorkers?.has(session.path) &&
			(session.autoClosedChild ?? (!session.device && facts.closed.has(session.path))) &&
			(session.status === "complete" || (session.autoClosedChild && session.status === "unknown")) &&
			!session.personClosedChild &&
			!session.childProblem &&
			session.restoredFamily === undefined &&
			!session.ownerStatus &&
			!session.ownerTabId &&
			!session.liveRef &&
			!held(session) &&
			activityOf(session) === null &&
			!facts.current?.(session) &&
			!facts.workerReview?.(session) &&
			!folderOf(session.cwd).worktree
		) {
			draft.searchOnly ??= [];
			draft.searchOnly.push(session);
		} else draft.sessions.push(session);
	}
	for (const session of code) {
		const key = foldedRoot.get(session.path);
		if (key !== undefined && (!removed.has(key) || held(session))) draftOf(key, key).folded.push(session);
	}
	const botFolder = (cwd: string) =>
		inBotRoot(cwd, facts.botsRoot, facts.botRows?.options) || botFolderNamed(facts.botRows, cwd) !== undefined;
	const open = new Set<string>();
	for (const tab of facts.tabs) {
		if (tab.unstarted !== true || tab.placeholder === true || facts.nested.has(tab.id)) continue;
		if (isChatSession(tab, facts.workspace) || botFolder(tab.cwd) || strayFolder(tab.cwd)) continue;
		const project = projectOf(tab.cwd);
		const key = project === undefined ? tab.cwd : keyOf(project);
		if (removed.has(key)) continue;
		open.add(key);
		draftOf(key, key);
	}
	const addedAt = new Map<string, number>();
	const missing = new Set<string>();
	for (const project of facts.projects) {
		if (botFolder(project.path)) continue;
		// A Momo worktree folder that is gone was a worktree, never a project (main drops it; an older host may not).
		if (isMomoWorktreeFolder(project.path) && (project.missing || folderOf(project.path).info.gone)) continue;
		const key = keyOf(project.path);
		addedAt.set(key, project.addedAt);
		if (project.missing) missing.add(key);
		draftOf(key, key);
	}
	const latest = new Map<string, number>();
	const ordered = orderByManual(
		[...drafts].map(([key, draft]): RowGroup => {
			const rows = inListOrder(draft.sessions, key);
			const section = facts.order.projectGroup?.(key);
			return {
				cwd: key,
				members: [...draft.members],
				sessions: rows,
				...(draft.searchOnly ? { searchOnly: draft.searchOnly } : {}),
				sleeping: rows.filter(asleep).map(session => session.path),
				folded: draft.folded.toSorted(byCreated),
				listed: addedAt.has(key),
				open: open.has(key),
				missing: missing.has(key),
				...(section ? { section } : {}),
			};
		}),
		group => group.cwd,
		{
			pinned: facts.order.pinnedGroups,
			manual: facts.order.groupOrder,
			// An empty project sorts by when it entered the list.
			recency: group => {
				const cached = latest.get(group.cwd);
				if (cached !== undefined) return cached;
				let at = addedAt.get(group.cwd) ?? 0;
				for (const row of group.sessions) at = Math.max(at, createdAt(row));
				for (const row of group.folded) at = Math.max(at, createdAt(row));
				latest.set(group.cwd, at);
				return at;
			},
		},
	);
	// A group's projects list together, in their own order, where the group's first project stands (Orca's grouped
	// project list, sidebar/worktree-list/rows/ProjectGroupDialogs.tsx).
	const bySection = new Map<string, RowGroup[]>();
	const allGroups = ordered
		.flatMap(group => {
			if (!group.section) return [group];
			const bucket = bySection.get(group.section);
			if (bucket) {
				bucket.push(group);
				return [];
			}
			const opened = [group];
			bySection.set(group.section, opened);
			return [opened];
		})
		.flat();

	const chats = inListOrder(
		sessions.filter(session => isChat(session)),
		CHATS_ORDER_KEY,
	);
	const archived = facts.sessions
		.filter(
			session =>
				facts.archived.has(session.id) &&
				!botFolder(session.cwd) &&
				!botFolderOf(facts.botRows, session, facts.botsRoot) &&
				hasContent(session),
		)
		.toSorted(byCreated);
	const folderMissing = new Set<string>();
	const heldPaths = new Set<string>();
	for (const session of code) {
		if (folderOf(session.cwd).info.gone && !finished(session)) folderMissing.add(session.path);
		if (held(session)) heldPaths.add(session.path);
	}
	return filterSidebarRows(
		{
			sessions,
			listed,
			botSessions,
			code,
			allGroups,
			groups: allGroups,
			chats,
			archived,
			children,
			rootOf,
			folderMissing,
			held: heldPaths,
		},
		facts.query,
		facts,
	);
}

/** Filter the sorted tree without redoing tab matching, grouping, family construction or sorting on every keystroke. */
export function filterSidebarRows(
	rows: SidebarRows,
	filter: string,
	facts: Pick<SidebarFacts, "titleOf" | "nameOf">,
): SidebarRows {
	const query = filter.trim().toLocaleLowerCase();
	if (!query) return rows;
	const { children, allGroups } = rows;
	const matches = (session: RowSession) =>
		facts.titleOf(session).toLocaleLowerCase().includes(query) ||
		(session.autoTitle ?? "").toLocaleLowerCase().includes(query) ||
		session.cwd.toLocaleLowerCase().includes(query);
	// A session matches when it does or when something it opened does: its family shows with it.
	const familyMatches = (session: RowSession) => matches(session) || (children.get(session.path) ?? []).some(matches);
	const groups = allGroups.flatMap(group => {
		const searchable = group.searchOnly ? [...group.sessions, ...group.searchOnly] : group.sessions;
		if (facts.nameOf(group.cwd).toLocaleLowerCase().includes(query))
			return [{ ...group, sessions: searchable, sleeping: [] }];
		const shown = {
			...group,
			sessions: searchable.filter(familyMatches),
			folded: group.folded.filter(matches),
			sleeping: [],
		};
		return shown.sessions.length + shown.folded.length > 0 ? [shown] : [];
	});
	return { ...rows, groups, chats: rows.chats.filter(matches), archived: rows.archived.filter(matches) };
}

/**
 * `now`'s items in the places `shown` gave them, for a list the person points at: an item still there keeps its place
 * and says what it says now (`merge`), one that arrived waits, and one that left keeps its place as `gone` makes it (an
 * empty place of its height; null lets it go). Nothing another session does moves a row into the place under the pointer
 * (the owner's report, 9 Nov 2026: a session another omp started took the top of its project, pushed every row below it
 * down by one, and the click aimed at the row under the pointer selected the newcomer).
 */
export function holdPlaces<T>(
	shown: readonly T[],
	now: readonly T[],
	keyOf: (item: T) => string,
	gone: (item: T) => T | null,
	merge: (shown: T, now: T) => T = (_, item) => item,
): T[] {
	const fresh = new Map(now.map(item => [keyOf(item), item]));
	return shown.flatMap(item => {
		const found = fresh.get(keyOf(item));
		if (found !== undefined) return [merge(item, found)];
		const left = gone(item);
		return left === null ? [] : [left];
	});
}

/** A row that left a held list: drawn as an empty place of its height, with nothing to click. */
export const departedRow = <T extends { departed?: true }>(item: T): T => ({ ...item, departed: true });

/**
 * `holdPlaces` over the rows a sidebar draws itself: the projects and each project's rows, Chats, Archived. A project
 * that left goes (its whole block has no one height to keep); loose children and families hold their own lists where
 * they are drawn (`SidebarSubagents.tsx`).
 */
export function holdRows(shown: SidebarRows, now: SidebarRows): SidebarRows {
	const path = (session: RowSession) => session.path;
	const group = (seen: RowGroup, fresh: RowGroup): RowGroup => ({
		...fresh,
		sessions: holdPlaces(seen.sessions, fresh.sessions, path, departedRow),
		// A row that fell asleep or woke under the pointer would fold away or unfold there: what sleeps holds too.
		sleeping: seen.sleeping,
	});
	return {
		...now,
		allGroups: holdPlaces(
			shown.allGroups,
			now.allGroups,
			item => item.cwd,
			() => null,
			group,
		),
		groups: holdPlaces(
			shown.groups,
			now.groups,
			item => item.cwd,
			() => null,
			group,
		),
		chats: holdPlaces(shown.chats, now.chats, path, departedRow),
		archived: holdPlaces(shown.archived, now.archived, path, departedRow),
	};
}

/** How many rows `now` lists that `shown` does not draw: the ones waiting for the pointer to leave. */
export function rowsWaiting(shown: SidebarRows, now: SidebarRows): number {
	const drawn = (rows: SidebarRows) =>
		[...rows.groups.flatMap(group => group.sessions), ...rows.chats, ...rows.archived].map(session => session.path);
	const seen = new Set(drawn(shown));
	return drawn(now).filter(key => !seen.has(key)).length;
}
