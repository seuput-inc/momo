/**
 * What the sidebar remembers, saved as one JSON blob under the `sidebar` prefs key: pinned projects and sessions,
 * project names, the dragged project and session order, archived sessions, the footer shortcuts, the workspace MRU
 * clock, the sessions hidden from other agents, the projects whose notifications are muted, and how session lists
 * sort and whether their sleeping rows fold.
 *
 * The core is the only owner of the stored blob. A window or a paired page never writes the whole of it from its own
 * copy (a copy read earlier would put an older order back over a newer one): it sends one `SidebarChange`, the core
 * applies it to the value stored now (`native/momo/crates/agent/src/prefs/sidebar.rs`) and main tells every other
 * window and page, which read the blob again. The page applies the same rules to its copy, so it shows a change at
 * once and the core stores exactly what the page showed: the core's copy of `readSidebarPrefs` and `sidebarPatch`
 * is held to the rows these answered (`sidebar-captured.json`, `sidebar-prefs.test.ts`).
 */

export const SIDEBAR_PREFS_KEY = "sidebar";

/**
 * The pins the stored blob keeps, in the core's order (`crates/agent/src/prefs/sidebar.rs` validates the same list).
 * The footer draws `FOOTER_PINS` only: Agents, Schedules and Stats became the sidebar's nav rows (Orca's composition,
 * the owner's decision of 25 Nov 2026), so a saved pin of theirs is kept as the core keeps it and shows nothing.
 */
export const RAIL_PINS = [
	"usage",
	"agents",
	"stats",
	"terminal",
	"diff",
	"preview",
	"files",
	"jobs",
	"schedules",
] as const;
export type RailPin = (typeof RAIL_PINS)[number];

/** What the sidebar footer can hold above Settings: usage bars for the tab's provider and side panel views. */
export const FOOTER_PINS = [
	"usage",
	"terminal",
	"diff",
	"preview",
	"files",
	"jobs",
] as const satisfies readonly RailPin[];
export type FooterPin = (typeof FOOTER_PINS)[number];

/** Pins on until the user chooses: only the usage block, and only while no choice is saved. */
const DEFAULT_RAIL_PINS: readonly RailPin[] = ["usage"];

export interface SidebarPrefs {
	pinnedGroups: string[];
	pinnedSessions: string[];
	groupAliases: Record<string, string>;
	workspaceLastUsed: Record<string, number>;
	/** Project order the user set by dragging (cwds, top first); empty = by recency. */
	groupOrder: string[];
	/**
	 * Session order the user set in a list (session paths, top first), by the list's key: a project's cwd here,
	 * `<deviceId>\n<cwd>` for a paired host's project. A list with no entry, or a session not in it, goes by creation.
	 */
	sessionOrder: Record<string, string[]>;
	/** Ids of sessions hidden from the lists until restored. */
	archivedSessions: string[];
	/** Footer shortcuts in `RAIL_PINS` order. */
	railPins: RailPin[];
	/** Session files hidden from other agents (`momo_*` tools refuse them). */
	agentHidden: string[];
	/** This computer's projects (cwds) whose notifications are muted; a folder under one or a worktree of one is too (`isMutedFolder`). */
	mutedGroups: string[];
	/** Session files whose notifications are muted (a session row's menu); this computer's sessions only. */
	mutedSessions: string[];
	/** The group each project is filed under (cwd → the group's name); a group lives while a project names it. */
	projectGroups: Record<string, string>;
	/** A project's chosen color (cwd → one of `PROJECT_COLORS`), drawn on its header's glyph. */
	projectColors: Record<string, string>;
	/** A project's chosen emoji (cwd → the emoji), drawn in place of its folder glyph. */
	projectEmoji: Record<string, string>;
	/** A session's chosen emoji (session file → the emoji), drawn before its title. */
	sessionEmoji: Record<string, string>;
	/**
	 * The parent the person gave a session (session file → its parent's session file), over the automatic opener;
	 * `""` = no parent, even where an agent opened it.
	 */
	sessionParents: Record<string, string>;
	/** How every session list's rows sort (the sidebar header's options; Orca's Sort by). `manual` is the person's order. */
	sessionSort: SessionSort;
	/** A project's rows idle past `SESSION_SLEEP_AFTER_MS` fold under its "N sleeping" line (Orca's Hide sleeping). */
	hideSleeping: boolean;
}

/**
 * The orders a session list can take, after Orca's `WORKSPACE_SORT_BY_CHOICES` (shared/workspace-view/
 * workspace-view-options.ts:27-41) without its Project order (code sessions are always grouped by project):
 * `manual` pins, then the person's order, then creation (the default), `smart` the ones that need the person, then
 * working ones, then the most recent, `recent` the most recent activity, `name` the title.
 */
export const SESSION_SORTS = ["manual", "smart", "recent", "name"] as const;
export type SessionSort = (typeof SESSION_SORTS)[number];

/** The keyed text entries one `set-entry` change sets, each `Record<key, string>`. */
export const SIDEBAR_ENTRY_FIELDS = [
	"projectGroups",
	"projectColors",
	"projectEmoji",
	"sessionEmoji",
	"sessionParents",
] as const;
export type SidebarEntryField = (typeof SIDEBAR_ENTRY_FIELDS)[number];
/** Entries kept per field, the newest set last; the oldest go first. */
const MAX_ENTRIES = 500;

/**
 * One change to the blob, naming only what it sets. A pin or a flag is set, never toggled, so two pages that both
 * mean "pinned" leave it pinned. Each is applied to the value stored at that moment, not to the sender's copy.
 */
export type SidebarChange =
	| { op: "set-group-pinned"; cwd: string; pinned: boolean }
	| { op: "set-group-muted"; cwd: string; muted: boolean }
	| { op: "set-session-pinned"; path: string; pinned: boolean }
	| { op: "set-session-muted"; path: string; muted: boolean }
	| { op: "set-agent-hidden"; path: string; hidden: boolean }
	/** An empty or absent alias shows the folder's own name again. */
	| { op: "set-group-alias"; cwd: string; alias: string | null }
	| { op: "set-group-order"; order: string[] }
	| { op: "set-session-order"; list: string; order: string[]; move?: { path: string; over: string } }
	| { op: "set-sessions-archived"; ids: string[]; archived: boolean }
	| { op: "set-rail-pin"; pin: RailPin; pinned: boolean }
	| { op: "touch-workspace"; cwd: string }
	/**
	 * One keyed entry: `value` null removes it. Text is trimmed and an empty text removes it, except a session's
	 * parent, whose `""` says "no parent".
	 */
	| { op: "set-entry"; field: SidebarEntryField; key: string; value: string | null }
	/** Every project filed under group `from` moves to group `to`, or out of any group (`null`). */
	| { op: "rename-project-group"; from: string; to: string | null }
	| { op: "set-session-sort"; sort: SessionSort }
	| { op: "set-hide-sleeping"; hide: boolean };

const MAX_RECENT_WORKSPACES = 100;
/** Lists whose session order is kept (the most recently ordered first), and sessions kept per list. */
const MAX_ORDERED_LISTS = 300;
const MAX_ORDERED_SESSIONS = 500;

function stringList(value: unknown): string[] {
	return Array.isArray(value)
		? value.filter((item): item is string => typeof item === "string" && item.length > 0)
		: [];
}

function validRailPins(value: unknown): RailPin[] {
	// An absent entry is "not chosen yet"; any saved array, empty included, is the user's choice.
	if (value === undefined) return [...DEFAULT_RAIL_PINS];
	if (!Array.isArray(value)) return [];
	return RAIL_PINS.filter(pin => value.includes(pin));
}

function validAliases(value: unknown): Record<string, string> {
	if (!value || typeof value !== "object" || Array.isArray(value)) return {};
	const out: Record<string, string> = {};
	for (const [cwd, alias] of Object.entries(value)) if (cwd && typeof alias === "string") out[cwd] = alias;
	return out;
}

function validSessionOrder(value: unknown): Record<string, string[]> {
	if (!value || typeof value !== "object" || Array.isArray(value)) return {};
	const out: Record<string, string[]> = {};
	for (const [list, order] of Object.entries(value).slice(-MAX_ORDERED_LISTS)) {
		if (!list || !Array.isArray(order)) continue;
		const paths = stringList(order);
		if (paths.length > 0) out[list] = paths.slice(0, MAX_ORDERED_SESSIONS);
	}
	return out;
}

function validRecencyMap(value: unknown): Record<string, number> {
	if (!value || typeof value !== "object" || Array.isArray(value)) return {};
	const result: Record<string, number> = {};
	for (const [key, timestamp] of Object.entries(value)) {
		if (key && typeof timestamp === "number" && Number.isFinite(timestamp) && timestamp > 0) {
			result[key] = timestamp;
		}
	}
	return result;
}

/** The stored blob as the sidebar holds it; malformed or missing parts fall back to defaults and unknown keys are dropped. */
export function readSidebarPrefs(value: unknown): SidebarPrefs {
	const blob = (value && typeof value === "object" ? value : {}) as Partial<Record<keyof SidebarPrefs, unknown>>;
	return {
		pinnedGroups: stringList(blob.pinnedGroups),
		pinnedSessions: stringList(blob.pinnedSessions),
		groupAliases: validAliases(blob.groupAliases),
		workspaceLastUsed: validRecencyMap(blob.workspaceLastUsed),
		groupOrder: stringList(blob.groupOrder),
		sessionOrder: validSessionOrder(blob.sessionOrder),
		archivedSessions: stringList(blob.archivedSessions),
		railPins: validRailPins(blob.railPins),
		agentHidden: stringList(blob.agentHidden),
		mutedGroups: stringList(blob.mutedGroups),
		mutedSessions: stringList(blob.mutedSessions),
		projectGroups: validAliases(blob.projectGroups),
		projectColors: validAliases(blob.projectColors),
		projectEmoji: validAliases(blob.projectEmoji),
		sessionEmoji: validAliases(blob.sessionEmoji),
		sessionParents: validAliases(blob.sessionParents),
		sessionSort: SESSION_SORTS.includes(blob.sessionSort as SessionSort)
			? (blob.sessionSort as SessionSort)
			: "manual",
		hideSleeping: blob.hideSleeping === true,
	};
}

/**
 * Whether a session folder's notifications are muted: its project (`worktrees` maps a linked worktree to the project it
 * was cut from) is a muted folder or lies under one. `/a/bc` is not under `/a/b`; both separators count.
 */
export function isMutedFolder(
	muted: readonly string[],
	worktrees: Readonly<Record<string, string>>,
	cwd: string,
): boolean {
	const project = worktrees[cwd] ?? cwd;
	return muted.some(
		folder =>
			project === folder ||
			(project.startsWith(folder) &&
				(/[\\/]$/.test(folder) || project[folder.length] === "/" || project[folder.length] === "\\")),
	);
}

function nextTimestamp(map: Record<string, number>, now: number): number {
	let latest = 0;
	for (const value of Object.values(map)) latest = Math.max(latest, value);
	return Math.max(now, latest + 1);
}

function touchedMap(
	current: Record<string, number>,
	key: string,
	timestamp: number,
	limit: number,
): Record<string, number> {
	const entries = Object.entries({ ...current, [key]: timestamp }).sort((a, b) => b[1] - a[1]);
	return Object.fromEntries(entries.slice(0, limit));
}

function withItem(list: string[], item: string, present: boolean): string[] {
	if (list.includes(item) === present) return list;
	return present ? [...list, item] : list.filter(entry => entry !== item);
}

function sameList(a: readonly string[], b: readonly string[]): boolean {
	return a.length === b.length && a.every((item, index) => item === b[index]);
}

type ListField =
	| "pinnedGroups"
	| "pinnedSessions"
	| "groupOrder"
	| "archivedSessions"
	| "agentHidden"
	| "mutedGroups"
	| "mutedSessions";

/** Empty when the list already holds `next`, so a change that changes nothing writes nothing. */
function listPatch(state: SidebarPrefs, field: ListField, next: string[]): Partial<SidebarPrefs> {
	return sameList(state[field], next) ? {} : { [field]: next };
}

/**
 * The fields `change` moves when applied to `state`, empty when it moves none. `now` is the clock the workspace MRU
 * stamps with; it only has to grow, so a sender's clock and main's may differ.
 */
export function sidebarPatch(
	state: SidebarPrefs,
	change: SidebarChange,
	now: number = Date.now(),
): Partial<SidebarPrefs> {
	switch (change.op) {
		case "set-group-pinned":
			return listPatch(state, "pinnedGroups", withItem(state.pinnedGroups, change.cwd, change.pinned));
		case "set-group-muted":
			return listPatch(state, "mutedGroups", withItem(state.mutedGroups, change.cwd, change.muted));
		case "set-session-pinned":
			return listPatch(state, "pinnedSessions", withItem(state.pinnedSessions, change.path, change.pinned));
		case "set-session-muted":
			return listPatch(state, "mutedSessions", withItem(state.mutedSessions, change.path, change.muted));
		case "set-agent-hidden":
			return listPatch(state, "agentHidden", withItem(state.agentHidden, change.path, change.hidden));
		case "set-group-alias": {
			const alias = change.alias?.trim() || undefined;
			if (state.groupAliases[change.cwd] === alias) return {};
			const groupAliases = { ...state.groupAliases };
			if (alias) groupAliases[change.cwd] = alias;
			else delete groupAliases[change.cwd];
			return { groupAliases };
		}
		case "set-group-order":
			return listPatch(state, "groupOrder", [...new Set(stringList(change.order))]);
		case "set-session-order": {
			// The list just ordered moves to the end, so the oldest ordered lists are the ones a cap drops.
			const { [change.list]: _previous, ...rest } = state.sessionOrder;
			return { sessionOrder: validSessionOrder({ ...rest, [change.list]: [...new Set(change.order)] }) };
		}
		case "set-sessions-archived": {
			const ids = stringList(change.ids);
			return listPatch(
				state,
				"archivedSessions",
				change.archived
					? [...new Set([...state.archivedSessions, ...ids])]
					: state.archivedSessions.filter(id => !ids.includes(id)),
			);
		}
		case "set-rail-pin": {
			if (state.railPins.includes(change.pin) === change.pinned) return {};
			return {
				railPins: change.pinned
					? RAIL_PINS.filter(item => item === change.pin || state.railPins.includes(item))
					: state.railPins.filter(item => item !== change.pin),
			};
		}
		case "touch-workspace":
			return {
				workspaceLastUsed: touchedMap(
					state.workspaceLastUsed,
					change.cwd,
					nextTimestamp(state.workspaceLastUsed, now),
					MAX_RECENT_WORKSPACES,
				),
			};
		case "set-entry": {
			const value = change.field === "sessionParents" ? change.value : change.value?.trim() || null;
			const current = state[change.field];
			if ((current[change.key] ?? null) === value) return {};
			const { [change.key]: _previous, ...rest } = current;
			const entries = value === null ? rest : { ...rest, [change.key]: value };
			return { [change.field]: Object.fromEntries(Object.entries(entries).slice(-MAX_ENTRIES)) };
		}
		case "rename-project-group": {
			const to = change.to?.trim() || null;
			if (to === change.from) return {};
			let moved = false;
			const projectGroups: Record<string, string> = {};
			for (const [cwd, group] of Object.entries(state.projectGroups)) {
				if (group !== change.from) projectGroups[cwd] = group;
				else {
					moved = true;
					if (to !== null) projectGroups[cwd] = to;
				}
			}
			return moved ? { projectGroups } : {};
		}
		case "set-session-sort":
			return state.sessionSort === change.sort ? {} : { sessionSort: change.sort };
		case "set-hide-sleeping":
			return state.hideSleeping === change.hide ? {} : { hideSleeping: change.hide };
	}
}

/**
 * Drops every `workspaceLastUsed` key matching `folder` (for example when a bot is deleted so its folder does not
 * linger in `prefs.json`'s recent workspaces). Returns `{ changed: false }` when no entry matched.
 */
export function withoutWorkspaceLastUsed(
	raw: unknown,
	folder: string,
	samePath: (a: string, b: string) => boolean,
): { changed: boolean; next: SidebarPrefs } {
	const state = readSidebarPrefs(raw);
	const kept: Record<string, number> = {};
	let changed = false;
	for (const [cwd, at] of Object.entries(state.workspaceLastUsed)) {
		if (samePath(cwd, folder)) changed = true;
		else kept[cwd] = at;
	}
	return changed ? { changed: true, next: { ...state, workspaceLastUsed: kept } } : { changed: false, next: state };
}
