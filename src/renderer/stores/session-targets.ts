/**
 * What each listed session works in (`shared/session-target.ts`), as the computer that runs it resolved it, and each
 * repository's picture. Rows and the work board read it here, never on their own: `requestSessionTargets` asks the
 * session's computer (`window.omp.sessions.targets`, routed by `device`, so a paired host's rows and the phone page
 * read the host's facts) for the rows it has not asked about at their journal's stamp, 24 at a time, and then
 * `sessions.artwork` once per repository whose picture was not looked up yet. A window coming back to the front asks
 * again about every row it holds not asked about in the last `FOCUS_REFRESH_MS` (a branch switched in a terminal
 * writes no journal). An answer that says what is known changes nothing: no view re-renders and no snapshot is written.
 * Views read their own part (`useSessionTargetsOn`, `useSessionTargetOf`), never the whole store.
 *
 * The last answers paint the next launch's first frame (`lib/last-read.ts`, one entry per computer: targets without
 * pictures, and the newest pictures by repository), so a row never starts on a letter mark it had a picture for.
 */
import { useMemo } from "react";
import { create } from "zustand";
import { useShallow } from "zustand/react/shallow";
import {
	SESSION_TARGET_BATCH,
	type SessionArtwork,
	type SessionTarget,
	type SessionTargetQuery,
} from "../../shared/session-target";
import { lastRead, rememberRead } from "../lib/last-read";
import { withChanged } from "../lib/same-value";

/** A call that failed (handlers not there yet, a dropped link) may be asked again after this. */
export const TARGETS_RETRY_MS = 10_000;
/**
 * A window coming back to the front asks again only about rows not asked about for this long: switching windows back
 * and forth asked about every row each time (Windows, 70 worktrees and 20 tabs).
 */
export const FOCUS_REFRESH_MS = 15_000;
/** Pictures kept for the next launch per computer; the rest are looked up again (they are cached there). */
const PERSISTED_ARTWORKS = 40;
const SNAPSHOT_KEY = "session-targets";

/** The key of a session or a repository root on a computer (`device` undefined: this one). */
export const targetKey = (device: string | undefined, path: string) => `${device ?? ""}\n${path}`;

interface SessionTargetsState {
	/** By `targetKey(device, sessionPath)`; null: the folder is gone or could not be read. Absent: not answered. */
	targets: Readonly<Record<string, SessionTarget | null>>;
	/** By `targetKey(device, root)`; null: the repository has no picture. Absent: not looked up yet. */
	artworks: Readonly<Record<string, SessionArtwork | null>>;
}

export const useSessionTargets = create<SessionTargetsState>(() => ({ targets: {}, artworks: {} }));

/** What `resolveRowTarget` reads. */
export type SessionTargetMaps = Readonly<SessionTargetsState>;
const NO_ENTRIES: Readonly<Record<string, never>> = {};

function entriesFrom<T>(record: Readonly<Record<string, T>>, prefix: string): Readonly<Record<string, T>> {
	const own: Record<string, T> = {};
	for (const [key, value] of Object.entries(record)) if (key.startsWith(prefix)) own[key] = value;
	return own;
}

function entryOf<T>(record: Readonly<Record<string, T>>, key: string): Readonly<Record<string, T>> {
	const value = record[key];
	return value === undefined ? NO_ENTRIES : { [key]: value };
}

/** Both maps narrowed by the selectors: the same objects until an entry they keep changes. */
function useNarrowed(
	targets: (state: SessionTargetsState) => SessionTargetsState["targets"],
	artworks: (state: SessionTargetsState) => SessionTargetsState["artworks"],
): SessionTargetMaps {
	const ownTargets = useSessionTargets(useShallow(targets));
	const ownArtworks = useSessionTargets(useShallow(artworks));
	return useMemo(() => ({ targets: ownTargets, artworks: ownArtworks }), [ownTargets, ownArtworks]);
}

/** Every row of one computer (`device` undefined: this one): another computer's answers re-render nothing. */
export function useSessionTargetsOn(device: string | undefined): SessionTargetMaps {
	const prefix = targetKey(device, "");
	return useNarrowed(
		state => entriesFrom(state.targets, prefix),
		state => entriesFrom(state.artworks, prefix),
	);
}

/** One session's row and its repository's picture (none without a session): another row's answer re-renders nothing. */
export function useSessionTargetOf(device: string | undefined, sessionPath: string | undefined): SessionTargetMaps {
	const key = sessionPath === undefined ? undefined : targetKey(device, sessionPath);
	return useNarrowed(
		state => (key === undefined ? NO_ENTRIES : entryOf(state.targets, key)),
		state => {
			const root = key === undefined ? undefined : state.targets[key]?.repository?.root;
			return root ? entryOf(state.artworks, targetKey(device, root)) : NO_ENTRIES;
		},
	);
}

/** One row to ask about: its query and the stamp (its journal's time) its answer holds for. */
export interface SessionTargetRow extends SessionTargetQuery {
	stamp?: string;
}

/** The latest lookup for each session and each repository picture. */
interface Lookup {
	retryAt?: number;
}
/** `at`: when it was asked, for the focus refresh's wait. */
type TargetLookup = Lookup & Pick<SessionTargetRow, "cwd" | "stamp"> & { at: number };
const asked = new Map<string, TargetLookup>();
const askedArtwork = new Map<string, Lookup>();
/** The rows each computer's views hold, for the ask on focus. */
const held = new Set<{ device: string | undefined; rows: readonly SessionTargetRow[] }>();
const hydrated = new Set<string>();
/**
 * What no view holds any more is kept for a view that comes back, up to this many rows, and pictures (each a small PNG's
 * data URL), in all. Rows on screen always stay.
 */
export const TARGETS_KEPT = 2000;
export const ARTWORKS_KEPT = 200;

/** The oldest of `keys` nobody holds, once there are more than `limit`: well under it, so one more does not do this again. */
function unheld(keys: Iterable<string>, limit: number, holds: (key: string) => boolean): string[] {
	const all = [...keys];
	if (all.length <= limit) return [];
	const over = all.length - limit * 0.8;
	return all.filter(key => !holds(key)).slice(0, over);
}

/** Sessions and repositories come and go for as long as the app runs: each map here lets go of what no view holds. */
function forgetUnheld(): void {
	const known = useSessionTargets.getState();
	const targetKeys = Object.keys(known.targets);
	const artworkKeys = Object.keys(known.artworks);
	if (
		Math.max(targetKeys.length, asked.size) <= TARGETS_KEPT &&
		Math.max(artworkKeys.length, askedArtwork.size) <= ARTWORKS_KEPT
	)
		return;
	const rootOf = (key: string) => {
		const root = known.targets[key]?.repository?.root;
		return root && `${key.slice(0, key.indexOf("\n"))}\n${root}`;
	};
	const shown = new Set<string>();
	const shownRoots = new Set<string>();
	for (const { device, rows } of held)
		for (const row of rows) {
			const key = targetKey(device, row.sessionPath);
			shown.add(key);
			const root = rootOf(key);
			if (root) shownRoots.add(root);
		}
	const rows = new Set(unheld(targetKeys, TARGETS_KEPT, key => shown.has(key)));
	const pictures = new Set(unheld(artworkKeys, ARTWORKS_KEPT, key => shownRoots.has(key)));
	for (const key of rows) asked.delete(key);
	for (const key of pictures) askedArtwork.delete(key);
	// Asks that never got an answer have no row or picture above.
	const lost = new Set([...pictures, ...unheld(askedArtwork.keys(), ARTWORKS_KEPT, key => shownRoots.has(key))]);
	for (const key of lost) askedArtwork.delete(key);
	// A row's answer asks for its picture: one whose picture went is asked about again when a view comes back to it.
	if (lost.size > 0)
		for (const key of targetKeys) if (!shown.has(key) && lost.has(rootOf(key) ?? "")) asked.delete(key);
	for (const key of unheld(asked.keys(), TARGETS_KEPT, key => shown.has(key))) asked.delete(key);
	if (rows.size === 0 && pictures.size === 0) return;
	const without = <T>(record: Readonly<Record<string, T>>, gone: ReadonlySet<string>) =>
		gone.size === 0 ? record : Object.fromEntries(Object.entries(record).filter(([key]) => !gone.has(key)));
	useSessionTargets.setState({ targets: without(known.targets, rows), artworks: without(known.artworks, pictures) });
}

interface Persisted {
	targets: Record<string, SessionTarget | null>;
	artworks: Record<string, SessionArtwork | null>;
}

function hydrate(device: string | undefined): void {
	const ns = device ?? "";
	if (hydrated.has(ns)) return;
	hydrated.add(ns);
	const saved = lastRead<Persisted>(device, SNAPSHOT_KEY);
	if (!saved) return;
	useSessionTargets.setState(state => ({
		// What this run already read outranks what the last run left.
		targets: {
			...Object.fromEntries(
				Object.entries(saved.targets ?? {}).map(([path, target]) => [targetKey(device, path), target]),
			),
			...state.targets,
		},
		artworks: {
			...Object.fromEntries(
				Object.entries(saved.artworks ?? {}).map(([root, art]) => [targetKey(device, root), art]),
			),
			...state.artworks,
		},
	}));
}

function persist(device: string | undefined): void {
	const prefix = targetKey(device, "");
	const { targets, artworks } = useSessionTargets.getState();
	const own = <T>(record: Readonly<Record<string, T>>) =>
		Object.entries(record)
			.filter(([key]) => key.startsWith(prefix))
			.map(([key, value]) => [key.slice(prefix.length), value] as const);
	const saved: Persisted = {
		// The picture lives once per repository, never once per row.
		targets: Object.fromEntries(
			own(targets).map(([path, target]) => {
				if (!target || target.artwork === undefined) return [path, target];
				const { artwork: _picture, ...rest } = target;
				return [path, rest];
			}),
		),
		artworks: Object.fromEntries(own(artworks).slice(-PERSISTED_ARTWORKS)),
	};
	rememberRead(device, SNAPSHOT_KEY, saved);
}

/** Failed lookups become eligible at the next ask. No timer has to retain the batch or invalidate a newer read. */
function reusable(lookup: Lookup | undefined, now: number): boolean {
	return !!lookup && (lookup.retryAt === undefined || now < lookup.retryAt);
}

function loadArtwork(device: string | undefined, roots: readonly string[]): void {
	const api = window.omp?.sessions;
	if (!api?.artwork || !roots.length) return;
	const now = Date.now();
	const wanted = roots.filter(root => !reusable(askedArtwork.get(targetKey(device, root)), now));
	for (let from = 0; from < wanted.length; from += SESSION_TARGET_BATCH) {
		const batch = wanted.slice(from, from + SESSION_TARGET_BATCH);
		const request: Lookup = {};
		for (const root of batch) askedArtwork.set(targetKey(device, root), request);
		api.artwork(batch, device)
			.then(answers => {
				const active = batch.filter(root => askedArtwork.get(targetKey(device, root)) === request);
				if (!active.length) return;
				const before = useSessionTargets.getState().artworks;
				const artworks = withChanged(
					before,
					active.map(root => [targetKey(device, root), answers?.[root] ?? null] as const),
				);
				if (artworks === before) return;
				useSessionTargets.setState({ artworks });
				// Whoever asked may have left meanwhile: nobody else would trim what this answer brought.
				forgetUnheld();
				persist(device);
			})
			.catch(() => {
				request.retryAt = Date.now() + TARGETS_RETRY_MS;
				forgetUnheld();
			});
	}
}

function loadTargets(device: string | undefined, rows: readonly SessionTargetRow[], refresh = false): void {
	const api = window.omp?.sessions;
	if (!api?.targets || rows.length === 0) return;
	const now = Date.now();
	const fresh = [];
	for (const row of rows) {
		if (!row.sessionPath) continue;
		const key = targetKey(device, row.sessionPath);
		const before = asked.get(key);
		// An unstamped row (a tab or the work board) accepts any answer for the same folder; a refresh asks again about
		// a row only once its last ask is `FOCUS_REFRESH_MS` old.
		if (
			before?.cwd === row.cwd &&
			reusable(before, now) &&
			(row.stamp === undefined || before.stamp === row.stamp) &&
			(!refresh || (now >= before.at && now - before.at < FOCUS_REFRESH_MS))
		)
			continue;
		const request: TargetLookup = { cwd: row.cwd, stamp: row.stamp, at: now };
		asked.set(key, request);
		fresh.push({ row, key, request });
	}
	for (let from = 0; from < fresh.length; from += SESSION_TARGET_BATCH) {
		const batch = fresh.slice(from, from + SESSION_TARGET_BATCH);
		api.targets(
			batch.map(({ row: { sessionPath, cwd } }) => ({ sessionPath, cwd })),
			device,
		)
			.then(answers => {
				const active = batch.filter(({ key, request }) => asked.get(key) === request);
				if (!active.length) return;
				const received = answers && typeof answers === "object" ? answers : {};
				const pictures: Record<string, SessionArtwork | null> = {};
				const missing = new Set<string>();
				for (const { row } of active) {
					const target = received[row.sessionPath];
					const root = target?.repository?.root;
					if (!root) continue;
					if (target.artwork !== undefined) {
						const key = targetKey(device, root);
						askedArtwork.delete(key);
						pictures[key] = target.artwork;
					} else missing.add(root);
				}
				const state = useSessionTargets.getState();
				const next = {
					targets: withChanged(
						state.targets,
						active.map(({ key, row }) => [key, received[row.sessionPath] ?? null] as const),
					),
					artworks: withChanged(state.artworks, Object.entries(pictures)),
				};
				if (next.targets !== state.targets || next.artworks !== state.artworks) {
					useSessionTargets.setState(next);
					forgetUnheld();
					persist(device);
				}
				const known = useSessionTargets.getState().artworks;
				loadArtwork(
					device,
					[...missing].filter(root => known[targetKey(device, root)] === undefined),
				);
				// Those picture asks count too, and may never be answered.
				forgetUnheld();
			})
			.catch(() => {
				const retryAt = Date.now() + TARGETS_RETRY_MS;
				for (const { request } of batch) request.retryAt = retryAt;
				forgetUnheld();
			});
	}
}

/**
 * The rows a view shows on one computer: asks about each one not asked about at its folder and stamp yet. Call it with
 * every row the view holds whenever they change. Release the subscription when the view changes or leaves.
 */
export function requestSessionTargets(device: string | undefined, rows: readonly SessionTargetRow[]): () => void {
	hydrate(device);
	const view = { device, rows };
	if (!held.size) window.addEventListener?.("focus", refreshSessionTargets);
	held.add(view);
	loadTargets(device, rows);
	forgetUnheld();
	return () => {
		if (!held.delete(view)) return;
		if (!held.size) window.removeEventListener?.("focus", refreshSessionTargets);
		// A view whose rows changed releases, then asks again within the same commit: its rows still count as shown.
		queueMicrotask(forgetUnheld);
	};
}

/** Asks again about every row any view holds not asked about for `FOCUS_REFRESH_MS` (the window came back to the front). */
function refreshSessionTargets(): void {
	const byDevice = new Map<string | undefined, Map<string, SessionTargetRow>>();
	for (const { device, rows } of held) {
		let mine = byDevice.get(device);
		if (!mine) {
			mine = new Map();
			byDevice.set(device, mine);
		}
		for (const row of rows) {
			if (!row.sessionPath || (row.stamp === undefined && mine.has(row.sessionPath))) continue;
			mine.set(row.sessionPath, row);
		}
	}
	for (const [device, rows] of byDevice) loadTargets(device, [...rows.values()], true);
}

export const targetSizesForTest = () => ({
	targets: Object.keys(useSessionTargets.getState().targets).length,
	artworks: Object.keys(useSessionTargets.getState().artworks).length,
	asked: asked.size,
	askedArtwork: askedArtwork.size,
});

/** Tests: forget everything. */
export function resetSessionTargetsForTest(): void {
	asked.clear();
	askedArtwork.clear();
	if (held.size) window.removeEventListener?.("focus", refreshSessionTargets);
	held.clear();
	hydrated.clear();
	useSessionTargets.setState({ targets: {}, artworks: {} });
}
