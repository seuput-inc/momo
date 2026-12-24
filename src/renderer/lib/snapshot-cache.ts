/**
 * Last-known-state snapshots: small, versioned, bounded copies of what the last session showed (the tab list, the
 * sidebar index, a session's newest transcript page, usage, the model list) that the next start renders at once
 * and then revalidates in place. localStorage on both surfaces: it is synchronous, so the first React render can
 * read it (the desktop's lives in the profile under userData, the phone's in the page's origin).
 *
 * Rules (AGENTS.md › No loading screens, pinned by `snapshot-cache.test.ts`):
 * - One key per `kind` × namespace × key, `omp.snap.<VERSION>.…`; a different `SNAPSHOT_VERSION` never reads (and
 *   `pruneStale` deletes) the older generation, so a shape change needs no migration.
 * - Namespace = whose data it is: `local` (this computer's own omp) or `device:<id>` (a paired host's tabs
 *   shown on this window). Another host's snapshot is never read as this one's, and `clearNamespace` forgets one.
 * - Bounded: an entry holds at most `ENTRY_MAX_CHARS`, each kind keeps its newest `kindLimit` entries, the whole
 *   cache `TOTAL_MAX_CHARS`; the least recently written goes first, and a full storage evicts and retries once.
 * - Written in batches: `writeBatch` applies the bounds and saves the index once for any number of entries, and
 *   `writeSoon` queues entries for one batch in an idle moment (the page's cache flushes the queue on `pagehide` and
 *   when the page is hidden), so a feed changing a hundred rows is not two hundred synchronous storage writes on the
 *   thread that answers keys.
 * - Private: only `scrub`bed values are stored. Keys that name a credential are dropped, token-shaped strings are
 *   replaced and inline image bytes are not kept; nothing here ever holds a login, a key or a pairing secret.
 * - Never authoritative: a reader treats a snapshot as the guess to paint, and the live read replaces it.
 */
import { localStore } from "./browser-storage";
import { whenIdle } from "./idle";

export const SNAPSHOT_VERSION = 1;
export const SNAPSHOT_KINDS = ["shell", "tabs", "sessions", "transcript", "usage", "models", "panel"] as const;
export type SnapshotKind = (typeof SNAPSHOT_KINDS)[number];

const PREFIX = "omp.snap.";
const INDEX_KEY = `${PREFIX}${SNAPSHOT_VERSION}.index`;
/** One entry's serialized size; a bigger value is not stored (the transcript trimmer cuts to this first). */
export const ENTRY_MAX_CHARS = 240_000;
/** Everything the cache holds. localStorage gives a page about 5 M UTF-16 units; this leaves the app's own keys room. */
export const TOTAL_MAX_CHARS = 1_800_000;
/** Entries kept per kind, newest first. */
export const KIND_LIMITS: Record<SnapshotKind, number> = {
	shell: 2,
	tabs: 4,
	sessions: 6,
	transcript: 8,
	usage: 4,
	models: 4,
	/** A panel or page's last read (Stats, ai-memory): small, per host, read at the page's first frame. */
	panel: 64,
};
/**
 * Transcripts the storage had no room for stay in this page's memory, so going round more sessions than
 * `KIND_LIMITS.transcript` still paints each at once. They are as private and as provisional as the stored ones.
 */
export const SPILL_ENTRIES = 48;
/** Of all of them together: at most 12 MB as UTF-16, about half of it for Latin text. */
export const SPILL_MAX_CHARS = 6_000_000;
/** A snapshot older than this is not shown as the last known state (a month-old guess is a lie, not a hint). */
export const SNAPSHOT_MAX_AGE_MS = 30 * 24 * 60 * 60 * 1000;
/** An unchanged value kept (`keep`) is written again once its write is this old, so a value in use never ages out. */
export const REWRITE_AFTER_MS = 24 * 60 * 60 * 1000;
/** A stored time further ahead of the clock than this means the clock went back: the value is not trusted. */
export const CLOCK_AHEAD_MS = 60_000;
/** The latest a `writeSoon` waits for an idle moment before its batch is written. */
export const WRITE_SOON_MS = 1000;

export interface SnapshotStorage {
	readonly length: number;
	key(index: number): string | null;
	getItem(key: string): string | null;
	setItem(key: string, value: string): void;
	removeItem(key: string): void;
}

interface Stored<T> {
	v: number;
	at: number;
	d: T;
}

type IndexEntry = [at: number, chars: number];
type Index = Record<string, IndexEntry>;

/** One entry of a {@link SnapshotCache.writeBatch}. */
export interface SnapshotWrite<T = unknown> {
	kind: SnapshotKind;
	ns: string;
	key: string;
	value: T;
}

export interface SnapshotRead<T> {
	value: T;
	/** When it was written (ms since the epoch); a reader may show a quiet "updating" hint while it is old. */
	at: number;
}

const CREDENTIAL_KEY =
	/token|secret|passw(or)?d|authorization|api[-_]?key|cookie|credential|private[-_]?key|bearer|signature/i;
const SECRET_SHAPES: readonly RegExp[] = [
	/\bsk-[A-Za-z0-9_-]{16,}/g,
	/\b(?:ghp|gho|ghu|ghs|ghr|github_pat)_[A-Za-z0-9_]{16,}/g,
	/\bxox[abprs]-[A-Za-z0-9-]{10,}/g,
	/\bAKIA[0-9A-Z]{16}\b/g,
	/\bBearer\s+[A-Za-z0-9._~+/=-]{16,}/gi,
	/\beyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}/g,
	/-----BEGIN [A-Z ]*PRIVATE KEY-----[\s\S]*?(?:-----END [A-Z ]*PRIVATE KEY-----|$)/g,
];
const REDACTED = "[redacted]";
const MAX_DEPTH = 24;

/** A deep copy without anything credential-shaped. Pure: the input is never changed. */
export function scrub<T>(value: T): T {
	return scrubValue(value, 0) as T;
}

function scrubString(text: string): string {
	let out = text;
	for (const shape of SECRET_SHAPES) out = out.replace(shape, REDACTED);
	return out;
}

function scrubValue(value: unknown, depth: number): unknown {
	if (typeof value === "string") return scrubString(value);
	if (value === null || typeof value !== "object") return value;
	if (depth >= MAX_DEPTH) return undefined;
	if (Array.isArray(value)) return value.map(item => scrubValue(item, depth + 1));
	const record = value as Record<string, unknown>;
	const out: Record<string, unknown> = {};
	const isImage = record.type === "image";
	for (const [key, item] of Object.entries(record)) {
		if (CREDENTIAL_KEY.test(key)) continue;
		// Picture bytes are the largest thing a transcript carries and are re-read with the live page; a paired page's
		// blob URL (`ImageContent.blobUrl`) dies with its host's blob, so a snapshot would only draw a dead link.
		if (isImage && (key === "data" || key === "blobUrl")) continue;
		const next = scrubValue(item, depth + 1);
		if (next !== undefined) out[key] = next;
	}
	return out;
}

const keyOf = (kind: SnapshotKind, ns: string, key: string): string =>
	`${PREFIX}${SNAPSHOT_VERSION}.${kind}.${encodeURIComponent(ns)}.${encodeURIComponent(key)}`;

const kindOfKey = (storageKey: string): SnapshotKind | null => {
	const rest = storageKey.slice(`${PREFIX}${SNAPSHOT_VERSION}.`.length);
	const kind = rest.slice(0, rest.indexOf("."));
	return (SNAPSHOT_KINDS as readonly string[]).includes(kind) ? (kind as SnapshotKind) : null;
};

export interface SnapshotCacheOptions {
	storage: SnapshotStorage | null;
	now?: () => number;
	/** Runs `writeSoon`'s batch later; returns its cancel. Default: an idle moment, at the latest {@link WRITE_SOON_MS}. */
	schedule?: (run: () => void) => () => void;
}

export interface SnapshotCache {
	read<T>(kind: SnapshotKind, ns: string, key: string, maxAgeMs?: number): SnapshotRead<T> | null;
	/** Scrubs, bounds and stores `value`; false when it was not kept (too big, no storage, storage full twice). */
	write<T>(kind: SnapshotKind, ns: string, key: string, value: T): boolean;
	/**
	 * Stores several entries as one write: each is scrubbed and bounded as by `write`, the kind limits and the cache's
	 * budget are applied once over all of them, and the index is saved once. A later entry for a key replaces an earlier
	 * one, and the end state is that of writing them one by one in order (an entry the batch's own newer entries of its
	 * kind would evict is not written at all). False when one was not kept.
	 */
	writeBatch(writes: readonly SnapshotWrite[]): boolean;
	/**
	 * Queues `value` for the next batch, written in an idle moment (`schedule`) or by `flush`; a later value for the key
	 * replaces the queued one. A `read`, `peek` or `keep` of a queued key flushes the queue first; `remove` and the clears
	 * drop what they forget from it, so a queued write never brings back what they removed.
	 */
	writeSoon<T>(kind: SnapshotKind, ns: string, key: string, value: T): void;
	/** Writes what `writeSoon` queued now, as one batch (the page's cache does on `pagehide` and when hidden). */
	flush(): void;
	/**
	 * The entry's stored text as it is now, unparsed (null: none, or no storage). A reader that already acted on this
	 * text can tell it is unchanged, whoever wrote it (another window of this origin too), without parsing it again.
	 */
	peek(kind: SnapshotKind, ns: string, key: string): string | null;
	/**
	 * For a writer whose value did not change: keeps the entry this cache last wrote at this key the newest for
	 * eviction without serializing it again, and says whether it could. False when this cache did not write it, it is
	 * gone or no longer that write (evicted, or written over by another window), or that write is older than
	 * {@link REWRITE_AFTER_MS}: the writer then writes it again.
	 */
	keep(kind: SnapshotKind, ns: string, key: string): boolean;
	remove(kind: SnapshotKind, ns: string, key: string): void;
	/**
	 * No tab shows this entry any more: its copy in memory goes now, and none is made when the storage lets it go. What is
	 * stored stays for the next open or launch, and a later write takes it back.
	 */
	release(kind: SnapshotKind, ns: string, key: string): void;
	/** Forget everything of one namespace (an unpaired or blocked host, a signed-out device). */
	clearNamespace(ns: string): void;
	clearAll(): void;
	/** Delete entries of any other `SNAPSHOT_VERSION` and anything older than the max age. */
	pruneStale(): void;
	/** Serialized size of what is stored now (tests, diagnostics). */
	totalChars(): number;
	/** What stands in this page's memory instead (tests, diagnostics). */
	spilled(): { entries: number; chars: number };
}

export function createSnapshotCache({
	storage,
	now = Date.now,
	schedule = run => whenIdle(run, WRITE_SOON_MS),
}: SnapshotCacheOptions): SnapshotCache {
	let index: Index | null = null;
	/** When this cache last wrote each entry (its stored `at`), until the entry goes. */
	const written = new Map<string, number>();
	/** `writeSoon`'s entries by storage key, oldest first, and the cancel of their scheduled batch. */
	const queued = new Map<string, SnapshotWrite>();
	let cancelSoon: (() => void) | null = null;
	/** Evicted transcripts' stored text by storage key, least recently used first. */
	const spilled = new Map<string, string>();
	/** Stored entries no tab shows (`release`): a part of the index, so as bounded. */
	const released = new Set<string>();

	const readIndex = (): Index => {
		if (index) return index;
		index = {};
		if (!storage) return index;
		try {
			const raw = storage.getItem(INDEX_KEY);
			const parsed = raw ? (JSON.parse(raw) as unknown) : null;
			if (parsed && typeof parsed === "object" && !Array.isArray(parsed)) {
				index = parsed as Index;
				return index;
			}
		} catch {
			// A corrupt index is rebuilt below.
		}
		index = rebuild();
		return index;
	};

	const rebuild = (): Index => {
		const rebuilt: Index = {};
		if (!storage) return rebuilt;
		const own = `${PREFIX}${SNAPSHOT_VERSION}.`;
		for (let i = 0; i < storage.length; i++) {
			const storageKey = storage.key(i);
			if (!storageKey?.startsWith(own) || storageKey === INDEX_KEY) continue;
			const raw = storage.getItem(storageKey);
			if (raw === null) continue;
			let at = 0;
			try {
				at = Number((JSON.parse(raw) as Stored<unknown>).at) || 0;
			} catch {
				// Unreadable: it sorts as the oldest and goes first.
			}
			rebuilt[storageKey] = [at, raw.length];
		}
		return rebuilt;
	};

	const saveIndex = () => {
		if (!storage || !index) return;
		try {
			storage.setItem(INDEX_KEY, JSON.stringify(index));
		} catch {
			// The index is advisory: a lost write is rebuilt from the entries on the next cold read.
		}
	};

	const drop = (storageKey: string) => {
		try {
			storage?.removeItem(storageKey);
		} catch {
			// Nothing to do.
		}
		delete readIndex()[storageKey];
		written.delete(storageKey);
		released.delete(storageKey);
	};

	const spilledChars = () => {
		let chars = 0;
		for (const text of spilled.values()) chars += text.length;
		return chars;
	};

	/** `drop` for want of room, not because the entry is wrong or must be forgotten. */
	const evict = (storageKey: string) => {
		const raw = kindOfKey(storageKey) === "transcript" && !released.has(storageKey) ? stored(storageKey) : null;
		drop(storageKey);
		if (raw === null) return;
		spilled.delete(storageKey);
		spilled.set(storageKey, raw);
		let chars = spilledChars();
		for (const [oldestKey, text] of spilled) {
			if (spilled.size <= SPILL_ENTRIES && chars <= SPILL_MAX_CHARS) break;
			spilled.delete(oldestKey);
			chars -= text.length;
		}
	};

	const stored = (storageKey: string): string | null => {
		try {
			return storage?.getItem(storageKey) ?? null;
		} catch {
			return null;
		}
	};

	const total = (): number => Object.values(readIndex()).reduce((sum, entry) => sum + entry[1], 0);

	/** Oldest first, optionally only one kind's. */
	const oldest = (kind?: SnapshotKind): string[] =>
		Object.entries(readIndex())
			.filter(([storageKey]) => kind === undefined || kindOfKey(storageKey) === kind)
			.sort((a, b) => a[1][0] - b[1][0])
			.map(([storageKey]) => storageKey);

	const serialize = (value: unknown, at: number): string | null => {
		try {
			return JSON.stringify({ v: SNAPSHOT_VERSION, at, d: scrub(value) } satisfies Stored<unknown>);
		} catch {
			return null;
		}
	};

	const storeBatch = (writes: readonly SnapshotWrite[]): boolean => {
		if (!storage) return false;
		const at = now();
		let kept = true;
		/** What gets stored, by storage key in write order: a key written again moves to the end, its newest place. */
		const planned = new Map<string, { kind: SnapshotKind; raw: string }>();
		for (const { kind, ns, key, value } of writes) {
			const raw = serialize(value, at);
			if (raw === null || raw.length > ENTRY_MAX_CHARS) {
				kept = false;
				continue;
			}
			const storageKey = keyOf(kind, ns, key);
			planned.delete(storageKey);
			planned.set(storageKey, { kind, raw });
		}
		if (planned.size === 0) return kept;
		const entries = readIndex();
		for (const storageKey of planned.keys()) {
			delete entries[storageKey];
			written.delete(storageKey);
			spilled.delete(storageKey);
			released.delete(storageKey);
		}
		// Each kind keeps its newest entries: the batch's own (its last ones when it alone has more), then the newest of
		// those stored before it in the room left.
		const ofKind = new Map<SnapshotKind, string[]>();
		for (const [storageKey, { kind }] of planned) {
			const keys = ofKind.get(kind);
			if (keys) keys.push(storageKey);
			else ofKind.set(kind, [storageKey]);
		}
		for (const [kind, keys] of ofKind) {
			const limit = KIND_LIMITS[kind];
			for (const storageKey of keys.slice(0, Math.max(0, keys.length - limit))) {
				planned.delete(storageKey);
				drop(storageKey);
			}
			const before = oldest(kind);
			const room = limit - Math.min(keys.length, limit);
			for (const storageKey of before.slice(0, Math.max(0, before.length - room))) evict(storageKey);
		}
		// The whole cache's budget: the least recently written go first, the batch's own oldest last.
		let incoming = 0;
		for (const { raw } of planned.values()) incoming += raw.length;
		let held = total();
		const older = oldest();
		while (held + incoming > TOTAL_MAX_CHARS) {
			const next = older.shift();
			if (next !== undefined) {
				held -= entries[next]?.[1] ?? 0;
				evict(next);
				continue;
			}
			const [first] = planned;
			if (first === undefined) break;
			incoming -= first[1].raw.length;
			planned.delete(first[0]);
			drop(first[0]);
		}
		for (const [storageKey, { raw }] of planned) {
			let stored = false;
			for (let attempt = 0; attempt < 2 && !stored; attempt++) {
				try {
					storage.setItem(storageKey, raw);
					entries[storageKey] = [now(), raw.length];
					written.set(storageKey, at);
					stored = true;
				} catch {
					// Quota: let the oldest entry go and try once more.
					const next = oldest()[0];
					if (next === undefined) break;
					evict(next);
				}
			}
			if (!stored) kept = false;
		}
		saveIndex();
		return kept;
	};

	const flush = () => {
		cancelSoon?.();
		cancelSoon = null;
		if (queued.size === 0) return;
		const writes = [...queued.values()];
		queued.clear();
		storeBatch(writes);
	};

	/** A reader of a queued key sees its newest value: the queue is written first. */
	const settled = (storageKey: string) => {
		if (queued.has(storageKey)) flush();
	};

	const unqueue = (forget: (storageKey: string) => boolean) => {
		for (const storageKey of [...queued.keys()]) if (forget(storageKey)) queued.delete(storageKey);
		if (queued.size === 0) {
			cancelSoon?.();
			cancelSoon = null;
		}
	};

	const inNamespace = (storageKey: string, ns: string): boolean => {
		const rest = storageKey.slice(`${PREFIX}${SNAPSHOT_VERSION}.`.length);
		return rest.slice(rest.indexOf(".")).startsWith(`.${encodeURIComponent(ns)}.`);
	};

	return {
		read<T>(kind: SnapshotKind, ns: string, key: string, maxAgeMs = SNAPSHOT_MAX_AGE_MS): SnapshotRead<T> | null {
			if (!storage) return null;
			const storageKey = keyOf(kind, ns, key);
			settled(storageKey);
			try {
				const kept = spilled.get(storageKey);
				const raw = storage.getItem(storageKey) ?? kept ?? null;
				if (raw === null) return null;
				if (kept !== undefined) {
					spilled.delete(storageKey);
					spilled.set(storageKey, kept);
				}
				const stored = JSON.parse(raw) as Stored<T>;
				if (stored.v !== SNAPSHOT_VERSION || now() - stored.at > maxAgeMs || stored.at > now() + CLOCK_AHEAD_MS) {
					spilled.delete(storageKey);
					drop(storageKey);
					saveIndex();
					return null;
				}
				return { value: stored.d, at: stored.at };
			} catch {
				spilled.delete(storageKey);
				drop(storageKey);
				return null;
			}
		},

		write<T>(kind: SnapshotKind, ns: string, key: string, value: T): boolean {
			// A queued older value of this key must not land over this one later.
			queued.delete(keyOf(kind, ns, key));
			return storeBatch([{ kind, ns, key, value }]);
		},

		writeBatch(writes) {
			for (const { kind, ns, key } of writes) queued.delete(keyOf(kind, ns, key));
			return storeBatch(writes);
		},

		writeSoon(kind, ns, key, value) {
			if (!storage) return;
			const storageKey = keyOf(kind, ns, key);
			queued.delete(storageKey);
			queued.set(storageKey, { kind, ns, key, value });
			cancelSoon ??= schedule(flush);
		},

		flush,

		peek(kind, ns, key) {
			const storageKey = keyOf(kind, ns, key);
			settled(storageKey);
			return stored(storageKey);
		},

		keep(kind, ns, key) {
			if (!storage) return false;
			const storageKey = keyOf(kind, ns, key);
			settled(storageKey);
			const at = written.get(storageKey);
			const entry = readIndex()[storageKey];
			if (at === undefined || entry === undefined) return false;
			// Old enough to write again, or written ahead of a clock that went back (`read` would drop it): write again.
			const current = now();
			if (current - at > REWRITE_AFTER_MS || at > current + CLOCK_AHEAD_MS) {
				written.delete(storageKey);
				return false;
			}
			// The stored text opens with this write's own time and has its length: no other write put it there.
			const raw = stored(storageKey);
			if (raw === null || raw.length !== entry[1] || !raw.startsWith(`{"v":${SNAPSHOT_VERSION},"at":${at},`)) {
				written.delete(storageKey);
				return false;
			}
			// Recency only: the index is saved with the next write, and a lost touch costs one early eviction at most.
			entry[0] = current;
			return true;
		},

		remove(kind, ns, key) {
			const storageKey = keyOf(kind, ns, key);
			unqueue(queuedKey => queuedKey === storageKey);
			spilled.delete(storageKey);
			drop(storageKey);
			saveIndex();
		},

		release(kind, ns, key) {
			const storageKey = keyOf(kind, ns, key);
			settled(storageKey);
			spilled.delete(storageKey);
			if (storageKey in readIndex()) released.add(storageKey);
		},

		spilled: () => ({ entries: spilled.size, chars: spilledChars() }),

		clearNamespace(ns) {
			unqueue(storageKey => inNamespace(storageKey, ns));
			for (const storageKey of [...spilled.keys()]) if (inNamespace(storageKey, ns)) spilled.delete(storageKey);
			for (const storageKey of Object.keys(readIndex())) if (inNamespace(storageKey, ns)) drop(storageKey);
			saveIndex();
		},

		clearAll() {
			unqueue(() => true);
			spilled.clear();
			for (const storageKey of Object.keys(readIndex())) drop(storageKey);
			saveIndex();
		},

		pruneStale() {
			if (!storage) return;
			const current = `${PREFIX}${SNAPSHOT_VERSION}.`;
			const doomed: string[] = [];
			for (let i = 0; i < storage.length; i++) {
				const storageKey = storage.key(i);
				if (storageKey?.startsWith(PREFIX) && !storageKey.startsWith(current)) doomed.push(storageKey);
			}
			for (const storageKey of doomed) storage.removeItem(storageKey);
			const cutoff = now() - SNAPSHOT_MAX_AGE_MS;
			for (const [storageKey, [at]] of Object.entries(readIndex())) if (at < cutoff) drop(storageKey);
			saveIndex();
		},

		totalChars: total,
	};
}

let shared: SnapshotCache | null = null;
let stopFlushing: (() => void) | null = null;

/** The page's one cache over localStorage (null storage: every read misses and every write is refused). */
export function snapshots(): SnapshotCache {
	if (shared) return shared;
	const cache = createSnapshotCache({ storage: localStore() });
	shared = cache;
	stopFlushing = flushWhenLeaving(() => cache.flush());
	return cache;
}

/** The queued writes go before the page does: a reload, a closed window, or a page the OS may end while hidden. */
function flushWhenLeaving(flush: () => void): () => void {
	const target = typeof window === "undefined" ? undefined : window;
	const doc = typeof document === "undefined" ? undefined : document;
	if (typeof target?.addEventListener !== "function") return () => {};
	const onHidden = () => {
		if (doc?.visibilityState === "hidden") flush();
	};
	target.addEventListener("pagehide", flush);
	doc?.addEventListener?.("visibilitychange", onHidden);
	return () => {
		target.removeEventListener("pagehide", flush);
		doc?.removeEventListener?.("visibilitychange", onHidden);
	};
}

/** Tests: drop the memoized cache so the next `snapshots()` reads the current `localStorage`. */
export function resetSnapshotsForTest(): void {
	stopFlushing?.();
	stopFlushing = null;
	shared = null;
}

/** Namespace of data from this computer's omp (`local`) or a paired host's device. */
export const snapshotNs = (device?: string | null): string => (device ? `device:${device}` : "local");

/** Writes are coalesced to one per key per `delayMs`, off the render path (a stream appends every few ms). */
export function createDeferredWriter(
	cache: () => SnapshotCache,
	schedule: (run: () => void) => () => void,
): <T>(kind: SnapshotKind, ns: string, key: string, produce: () => T) => void {
	const pending = new Map<string, () => void>();
	return (kind, ns, key, produce) => {
		const id = `${kind}\u0000${ns}\u0000${key}`;
		if (pending.has(id)) return;
		const cancel = schedule(() => {
			pending.delete(id);
			cache().write(kind, ns, key, produce());
		});
		pending.set(id, cancel);
	};
}
