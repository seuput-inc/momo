import { describe, expect, it } from "vitest";
import {
	CLOCK_AHEAD_MS,
	createDeferredWriter,
	createSnapshotCache,
	ENTRY_MAX_CHARS,
	KIND_LIMITS,
	REWRITE_AFTER_MS,
	SNAPSHOT_MAX_AGE_MS,
	SNAPSHOT_VERSION,
	type SnapshotStorage,
	type SnapshotWrite,
	SPILL_ENTRIES,
	scrub,
	snapshotNs,
	TOTAL_MAX_CHARS,
} from "./snapshot-cache";

class MemoryStorage implements SnapshotStorage {
	readonly map = new Map<string, string>();
	quota = Number.POSITIVE_INFINITY;
	get length() {
		return this.map.size;
	}
	key(index: number) {
		return [...this.map.keys()][index] ?? null;
	}
	getItem(key: string) {
		return this.map.get(key) ?? null;
	}
	setItem(key: string, value: string) {
		const used = [...this.map.entries()].reduce((n, [k, v]) => (k === key ? n : n + v.length), 0);
		if (used + value.length > this.quota) throw new DOMException("full", "QuotaExceededError");
		this.map.set(key, value);
	}
	removeItem(key: string) {
		this.map.delete(key);
	}
}

function make(start = 1_000_000) {
	const storage = new MemoryStorage();
	const clock = { t: start };
	/** The batch `writeSoon` scheduled, run by the test. */
	const soon: Array<() => void> = [];
	const cache = createSnapshotCache({
		storage,
		now: () => clock.t,
		schedule: run => {
			soon.push(run);
			return () => soon.splice(soon.indexOf(run), 1);
		},
	});
	return { storage, clock, cache, soon };
}

const INDEX = `omp.snap.${SNAPSHOT_VERSION}.index`;

/** The keys `setItem` was called with, in order. */
function recordWrites(storage: MemoryStorage): string[] {
	const writes: string[] = [];
	const setItem = storage.setItem.bind(storage);
	storage.setItem = (key, value) => {
		writes.push(key);
		setItem(key, value);
	};
	return writes;
}

describe("snapshot cache", () => {
	it("skips identical scrubbed snapshots and their index across reloads, renewing only when due", () => {
		const { cache, clock, storage } = make();
		const first = clock.t;
		cache.write("transcript", "local", "s", { text: "same", token: "a" });
		const writes = recordWrites(storage);
		const again = createSnapshotCache({ storage, now: () => clock.t });
		const save = () => again.write("transcript", "local", "s", { text: "same", token: "b" });
		again.pruneStale();
		expect(writes).toEqual([]);
		clock.t += REWRITE_AFTER_MS;
		expect(save()).toBe(true);
		expect(again.keep("transcript", "local", "s")).toBe(true);
		expect(writes).toEqual([]);
		expect(again.read("transcript", "local", "s")?.at).toBe(first);
		clock.t++;
		expect(save()).toBe(true);
		expect(again.read("transcript", "local", "s")?.at).toBe(clock.t);
		clock.t -= CLOCK_AHEAD_MS + 1;
		expect(save()).toBe(true);
		expect(again.read("transcript", "local", "s")?.at).toBe(clock.t);
		clock.t += SNAPSHOT_MAX_AGE_MS + 1;
		expect(again.read("transcript", "local", "s")).toBeNull();
	});

	it("checks the stored value even after a same-size overwrite in the same millisecond or eviction", () => {
		const { cache, storage, clock } = make();
		const other = createSnapshotCache({ storage, now: () => clock.t });
		const save = () => cache.write("tabs", "local", "main", ["a", "b"]);
		save();
		other.write("tabs", "local", "main", ["b", "a"]);
		expect(cache.keep("tabs", "local", "main")).toBe(false);
		save();
		expect(other.read("tabs", "local", "main")?.value).toEqual(["a", "b"]);
		other.remove("tabs", "local", "main");
		save();
		expect(other.read("tabs", "local", "main")?.value).toEqual(["a", "b"]);
	});

	it("round-trips a value with its write time", () => {
		const { cache, clock } = make();
		expect(cache.write("tabs", "local", "main", { ids: ["a", "b"] })).toBe(true);
		clock.t += 5;
		expect(cache.read("tabs", "local", "main")).toEqual({ value: { ids: ["a", "b"] }, at: 1_000_000 });
		expect(cache.read("tabs", "local", "other")).toBeNull();
	});

	it("never reads another version's entry and prunes it", () => {
		const { cache, storage } = make();
		storage.setItem("omp.snap.0.tabs.local.main", JSON.stringify({ v: 0, at: 1_000_000, d: 1 }));
		storage.setItem("unrelated", "x");
		cache.pruneStale();
		expect(storage.getItem("omp.snap.0.tabs.local.main")).toBeNull();
		expect(storage.getItem("unrelated")).toBe("x");
		storage.setItem(
			`omp.snap.${SNAPSHOT_VERSION}.tabs.local.main`,
			JSON.stringify({ v: SNAPSHOT_VERSION + 1, at: 1_000_000, d: 1 }),
		);
		expect(cache.read("tabs", "local", "main")).toBeNull();
	});

	it("drops an entry past the max age or stamped in the future, and a corrupt one", () => {
		const { cache, clock, storage } = make();
		cache.write("usage", "local", "u", [1]);
		clock.t += SNAPSHOT_MAX_AGE_MS + 1;
		expect(cache.read("usage", "local", "u")).toBeNull();
		expect(cache.totalChars()).toBe(0);
		storage.setItem(`omp.snap.${SNAPSHOT_VERSION}.usage.local.bad`, "{nope");
		expect(cache.read("usage", "local", "bad")).toBeNull();
		expect(storage.getItem(`omp.snap.${SNAPSHOT_VERSION}.usage.local.bad`)).toBeNull();
	});

	it("keeps each namespace apart and forgets one on demand", () => {
		const { cache } = make();
		cache.write("transcript", snapshotNs(), "s1", "mine");
		cache.write("transcript", snapshotNs("dev-1"), "s1", "host one");
		cache.write("transcript", snapshotNs("dev-2"), "s1", "host two");
		expect(cache.read<string>("transcript", "local", "s1")?.value).toBe("mine");
		expect(cache.read<string>("transcript", "device:dev-1", "s1")?.value).toBe("host one");
		cache.clearNamespace("device:dev-1");
		expect(cache.read("transcript", "device:dev-1", "s1")).toBeNull();
		expect(cache.read<string>("transcript", "device:dev-2", "s1")?.value).toBe("host two");
		expect(cache.read<string>("transcript", "local", "s1")?.value).toBe("mine");
		cache.clearAll();
		expect(cache.totalChars()).toBe(0);
	});

	it("stores only the newest entries of a kind", () => {
		const { cache, clock, storage } = make();
		const limit = KIND_LIMITS.transcript;
		for (let i = 0; i < limit + 3; i++) {
			clock.t += 10;
			cache.write("transcript", "local", `s${i}`, i);
		}
		const relaunched = createSnapshotCache({ storage, now: () => clock.t });
		expect(relaunched.read("transcript", "local", "s0")).toBeNull();
		expect(relaunched.read("transcript", "local", "s2")).toBeNull();
		expect(relaunched.read<number>("transcript", "local", `s${limit + 2}`)?.value).toBe(limit + 2);
		expect(relaunched.read<number>("transcript", "local", "s3")?.value).toBe(3);
	});

	it("keeps the transcripts the storage let go in memory, bounded, until they are written, forgotten or old", () => {
		const { cache, clock } = make();
		const count = KIND_LIMITS.transcript + SPILL_ENTRIES + 2;
		const write = (i: number, value: unknown = i) => {
			clock.t += 10;
			cache.write("transcript", snapshotNs(i % 2 ? "dev-1" : null), `s${i}`, value);
		};
		const read = (i: number) => cache.read("transcript", snapshotNs(i % 2 ? "dev-1" : null), `s${i}`)?.value;
		for (let i = 0; i < count; i++) write(i);
		expect([read(0), read(1), read(2), read(count - 1)]).toEqual([undefined, undefined, 2, count - 1]);
		// Other kinds have no such copy: only a transcript stands for a wait.
		for (let i = 0; i < KIND_LIMITS.usage + 1; i++) {
			clock.t += 10;
			cache.write("usage", "local", `u${i}`, i);
		}
		expect(cache.read("usage", "local", "u0")).toBeNull();
		write(2, "newer");
		expect(read(2)).toBe("newer");
		cache.remove("transcript", "local", "s4");
		expect(read(4)).toBeUndefined();
		cache.clearNamespace("device:dev-1");
		expect([read(5), read(6)]).toEqual([undefined, 6]);
		clock.t += SNAPSHOT_MAX_AGE_MS + 1;
		expect(read(8)).toBeUndefined();
		clock.t = 1_000_000;
		cache.clearAll();
		expect(read(6)).toBeUndefined();
	});

	it("refuses an oversized entry and keeps the whole cache under its budget", () => {
		const { cache, clock } = make();
		expect(cache.write("transcript", "local", "huge", "x".repeat(ENTRY_MAX_CHARS + 1))).toBe(false);
		const piece = "y".repeat(ENTRY_MAX_CHARS - 100);
		for (const kind of ["transcript", "sessions", "tabs", "usage", "models", "shell"] as const)
			for (let i = 0; i < 3; i++) {
				clock.t += 1;
				cache.write(kind, "local", `k${i}`, piece);
			}
		expect(cache.totalChars()).toBeLessThanOrEqual(TOTAL_MAX_CHARS);
		expect(cache.read("shell", "local", "k2")).not.toBeNull();
	});

	it("evicts the oldest entry and retries when the storage is full", () => {
		const { cache, clock, storage } = make();
		cache.write("sessions", "local", "old", "a".repeat(1000));
		clock.t += 10;
		storage.quota = 2200;
		expect(cache.write("sessions", "local", "new", "b".repeat(1500))).toBe(true);
		expect(cache.read("sessions", "local", "old")).toBeNull();
		expect(cache.read("sessions", "local", "new")).not.toBeNull();
	});

	it("rebuilds a lost index from the entries", () => {
		const { cache, storage, clock } = make();
		cache.write("models", "local", "m", [1]);
		storage.removeItem(`omp.snap.${SNAPSHOT_VERSION}.index`);
		const again = createSnapshotCache({ storage, now: () => clock.t });
		expect(again.totalChars()).toBeGreaterThan(0);
		again.clearAll();
		expect(again.read("models", "local", "m")).toBeNull();
	});

	it("has no storage: reads miss and writes are refused", () => {
		const cache = createSnapshotCache({ storage: null });
		expect(cache.write("tabs", "local", "m", 1)).toBe(false);
		expect(cache.read("tabs", "local", "m")).toBeNull();
		expect(cache.peek("tabs", "local", "m")).toBeNull();
		expect(cache.keep("tabs", "local", "m")).toBe(false);
	});

	it("peeks at the stored text, whoever wrote it, without parsing it", () => {
		const { cache, storage } = make();
		expect(cache.peek("sessions", "local", "local")).toBeNull();
		cache.write("sessions", "local", "local", [{ path: "/a" }]);
		const key = `omp.snap.${SNAPSHOT_VERSION}.sessions.local.local`;
		expect(cache.peek("sessions", "local", "local")).toBe(storage.getItem(key));
		storage.setItem(key, "another window's text");
		expect(cache.peek("sessions", "local", "local")).toBe("another window's text");
	});

	it("keeps an unchanged entry it wrote the newest without writing it, until another write or its age says otherwise", () => {
		const { cache, clock, storage } = make();
		const writes: string[] = [];
		const setItem = storage.setItem.bind(storage);
		storage.setItem = (key, value) => {
			writes.push(key);
			setItem(key, value);
		};
		// Nothing written here yet: there is nothing to keep.
		expect(cache.keep("sessions", "local", "global")).toBe(false);
		cache.write("sessions", "local", "global", [{ path: "/a" }]);
		clock.t += 10;
		cache.write("sessions", "local", "other", "x".repeat(10));
		clock.t += 10;
		writes.length = 0;
		expect(cache.keep("sessions", "local", "global")).toBe(true);
		expect(writes).toEqual([]);
		// Kept as the newest: the entry written after it is the oldest and goes first.
		const limit = KIND_LIMITS.sessions;
		for (let i = 0; i < limit - 2; i++) {
			clock.t += 1;
			cache.write("sessions", "local", `k${i}`, i);
		}
		clock.t += 1;
		cache.write("sessions", "local", "last", 0);
		expect(cache.read("sessions", "local", "other")).toBeNull();
		expect(cache.read("sessions", "local", "global")?.value).toEqual([{ path: "/a" }]);

		// Another window wrote over it (its own write, its own time): no longer this write, so the writer writes again.
		const key = `omp.snap.${SNAPSHOT_VERSION}.sessions.local.global`;
		storage.setItem(key, JSON.stringify({ v: SNAPSHOT_VERSION, at: clock.t + 3, d: [{ path: "/b" }] }));
		expect(cache.keep("sessions", "local", "global")).toBe(false);
		cache.write("sessions", "local", "global", [{ path: "/a" }]);
		expect(cache.keep("sessions", "local", "global")).toBe(true);
		// Gone (removed, evicted): nothing to keep.
		cache.remove("sessions", "local", "global");
		expect(cache.keep("sessions", "local", "global")).toBe(false);
		// Written a day ago: written again, so a value in use never ages out.
		cache.write("sessions", "local", "global", [{ path: "/a" }]);
		clock.t += REWRITE_AFTER_MS;
		expect(cache.keep("sessions", "local", "global")).toBe(true);
		clock.t += 1;
		expect(cache.keep("sessions", "local", "global")).toBe(false);
		expect(REWRITE_AFTER_MS).toBeLessThan(SNAPSHOT_MAX_AGE_MS);
	});

	it("does not keep a write the clock went back past, which a later read would drop, but has it written again", () => {
		const { cache, clock, storage } = make();
		cache.write("sessions", "local", "global", [{ path: "/a" }]);
		// Back by the limit `read` allows: still kept.
		clock.t -= CLOCK_AHEAD_MS;
		expect(cache.keep("sessions", "local", "global")).toBe(true);
		// Back by more: a read (this window after a reload, or any other) would drop it as from the future.
		clock.t -= 1;
		expect(cache.keep("sessions", "local", "global")).toBe(false);
		const reloaded = createSnapshotCache({ storage, now: () => clock.t });
		expect(reloaded.read("sessions", "local", "global")).toBeNull();
		// The writer writes again at the clock's time; that write is kept and survives a reload.
		cache.write("sessions", "local", "global", [{ path: "/a" }]);
		expect(cache.keep("sessions", "local", "global")).toBe(true);
		expect(createSnapshotCache({ storage, now: () => clock.t }).read("sessions", "local", "global")).toEqual({
			value: [{ path: "/a" }],
			at: clock.t,
		});
	});
});

describe("batched writes", () => {
	it("writes only changed entries in a burst and keeps an unchanged head newest for eviction", () => {
		const { cache, storage, clock } = make();
		cache.write("shell", "local", "head", 1);
		clock.t++;
		cache.write("shell", "local", "old", 2);
		const writes = recordWrites(storage);
		clock.t++;
		cache.writeSoon("shell", "local", "head", 3);
		cache.writeSoon("shell", "local", "head", 1);
		cache.flush();
		expect(writes).toEqual([]);
		clock.t++;
		expect(
			cache.writeBatch([
				{ kind: "shell", ns: "local", key: "new", value: 4 },
				{ kind: "shell", ns: "local", key: "head", value: 1 },
			]),
		).toBe(true);
		expect(writes).toEqual([`omp.snap.${SNAPSHOT_VERSION}.shell.local.new`, INDEX]);
		expect(cache.read("shell", "local", "old")).toBeNull();
		expect(cache.read("shell", "local", "head")?.value).toBe(1);
	});

	const rows = (count: number, kind: SnapshotWrite["kind"] = "panel"): SnapshotWrite[] =>
		Array.from({ length: count }, (_, i) => ({ kind, ns: "local", key: `row:${i}`, value: { i, text: `row ${i}` } }));

	it("stores a hundred entries with one index write, as writing them one by one would", () => {
		const one = make();
		const batch = make();
		for (const { cache } of [one, batch]) cache.write("panel", "local", "head", { bots: 1 });
		const oneWrites = recordWrites(one.storage);
		const batchWrites = recordWrites(batch.storage);
		const writes = rows(100);
		for (const { kind, ns, key, value } of writes) one.cache.write(kind, ns, key, value);
		expect(batch.cache.writeBatch(writes)).toBe(true);
		// One by one: an entry and the whole index per row. Batched: the rows the kind keeps, and the index once.
		expect(oneWrites.filter(key => key === INDEX)).toHaveLength(100);
		expect(batchWrites.filter(key => key === INDEX)).toHaveLength(1);
		expect(batchWrites).toHaveLength(KIND_LIMITS.panel + 1);
		expect(batchWrites.at(-1)).toBe(INDEX);
		// The same entries survive: the newest of the kind, nothing written by the batch and evicted by it.
		const entries = (storage: MemoryStorage) => [...storage.map.entries()].filter(([key]) => key !== INDEX).sort();
		expect(entries(batch.storage)).toEqual(entries(one.storage));
		expect(batch.cache.read("panel", "local", "head")).toBeNull();
		expect(batch.cache.read("panel", "local", "row:35")).toBeNull();
		expect(batch.cache.read("panel", "local", "row:36")?.value).toEqual({ i: 36, text: "row 36" });
		expect(batch.cache.totalChars()).toBe(one.cache.totalChars());
	});

	it("keeps entries of other kinds and stores the last value given for a key", () => {
		const { cache, storage } = make();
		cache.write("tabs", "local", "main", ["a"]);
		const writes = recordWrites(storage);
		expect(
			cache.writeBatch([
				{ kind: "panel", ns: "local", key: "k", value: 1 },
				{ kind: "usage", ns: "local", key: "u", value: 2 },
				{ kind: "panel", ns: "local", key: "k", value: 3 },
			]),
		).toBe(true);
		expect(writes).toEqual([
			`omp.snap.${SNAPSHOT_VERSION}.usage.local.u`,
			`omp.snap.${SNAPSHOT_VERSION}.panel.local.k`,
			INDEX,
		]);
		expect(cache.read("panel", "local", "k")?.value).toBe(3);
		expect(cache.read("tabs", "local", "main")?.value).toEqual(["a"]);
		// An entry too big is refused, the rest still kept.
		expect(
			cache.writeBatch([
				{ kind: "panel", ns: "local", key: "big", value: "x".repeat(ENTRY_MAX_CHARS) },
				{ kind: "panel", ns: "local", key: "small", value: 4 },
			]),
		).toBe(false);
		expect(cache.read("panel", "local", "big")).toBeNull();
		expect(cache.read("panel", "local", "small")?.value).toBe(4);
	});

	it("keeps a batch-written entry the newest without writing it again", () => {
		const { cache, clock, storage } = make();
		cache.writeBatch(rows(3, "sessions"));
		clock.t += 10;
		const writes = recordWrites(storage);
		expect(cache.keep("sessions", "local", "row:1")).toBe(true);
		expect(writes).toEqual([]);
		clock.t += REWRITE_AFTER_MS;
		expect(cache.keep("sessions", "local", "row:1")).toBe(false);
	});

	it("queues soon-writes for one idle batch, and a reader or a flush writes them first", () => {
		const { cache, storage, soon } = make();
		const writes = recordWrites(storage);
		cache.writeSoon("panel", "local", "a", 1);
		cache.writeSoon("panel", "local", "b", 2);
		cache.writeSoon("panel", "local", "a", 3);
		expect(writes).toEqual([]);
		expect(soon).toHaveLength(1);
		soon[0]();
		expect(writes).toEqual([
			`omp.snap.${SNAPSHOT_VERSION}.panel.local.b`,
			`omp.snap.${SNAPSHOT_VERSION}.panel.local.a`,
			INDEX,
		]);
		expect(cache.read("panel", "local", "a")?.value).toBe(3);
		// A read of a queued key sees it (the batch it waited for is no longer scheduled); so does a peek.
		cache.writeSoon("panel", "local", "c", 4);
		expect(soon).toHaveLength(1);
		expect(cache.read("panel", "local", "c")?.value).toBe(4);
		expect(soon).toHaveLength(0);
		cache.writeSoon("panel", "local", "d", 5);
		expect(cache.peek("panel", "local", "d")).toContain('"d":5');
		cache.writeSoon("panel", "local", "e", 6);
		cache.flush();
		expect(cache.read("panel", "local", "e")?.value).toBe(6);
		// A plain write replaces what was queued for its key.
		cache.writeSoon("panel", "local", "f", "queued");
		cache.write("panel", "local", "f", "written");
		cache.flush();
		expect(cache.read("panel", "local", "f")?.value).toBe("written");
	});

	it("never writes a queued entry after it was removed or its namespace forgotten", () => {
		const { cache, soon } = make();
		cache.writeSoon("panel", "device:a", "rows", [1]);
		cache.writeSoon("panel", "device:b", "rows", [2]);
		cache.writeSoon("panel", "local", "gone", [3]);
		cache.clearNamespace("device:a");
		cache.remove("panel", "local", "gone");
		cache.flush();
		expect(cache.read("panel", "device:a", "rows")).toBeNull();
		expect(cache.read("panel", "local", "gone")).toBeNull();
		expect(cache.read("panel", "device:b", "rows")?.value).toEqual([2]);
		cache.writeSoon("panel", "local", "late", 1);
		cache.clearAll();
		expect(soon).toHaveLength(0);
		cache.flush();
		expect(cache.read("panel", "local", "late")).toBeNull();
	});

	it("has no storage: nothing is queued", () => {
		const cache = createSnapshotCache({ storage: null, schedule: () => () => {} });
		cache.writeSoon("tabs", "local", "m", 1);
		cache.flush();
		expect(cache.writeBatch([{ kind: "tabs", ns: "local", key: "m", value: 1 }])).toBe(false);
		expect(cache.read("tabs", "local", "m")).toBeNull();
	});
});

describe("snapshot privacy", () => {
	it("drops credential keys, token-shaped strings and picture bytes", () => {
		const input = {
			title: "deploy",
			apiKey: "sk-live-abcdefghijklmnop1234",
			nested: { Authorization: "Bearer abc", cookie: "a=b", ok: 1 },
			text: "use sk-abcdefghijklmnopqrstuv and ghp_abcdefghijklmnopqrstuv then Bearer abcdefghijklmnopqrstuvwxyz",
			jwt: "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dBjftJeZ4CVPmB92K27uhbUJU1p1r_wW1gFWFOEjXk",
			pem: "-----BEGIN PRIVATE KEY-----\nMIIabc\n-----END PRIVATE KEY-----",
			content: [{ type: "image", mimeType: "image/png", data: "AAAA".repeat(100), blobUrl: "/blob/tok" }],
			list: [{ password: "p", name: "n" }],
		};
		const out = scrub(input);
		const text = JSON.stringify(out);
		expect(text).not.toMatch(/sk-|ghp_|Bearer abc|eyJhb|PRIVATE KEY|AAAA|"cookie"|"password"|apiKey|\/blob\//);
		expect(out.title).toBe("deploy");
		expect(out.nested).toEqual({ ok: 1 });
		expect(out.list).toEqual([{ name: "n" }]);
		expect(out.content[0]).toEqual({ type: "image", mimeType: "image/png" });
		// The input is untouched.
		expect(input.apiKey).toContain("sk-live");
	});

	it("scrubs on write, so a stored value never carries a secret", () => {
		const { cache, storage } = make();
		cache.write("transcript", "local", "s", { token: "t", text: "key sk-abcdefghijklmnopqrstuv" });
		const raw = [...storage.map.values()].join("\n");
		expect(raw).not.toContain("sk-abc");
		expect(raw).not.toContain('"token"');
	});
});

describe("deferred writer", () => {
	it("coalesces repeated writes of one key into one produced value", () => {
		const { cache } = make();
		const queue: Array<() => void> = [];
		const write = createDeferredWriter(
			() => cache,
			run => {
				queue.push(run);
				return () => {};
			},
		);
		let latest = 0;
		for (let i = 1; i <= 5; i++) {
			latest = i;
			write("tabs", "local", "main", () => latest);
		}
		expect(queue).toHaveLength(1);
		queue[0]();
		expect(cache.read<number>("tabs", "local", "main")?.value).toBe(5);
		write("tabs", "local", "main", () => 6);
		expect(queue).toHaveLength(2);
	});
});
