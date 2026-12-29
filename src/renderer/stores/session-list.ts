/**
 * Shared session list, one feed per scope. Every `useSessionList` consumer
 * (sidebar, split workspace, tab housekeeping, tray sync, title bar,
 * workspace dialog) reads the same feed, so a SESSIONS_CHANGED burst costs one
 * debounced `sessions.list` instead of one per mounted consumer.
 *
 * The global list is numbered (`shared/session-list-delta.ts`): main keeps one
 * copy per computer and pushes what changed with each SESSIONS_CHANGED. A feed
 * holding the version a change starts from applies it and asks nothing; any
 * other (no copy yet, a change missed while released or behind a dropped link)
 * reads the whole list once.
 *
 * Layering that keeps the sidebar calm (the "twitch/ghosting" fix):
 * - The loading state shows ONLY on the initial load.
 * - SessionIndex watcher events fire per session-file append (constantly
 *   while agents stream), so event-driven reads are DEBOUNCED (trailing
 *   350ms) and update silently — NO animation on background churn. Changes
 *   that never rest are read every 2 s instead (`REFRESH_MAX_WAIT_MS`).
 * - One read in flight per feed; a refresh asked for meanwhile runs once
 *   after it, so the last change is never missed.
 * - Rows whose path, modified time, size, title and kind are unchanged keep
 *   their object, and an unchanged list keeps the array: memoized rows and
 *   selectors skip work on the common "another session grew" refresh.
 * - User-initiated deletion/rename updates the row locally before the
 *   refresh reconciles authoritatively.
 */
import { createStore, type StoreApi } from "zustand/vanilla";
import type { SessionInfo } from "../../shared/ipc-types";
import type { NativeSessionDeleteTarget } from "../../shared/native-session";
import {
	applySessionListDelta,
	indexSessionRows,
	olderSessionListVersion,
	type SessionRowIndex,
	sameSessionRow,
	type VersionedSessionList,
} from "../../shared/session-list-delta";
import { snapshotNs, snapshots } from "../lib/snapshot-cache";
import { deletedNames, removeTranscriptSnapshots } from "../lib/transcript-snapshot";

export type SessionListScope = "local" | "global";

export interface SessionListState {
	ownerCatalog?: boolean;
	sessions: SessionInfo[];
	isLoading: boolean;
	/** A live read of the index has answered since this app started: the rows are what exists, not a last-known snapshot. */
	live: boolean;
	/** Set when the last read failed; an empty list must not claim "nothing here". */
	error: string | null;
}

export interface SessionListFeed {
	/** The exact host rows, including byte counts, for snapshots and readers that need file sizes. */
	store: StoreApi<SessionListState>;
	/** List and title subscribers do not display file sizes. */
	view: Omit<StoreApi<SessionListState>, "setState">;
	/** Hold the feed open (subscription + initial load); returns the release. */
	retain: () => () => void;
	refresh: (showSpinner?: boolean) => void;
	deleteSession: (path: string, target?: NativeSessionDeleteTarget) => Promise<void>;
	renameSession: (path: string, name: string) => Promise<void>;
}

interface ManagedSessionListFeed extends SessionListFeed {
	forgetSession: (path: string) => void;
}

const REFRESH_DEBOUNCE_MS = 350;
/**
 * Changes that keep coming put their read off no longer than this: a paired host at work announces one about every
 * 300 ms, so waiting for quiet alone kept an old (or empty) list on screen for as long as it worked.
 */
const REFRESH_MAX_WAIT_MS = 2_000;

const INITIAL_STATE: SessionListState = { sessions: [], isLoading: true, live: false, error: null };
/** The index is the newest rows only: the sidebar groups and pages what it shows, and the live read brings the rest. */
const SNAPSHOT_ROWS = 150;
const SNAPSHOT_DELAY_MS = 1500;

/**
 * The same row as before: its journal (modified, size, title, kind) and what a paired host says of it beside the
 * journal (who opened it, whether a tab there holds it, its children's verdict), which change with no journal write.
 */
function reconcile(previous: SessionInfo[], fetched: SessionInfo[], index: SessionRowIndex | null): SessionInfo[] {
	const byPath = index?.rows === previous ? index.byPath : new Map(previous.map(session => [session.path, session]));
	let changed = previous.length !== fetched.length;
	const next = fetched.map((session, index) => {
		const prev = byPath.get(session.path);
		const kept = prev && sameSessionRow(prev, session) ? prev : session;
		if (kept !== previous[index]) changed = true;
		return kept;
	});
	return changed ? next : previous;
}

/** Compare consecutive raw lists once per feed, even when many views share it. */
function sameListView(before: SessionListState, after: SessionListState): boolean {
	if (
		before.live !== after.live ||
		before.ownerCatalog !== after.ownerCatalog ||
		before.error !== after.error ||
		before.isLoading !== after.isLoading ||
		before.sessions.length !== after.sessions.length
	)
		return false;
	return after.sessions.every((row, i) => {
		const old = before.sessions[i];
		return row === old || (row.size !== old.size && sameSessionRow({ ...old, size: row.size }, row));
	});
}

/** A held list whose read failed reads again after this, doubling up to {@link READ_RETRY_MAX_MS}. */
export const READ_RETRY_MS = 2_000;
export const READ_RETRY_MAX_MS = 30_000;

/** Feeds someone shows right now (`retain`ed). */
const heldRefreshes = new Set<() => Promise<boolean>>();

function createSessionListFeed(scope: SessionListScope, device: string | undefined): ManagedSessionListFeed {
	const ns = snapshotNs(device);
	const seeded = snapshots().read<SessionInfo[]>("sessions", ns, scope)?.value;
	const store = createStore<SessionListState>()(() =>
		Array.isArray(seeded) && seeded.length > 0
			? { sessions: seeded, isLoading: false, live: false, error: null }
			: INITIAL_STATE,
	);
	const view = createStore<SessionListState>()(store.getState);
	store.subscribe((next, previous) => {
		if (!sameListView(previous, next)) view.setState(next, true);
	});
	/** The rows this feed last wrote to its snapshot (its first {@link SNAPSHOT_ROWS}, the objects themselves). */
	let savedRows: readonly SessionInfo[] | null = null;
	let saveTimer: number | undefined;
	/** Whether the snapshot lacks `rows`: not the rows this feed last wrote, or that write is no longer what it holds. */
	const unsaved = (rows: readonly SessionInfo[]): boolean => {
		const count = Math.min(rows.length, SNAPSHOT_ROWS);
		if (savedRows === null || savedRows.length !== count) return true;
		for (let i = 0; i < count; i++) if (savedRows[i] !== rows[i]) return true;
		return !snapshots().keep("sessions", ns, scope);
	};
	/**
	 * Writes the rows shown once they rest. Only new rows (`changed`) put the write off again; rows the snapshot already
	 * holds schedule nothing and serialize nothing, and an answer that changed nothing leaves a pending write alone.
	 */
	const remember = (changed: boolean) => {
		if (saveTimer !== undefined && !changed) return;
		window.clearTimeout(saveTimer);
		saveTimer = undefined;
		if (!unsaved(store.getState().sessions)) return;
		saveTimer = window.setTimeout(() => {
			saveTimer = undefined;
			const rows = store.getState().sessions;
			if (!unsaved(rows)) return;
			const head = rows.slice(0, SNAPSHOT_ROWS);
			savedRows = snapshots().write("sessions", ns, scope, head) ? head : null;
		}, SNAPSHOT_DELAY_MS);
	};
	/**
	 * What the last deletion check of the local list's copy saw: the global rows it held against, and that copy's stored
	 * text. The same rows against the same text find the same thing, so they are not parsed and compared again.
	 */
	let fenced: { rows: readonly SessionInfo[]; text: string | null } | null = null;
	let holders = 0;
	/** Bumped on release or deletion: answers taken before either are dropped. */
	let generation = 0;
	let loaded = false;
	let inFlight = false;
	let queued = false;
	let debounceTimer: number | undefined;
	/** Runs from the first change still waiting for its read, and is not put off by the ones after it. */
	let maxWaitTimer: number | undefined;
	/** The longest wait ran out while a read was under way: the next one is due, after a rest of its own. */
	let overdue = false;
	let retryTimer: number | undefined;
	/** Failed reads in a row while held: each retry waits longer (`READ_RETRY_MS`, doubled, at most `READ_RETRY_MAX_MS`). */
	let failures = 0;
	let unsubscribe: (() => void) | null = null;
	/** The global list at the version main numbered it (`listShared`): a pushed change of that version applies here. */
	let copy: VersionedSessionList | null = null;
	let index: SessionRowIndex | null = null;
	/** The newest version a change named while a read was under way: the read's answer must be at least that one. */
	let announced: string | null = null;
	let activeWaiters: Array<(success: boolean) => void> = [];
	let nextWaiters: Array<(success: boolean) => void> = [];
	const cancelWaiters = () => {
		for (const resolve of [...activeWaiters, ...nextWaiters]) resolve(false);
		activeWaiters = [];
		nextWaiters = [];
	};

	const accept = (answer: SessionInfo[] | VersionedSessionList): void => {
		loaded = true;
		failures = 0;
		const state = store.getState();
		const list = Array.isArray(answer) ? answer : answer.sessions;
		// An indexed delta already reused the displayed row objects. A full read or an optimistic edit
		// still needs reconciliation, and the next delta must use exactly the objects it produced.
		const sessions =
			index?.rows === list && copy?.sessions === state.sessions ? list : reconcile(state.sessions, list, index);
		copy = Array.isArray(answer) ? null : { ...answer, sessions };
		const sources = copy?.sources;
		const ownerCatalog = sources && true;
		const verified = copy?.version !== "" && (!sources || Object.values(sources).every(Boolean));
		if (!copy?.version || !verified) index = null;
		else if (index?.rows !== sessions) index = indexSessionRows(sessions);
		if (
			sessions !== state.sessions ||
			state.isLoading ||
			state.live !== verified ||
			state.ownerCatalog !== ownerCatalog ||
			state.error !== null
		)
			store.setState({
				sessions,
				ownerCatalog,
				isLoading: false,
				live: verified,
				error: null,
			});
		remember(sessions !== state.sessions);
		// The global list holds every session, so a row of the local list's last-known copy it lacks was deleted,
		// possibly on another device: dropped now, before that list next paints it (a phone reload, a mount). Checked
		// again whenever either side moved: these rows, or that copy (whoever wrote it).
		if (verified && scope === "global") {
			const text = snapshots().peek("sessions", ns, "local");
			if (fenced === null || fenced.rows !== sessions || fenced.text !== text) {
				if (text !== null) {
					const live = index?.byPath ?? new Set(sessions.map(session => session.path));
					const cached = snapshots().read<SessionInfo[]>("sessions", ns, "local")?.value;
					if (Array.isArray(cached) && cached.some(session => !live.has(session.path)))
						snapshots().write(
							"sessions",
							ns,
							"local",
							cached.filter(session => live.has(session.path)),
						);
				}
				// What the copy holds after the check (pruned, or dropped by `read` as unreadable or aged out).
				fenced = { rows: sessions, text: text === null ? null : snapshots().peek("sessions", ns, "local") };
			}
		}
	};

	/** The global feed reads the numbered list; a folder's list is read as it is. */
	const read = (): Promise<SessionInfo[] | VersionedSessionList> =>
		scope === "global" ? window.omp.sessions.listShared(device) : window.omp.sessions.list(scope, device);

	const dropPendingRead = (): void => {
		window.clearTimeout(debounceTimer);
		window.clearTimeout(maxWaitTimer);
		maxWaitTimer = undefined;
		overdue = false;
	};

	/** Read once the changes rest, or at the latest after {@link REFRESH_MAX_WAIT_MS} of them. */
	const refreshSoon = (): void => {
		window.clearTimeout(debounceTimer);
		debounceTimer = window.setTimeout(() => {
			dropPendingRead();
			refresh();
		}, REFRESH_DEBOUNCE_MS);
		maxWaitTimer ??= window.setTimeout(() => {
			dropPendingRead();
			// Queued behind a slow read it would start the moment that one ends, and reads would never pause.
			if (inFlight) overdue = true;
			else refresh();
		}, REFRESH_MAX_WAIT_MS);
	};

	const refresh = (showSpinner = false): void => {
		if (showSpinner && !loaded && !store.getState().isLoading && store.getState().sessions.length === 0)
			store.setState({ isLoading: true });
		if (inFlight) {
			queued = true;
			return;
		}
		inFlight = true;
		activeWaiters = nextWaiters;
		nextWaiters = [];
		let success = false;
		let stale = false;
		const version = generation;
		read()
			.then(
				answer => {
					if (version !== generation) return;
					accept(answer);
					if (Array.isArray(answer)) {
						success = true;
						return;
					}
					if (
						announced !== null &&
						(olderSessionListVersion(answer.version, announced) ||
							answer.version.split(".")[0] !== announced.split(".")[0])
					) {
						queued = true;
						stale = true;
					} else {
						success = true;
					}
				},
				(cause: unknown) => {
					// A read that never answered is not a read that found nothing — the
					// sidebar would otherwise claim "no sessions yet" for a failure.
					if (version !== generation) return;
					store.setState({ error: cause instanceof Error ? cause.message : String(cause), isLoading: false });
					// The rows on screen may be a last-known copy (a paired host's from before sessions were deleted there):
					// a list someone shows reads again until one answers, instead of waiting for the next change push.
					if (holders > 0) {
						window.clearTimeout(retryTimer);
						const wait = Math.min(READ_RETRY_MS * 2 ** failures, READ_RETRY_MAX_MS);
						failures++;
						retryTimer = window.setTimeout(() => refresh(), wait);
					}
				},
			)
			.finally(() => {
				if (version !== generation) return;
				if (stale) nextWaiters.unshift(...activeWaiters);
				else for (const resolve of activeWaiters) resolve(success);
				activeWaiters = [];
				inFlight = false;
				announced = null;
				if (queued) {
					queued = false;
					overdue = false;
					refresh();
				} else if (overdue) {
					dropPendingRead();
					refreshSoon();
				}
			});
	};

	const refreshHeld = (): Promise<boolean> => {
		const { promise, resolve } = Promise.withResolvers<boolean>();
		nextWaiters.push(resolve);
		refresh();
		return promise;
	};

	const retain = (): (() => void) => {
		holders++;
		if (holders === 1) {
			unsubscribe = window.omp.events.onSessionsChanged(change => {
				// Another machine's list changed: this one's rows are as they were.
				if (change.device !== device) return;
				const delta = scope === "global" ? change.list : undefined;
				if (delta && inFlight) {
					// The read under way answers it (main answers after every change it pushed before).
					announced = delta.version;
					return;
				}
				if (delta && copy?.version === delta.base) {
					if (copy.sessions !== store.getState().sessions) index = null;
					accept({
						sources: delta.sources ?? copy.sources,
						version: delta.version,
						sessions: applySessionListDelta(copy.sessions, delta, index),
					});
					return;
				}
				if (delta && copy?.version === delta.version) return;
				refreshSoon();
			});
			refresh(true);
			heldRefreshes.add(refreshHeld);
		}
		return () => {
			holders--;
			if (holders > 0) return;
			dropPendingRead();
			window.clearTimeout(retryTimer);
			failures = 0;
			unsubscribe?.();
			unsubscribe = null;
			heldRefreshes.delete(refreshHeld);
			// Nobody shows the list: it keeps the last rows (the next holder paints them at once) and
			// reads again in place; answers to the read that was in flight are dropped.
			generation++;
			cancelWaiters();
			loaded = false;
			index = null;
			inFlight = false;
			queued = false;
			if (store.getState().isLoading || store.getState().error) store.setState({ isLoading: false, error: null });
		};
	};

	return {
		store,
		view,
		retain,
		refresh,
		forgetSession: path => {
			// Both scopes may already be reading the row that was just deleted.
			generation++;
			cancelWaiters();
			inFlight = false;
			queued = false;
			copy = null;
			index = null;
			announced = null;
			dropPendingRead();
			window.clearTimeout(retryTimer);
			failures = 0;
			store.setState({ sessions: store.getState().sessions.filter(session => session.path !== path) });
			if (holders > 0) refresh();
		},
		deleteSession: async (path, target) => {
			// Its other names, before a push takes the row off the list.
			const row = store.getState().sessions.find(session => session.path === path);
			const answer = await (target?.backend !== undefined || target?.resumeHandle !== undefined
				? window.omp.sessions.delete(path, device, target)
				: device === undefined
					? window.omp.sessions.delete(path)
					: window.omp.sessions.delete(path, device));
			// A closed native conversation's row knows its journal alone: only the host can name the ids tabs opened it by.
			removeTranscriptSnapshots([path, row?.sessionRef, row?.viewPath, row?.id, ...deletedNames(answer)], device);
			// Every list of this device drops it now, held or not, and so does each one's last-known copy: a list nobody
			// shows would otherwise paint the deleted row again on its next mount (or the next launch) until its read.
			for (const each of ["local", "global"] as const) {
				feeds.get(device === undefined ? each : `${each}:${device}`)?.forgetSession(path);
				const cached = snapshots().read<SessionInfo[]>("sessions", ns, each)?.value;
				if (Array.isArray(cached) && cached.some(session => session.path === path))
					snapshots().write(
						"sessions",
						ns,
						each,
						cached.filter(session => session.path !== path),
					);
			}
			if (holders === 0) refresh();
		},
		renameSession: async (path, name) => {
			await (device === undefined
				? window.omp.sessions.rename(path, name)
				: window.omp.sessions.rename(path, name, device));
			store.setState({
				sessions: store
					.getState()
					.sessions.map(session => (session.path === path ? { ...session, title: name } : session)),
			});
			refresh();
		},
	};
}

const feeds = new Map<string, ManagedSessionListFeed>();

/** One feed per scope and device (`device` = paired host deviceId; absent = this device). */
export function sessionListFeed(scope: SessionListScope, device?: string): SessionListFeed {
	const key = device === undefined ? scope : `${scope}:${device}`;
	const feed = feeds.get(key) ?? createSessionListFeed(scope, device);
	feeds.set(key, feed);
	return feed;
}

/** Read every shown list again: a web page whose link dropped missed the SESSIONS_CHANGED pushes (web/resync-page.ts). */
export async function refreshHeldSessionLists(): Promise<boolean> {
	const results = await Promise.all([...heldRefreshes].map(refresh => refresh()));
	return results.every(Boolean);
}

/** Tests: forget every feed, so rows kept from an earlier mount cannot leak into the next. */
export function resetSessionListFeeds(): void {
	feeds.clear();
}
