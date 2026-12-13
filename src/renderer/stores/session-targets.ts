/**
 * What each listed session works in (`shared/session-target.ts`), as the computer that runs it resolved it, and each
 * repository's picture. Rows and the work board read it here, never on their own: `requestSessionTargets` asks the
 * session's computer (`window.omp.sessions.targets`, routed by `device`, so a paired host's rows and the phone page
 * read the host's facts) for the rows it has not asked about at their journal's stamp, 24 at a time, and then
 * `sessions.artwork` once per repository whose picture was not looked up yet. A window coming back to the front asks
 * again about every row it holds (a branch switched in a terminal writes no journal).
 *
 * The last answers paint the next launch's first frame (`lib/last-read.ts`, one entry per computer: targets without
 * pictures, and the newest pictures by repository), so a row never starts on a letter mark it had a picture for.
 */
import { create } from "zustand";
import {
	SESSION_TARGET_BATCH,
	type SessionArtwork,
	type SessionTarget,
	type SessionTargetQuery,
} from "../../shared/session-target";
import { lastRead, rememberRead } from "../lib/last-read";

/** A call that failed (handlers not there yet, a dropped link) may be asked again after this. */
export const TARGETS_RETRY_MS = 10_000;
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

/** One row to ask about: its query and the stamp (its journal's time) its answer holds for. */
export interface SessionTargetRow extends SessionTargetQuery {
	stamp?: string;
}

/** The latest lookup for each session and each repository picture. */
interface Lookup {
	retryAt?: number;
}
type TargetLookup = Lookup & Pick<SessionTargetRow, "cwd" | "stamp">;
const asked = new Map<string, TargetLookup>();
const askedArtwork = new Map<string, Lookup>();
/** The rows each computer's views hold, for the ask on focus. */
const held = new Set<{ device: string | undefined; rows: readonly SessionTargetRow[] }>();
const hydrated = new Set<string>();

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
				useSessionTargets.setState(state => ({
					artworks: {
						...state.artworks,
						...Object.fromEntries(active.map(root => [targetKey(device, root), answers?.[root] ?? null])),
					},
				}));
				persist(device);
			})
			.catch(() => {
				request.retryAt = Date.now() + TARGETS_RETRY_MS;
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
		// An unstamped row (a tab or the work board) accepts any answer for the same folder.
		if (
			!refresh &&
			before?.cwd === row.cwd &&
			reusable(before, now) &&
			(row.stamp === undefined || before.stamp === row.stamp)
		)
			continue;
		const request: TargetLookup = { cwd: row.cwd, stamp: row.stamp };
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
				useSessionTargets.setState(state => ({
					targets: {
						...state.targets,
						...Object.fromEntries(active.map(({ key, row }) => [key, received[row.sessionPath] ?? null])),
					},
					artworks: { ...state.artworks, ...pictures },
				}));
				persist(device);
				const known = useSessionTargets.getState().artworks;
				loadArtwork(
					device,
					[...missing].filter(root => known[targetKey(device, root)] === undefined),
				);
			})
			.catch(() => {
				const retryAt = Date.now() + TARGETS_RETRY_MS;
				for (const { request } of batch) request.retryAt = retryAt;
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
	return () => {
		if (held.delete(view) && !held.size) window.removeEventListener?.("focus", refreshSessionTargets);
	};
}

/** Asks again about every row any view holds (the window came back to the front). */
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

/** Tests: forget everything. */
export function resetSessionTargetsForTest(): void {
	asked.clear();
	askedArtwork.clear();
	if (held.size) window.removeEventListener?.("focus", refreshSessionTargets);
	held.clear();
	hydrated.clear();
	useSessionTargets.setState({ targets: {}, artworks: {} });
}
