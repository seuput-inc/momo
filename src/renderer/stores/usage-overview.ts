/**
 * The registered accounts' usage as the core's usage book answers it (`usage:overview`,
 * `crates/core/src/usage`): one read shared by the status bar strip, the usage popover, the phone's sidebar block
 * and Insights › Usage. The popover's mode (Detailed / Compact), order and the accounts whose usage the person turned
 * off are remembered per device (pref `usagePopover`, mirrored in localStorage for the first frame); the last overview
 * paints at once from the snapshot cache and the live read replaces it in place (no-loading-screens).
 *
 * The core reads every Claude Code, Codex and Antigravity account's usage itself (`usage:refresh`, no tab needed): the
 * read loop asks it on its own (the core paces each account), the refresh button asks it at once (`force`).
 */
import { create } from "zustand";
import {
	DEFAULT_USAGE_SORT,
	isUsageSort,
	nextUsageSort,
	type UsageOverview,
	type UsageSort,
} from "../../shared/usage-overview";
import { snapshots } from "../lib/snapshot-cache";

export type UsageViewMode = "detailed" | "compact";

export const USAGE_POPOVER_PREF = "usagePopover";
const MIRROR_KEY = "omp.usagePopover";
const SNAPSHOT_NS = "local";
const SNAPSHOT_KEY = "overview";
const SNAPSHOT_DELAY_MS = 1500;

interface UsagePrefs {
	mode: UsageViewMode;
	sort: UsageSort;
	/** Accounts whose usage the person turned off: left out of the strip and never read by the core. */
	hidden: string[];
}

const DEFAULT_PREFS: UsagePrefs = { mode: "detailed", sort: DEFAULT_USAGE_SORT, hidden: [] };

export function parseUsagePrefs(value: unknown): UsagePrefs {
	if (!value || typeof value !== "object") return DEFAULT_PREFS;
	const raw = value as Record<string, unknown>;
	return {
		mode: raw.mode === "compact" ? "compact" : "detailed",
		sort: isUsageSort(raw.sort) ? raw.sort : DEFAULT_USAGE_SORT,
		hidden: Array.isArray(raw.hidden)
			? raw.hidden.filter((id): id is string => typeof id === "string").slice(0, 200)
			: [],
	};
}

function readMirror(): UsagePrefs {
	try {
		const raw = localStorage.getItem(MIRROR_KEY);
		return parseUsagePrefs(raw === null ? null : JSON.parse(raw));
	} catch {
		return DEFAULT_PREFS;
	}
}

function savePrefs(prefs: UsagePrefs): void {
	try {
		localStorage.setItem(MIRROR_KEY, JSON.stringify(prefs));
	} catch {
		// The pref below still carries it.
	}
	try {
		void window.omp.prefs.set(USAGE_POPOVER_PREF, prefs).catch(() => {});
	} catch {
		// No bridge (a test, a page still booting): the mirror carries it.
	}
}

function lastOverview(): UsageOverview | null {
	try {
		const hit = snapshots().read<UsageOverview>("usage", SNAPSHOT_NS, SNAPSHOT_KEY);
		return hit && Array.isArray(hit.value?.entries) ? hit.value : null;
	} catch {
		return null;
	}
}

let snapshotTimer: ReturnType<typeof setTimeout> | undefined;
function rememberOverview(overview: UsageOverview): void {
	clearTimeout(snapshotTimer);
	snapshotTimer = setTimeout(() => {
		try {
			snapshots().write("usage", SNAPSHOT_NS, SNAPSHOT_KEY, overview);
		} catch {
			// A full storage only costs the next first frame its figures.
		}
	}, SNAPSHOT_DELAY_MS);
}

interface UsageOverviewState extends UsagePrefs {
	/** The last overview: the live read's once it lands, the snapshot's before it. */
	overview: UsageOverview | null;
	/** Whether `overview` came from a live read of this page. */
	live: boolean;
	/** Why the latest read failed; `null` once one succeeds. */
	error: string | null;
	/** A refresh the person asked for is running. */
	refreshing: boolean;
	/** The entry Insights › Usage opens on (a popover row's click); null for every account. */
	focusKey: string | null;
	focus: (key: string | null) => void;
	/** The entry the popover's detail panel shows; null while it is closed. */
	detailKey: string | null;
	openDetail: (key: string | null) => void;
	/** Reads the overview in the current order; a newer read's answer wins. */
	load: () => Promise<void>;
	/** The loop's read: the core reads the accounts it has not read lately, then answers the overview. */
	autoRefresh: () => Promise<void>;
	/**
	 * The person's refresh: the core reads every account's usage at once, and `readTab(true)` has the focused tab's
	 * omp probe its providers again (which feeds the book); then the overview is read.
	 */
	refresh: (readTab?: (refresh: boolean) => Promise<unknown>) => Promise<void>;
	/** Turns an account's usage off (left out of the strip, never read) or back on. */
	setHidden: (accountId: string, hidden: boolean) => void;
	setMode: (mode: UsageViewMode) => void;
	/** Most used → least used → by name → most used. */
	cycleSort: () => void;
	/** Restores the saved mode and order (the mirror already painted them). */
	hydrate: () => Promise<void>;
	reset: () => void;
}

let latestRead = 0;

function initial(): Pick<
	UsageOverviewState,
	"overview" | "live" | "error" | "refreshing" | "focusKey" | "detailKey" | "mode" | "sort" | "hidden"
> {
	return {
		overview: lastOverview(),
		live: false,
		error: null,
		refreshing: false,
		focusKey: null,
		detailKey: null,
		...readMirror(),
	};
}

function prefsOf(state: UsagePrefs): UsagePrefs {
	return { mode: state.mode, sort: state.sort, hidden: state.hidden };
}

export const useUsageOverviewStore = create<UsageOverviewState>((set, get) => ({
	...initial(),
	load: async () => {
		const read = ++latestRead;
		try {
			const overview = await window.omp.usage.overview(get().sort);
			if (read !== latestRead) return;
			set({ overview, live: true, error: null });
			rememberOverview(overview);
		} catch (cause) {
			if (read !== latestRead) return;
			set({ error: cause instanceof Error ? cause.message : String(cause) });
		}
	},
	autoRefresh: async () => {
		const usage = window.omp?.usage;
		if (!usage?.refresh) return get().load();
		const read = ++latestRead;
		try {
			const overview = await usage.refresh({ sort: get().sort, exclude: get().hidden });
			if (read !== latestRead) return;
			set({ overview, live: true, error: null });
			rememberOverview(overview);
		} catch {
			// An older host without the core's reader: the plain read still answers.
			if (read === latestRead) await get().load();
		}
	},
	refresh: async readTab => {
		if (get().refreshing) return;
		set({ refreshing: true });
		try {
			const usage = window.omp?.usage;
			await Promise.all([
				usage?.refresh?.({ sort: get().sort, force: true, exclude: get().hidden }).catch(() => undefined),
				readTab?.(true).catch(() => undefined),
			]);
			await get().load();
		} finally {
			set({ refreshing: false });
		}
	},
	setHidden: (accountId, hidden) => {
		const others = get().hidden.filter(id => id !== accountId);
		const next = hidden ? [...others, accountId] : others;
		set({ hidden: next });
		savePrefs({ ...prefsOf(get()), hidden: next });
	},
	focus: key => set({ focusKey: key }),
	openDetail: key => set({ detailKey: key }),
	setMode: mode => {
		if (get().mode === mode) return;
		set({ mode });
		savePrefs({ ...prefsOf(get()), mode });
	},
	cycleSort: () => {
		const sort = nextUsageSort(get().sort);
		set({ sort });
		savePrefs({ ...prefsOf(get()), sort });
		void get().load();
	},
	hydrate: async () => {
		try {
			const saved = await window.omp.prefs.get(USAGE_POPOVER_PREF);
			if (saved === null || saved === undefined) return;
			const prefs = parseUsagePrefs(saved);
			const before = get().sort;
			set(prefs);
			if (prefs.sort.key !== before.key || prefs.sort.order !== before.order) void get().load();
		} catch {
			// The mirror stands.
		}
	},
	reset: () => {
		latestRead++;
		clearTimeout(snapshotTimer);
		set({ ...initial(), overview: null });
	},
}));
