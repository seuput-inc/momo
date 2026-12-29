import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { IpcSessionsChanged, SessionInfo } from "../../shared/ipc-types";
import type { VersionedSessionList } from "../../shared/session-list-delta";
import { resetSnapshotsForTest, snapshots } from "../lib/snapshot-cache";
import { READ_RETRY_MS, refreshHeldSessionLists, resetSessionListFeeds, sessionListFeed } from "./session-list";

class Memory {
	readonly map = new Map<string, string>();
	get length() {
		return this.map.size;
	}
	key(i: number) {
		return [...this.map.keys()][i] ?? null;
	}
	getItem(k: string) {
		return this.map.get(k) ?? null;
	}
	setItem(k: string, v: string) {
		this.map.set(k, v);
	}
	removeItem(k: string) {
		this.map.delete(k);
	}
}

const row = (path: string, title = path): SessionInfo =>
	({ path, title, modified: 1, size: 1 }) as unknown as SessionInfo;

function install(list: () => Promise<SessionInfo[]>, remove: (path: string) => Promise<void> = async () => {}) {
	vi.stubGlobal("window", {
		setTimeout,
		clearTimeout,
		omp: {
			sessions: { list, listShared: async () => ({ version: "e.1", sessions: await list() }), delete: remove },
			events: { onSessionsChanged: () => () => {} },
		},
	});
}

beforeEach(() => {
	Object.defineProperty(globalThis, "localStorage", { configurable: true, value: new Memory() });
	resetSnapshotsForTest();
	resetSessionListFeeds();
});
afterEach(() => {
	vi.unstubAllGlobals();
	Reflect.deleteProperty(globalThis, "localStorage");
	resetSnapshotsForTest();
	resetSessionListFeeds();
});

describe("session list snapshot", () => {
	it("paints the last list at once (no loading state) and replaces it in place when the read answers", async () => {
		snapshots().write("sessions", "local", "global", [row("/a"), row("/b")]);
		let answer: (rows: SessionInfo[]) => void = () => {};
		install(() => new Promise(resolve => (answer = resolve)));
		const feed = sessionListFeed("global");
		expect(feed.store.getState()).toMatchObject({ isLoading: false, error: null });
		expect(feed.store.getState().sessions.map(s => s.path)).toEqual(["/a", "/b"]);
		const release = feed.retain();
		// Retaining reads again but never turns the shown rows back into a wait.
		expect(feed.store.getState().isLoading).toBe(false);
		const kept = feed.store.getState().sessions[0];
		answer([row("/a"), row("/c")]);
		await vi.waitFor(() => expect(feed.store.getState().sessions.map(s => s.path)).toEqual(["/a", "/c"]));
		expect(feed.store.getState().sessions[0]).toBe(kept);
		release();
	});

	it("takes a host row whose listing changed though its file did not: a tab there closed, its opener or verdict came", async () => {
		const held = { ...row("/child"), heldOnHost: true as const };
		snapshots().write("sessions", "device:dev-1", "global", [held, row("/boss")]);
		const read = Promise.withResolvers<SessionInfo[]>();
		install(() => read.promise);
		const feed = sessionListFeed("global", "dev-1");
		const release = feed.retain();
		// Same journal (modified, size, title): the host's tab let go of it, and it now knows the opener and the verdict.
		read.resolve([
			{ ...row("/child"), openedBySession: "/boss", childProblem: "unmerged" },
			{ ...row("/boss"), openedBySession: null },
		]);
		await vi.waitFor(() => expect(feed.store.getState().sessions[0]?.heldOnHost).toBeUndefined());
		expect(feed.store.getState().sessions.map(s => [s.openedBySession, s.childProblem])).toEqual([
			["/boss", "unmerged"],
			[null, undefined],
		]);
		release();
	});

	it("takes a person-close or reopening even when the opener and journal are unchanged", async () => {
		const child = { ...row("/child"), openedBySession: "/boss" };
		let current: SessionInfo = { ...child, personClosedChild: true };
		snapshots().write("sessions", "device:dev-1", "global", [child]);
		install(async () => [current]);
		const feed = sessionListFeed("global", "dev-1");
		const release = feed.retain();
		await vi.waitFor(() => expect(feed.store.getState().sessions[0]?.personClosedChild).toBe(true));
		current = child;
		feed.refresh();
		await vi.waitFor(() => expect(feed.store.getState().sessions[0]).toEqual(child));
		current = { ...child, restoredFamily: null };
		feed.refresh();
		await vi.waitFor(() => expect(feed.store.getState().sessions[0]?.restoredFamily).toBeNull());
		release();
	});

	it("takes a row whose automatic title came, changed or went though its file did not", async () => {
		snapshots().write("sessions", "local", "global", [{ ...row("/a"), title: "Release prep" }]);
		const read = Promise.withResolvers<SessionInfo[]>();
		install(() => read.promise);
		const feed = sessionListFeed("global");
		const release = feed.retain();
		read.resolve([{ ...row("/a"), title: "Release prep", autoTitle: "Fix login bug" }]);
		await vi.waitFor(() => expect(feed.store.getState().sessions[0]?.autoTitle).toBe("Fix login bug"));
		release();
	});

	it("a host's last-known rows are replaced once a read answers, though the first reads failed", async () => {
		vi.useFakeTimers();
		try {
			// Rows from before sessions were deleted on the host; the link has just come up and the host does not answer yet.
			snapshots().write("sessions", "device:dev-1", "global", [row("/gone"), row("/kept")]);
			let fail = true;
			install(async () => {
				if (fail) throw new Error("remote_offline");
				return [row("/kept")];
			});
			const feed = sessionListFeed("global", "dev-1");
			const release = feed.retain();
			await vi.advanceTimersByTimeAsync(0);
			expect(feed.store.getState().error).toBe("remote_offline");
			await vi.advanceTimersByTimeAsync(READ_RETRY_MS);
			fail = false;
			await vi.advanceTimersByTimeAsync(READ_RETRY_MS * 2);
			expect(feed.store.getState().sessions.map(s => s.path)).toEqual(["/kept"]);
			expect(feed.store.getState().live).toBe(true);
			release();
		} finally {
			vi.useRealTimers();
		}
	});

	it("is loading only when nothing is known, and a host's list is never another host's", () => {
		snapshots().write("sessions", "device:dev-1", "global", [row("/host")]);
		install(() => new Promise(() => {}));
		expect(sessionListFeed("global").store.getState().sessions).toEqual([]);
		expect(sessionListFeed("global").store.getState().isLoading).toBe(true);
		expect(
			sessionListFeed("global", "dev-1")
				.store.getState()
				.sessions.map(s => s.path),
		).toEqual(["/host"]);
		expect(sessionListFeed("global", "dev-2").store.getState().sessions).toEqual([]);
	});

	it("reads again only when its own machine's list changed, not another's", async () => {
		vi.useFakeTimers();
		const listeners: Array<(change: { device?: string }) => void> = [];
		const reads: Array<string | undefined> = [];
		vi.stubGlobal("window", {
			setTimeout,
			clearTimeout,
			omp: {
				sessions: {
					listShared: async (device?: string) => {
						reads.push(device);
						return { version: "e.1", sessions: [] };
					},
				},
				events: {
					onSessionsChanged: (listener: (change: { device?: string }) => void) => {
						listeners.push(listener);
						return () => {};
					},
				},
			},
		});
		const releaseLocal = sessionListFeed("global").retain();
		const releaseHost = sessionListFeed("global", "dev-studio").retain();
		await vi.runAllTimersAsync();
		reads.length = 0;
		const changed = async (change: { device?: string }) => {
			for (const listener of listeners) listener(change);
			await vi.runAllTimersAsync();
		};

		// This computer's journals move while the host's do not: only this computer's list is read again.
		await changed({});
		expect(reads).toEqual([undefined]);
		reads.length = 0;
		await changed({ device: "dev-studio" });
		expect(reads).toEqual(["dev-studio"]);
		reads.length = 0;
		await changed({ device: "dev-other" });
		expect(reads).toEqual([]);
		releaseLocal();
		releaseHost();
		vi.useRealTimers();
	});

	it("keeps its rows when the last holder lets go", () => {
		snapshots().write("sessions", "local", "global", [row("/a")]);
		install(() => new Promise(() => {}));
		const feed = sessionListFeed("global");
		const release = feed.retain();
		release();
		expect(feed.store.getState().sessions.map(s => s.path)).toEqual(["/a"]);
		expect(feed.store.getState().isLoading).toBe(false);
	});

	it("writes the list it read back to the snapshot, bounded", async () => {
		vi.useFakeTimers();
		try {
			const rows = Array.from({ length: 400 }, (_, i) => row(`/s${i}`));
			install(() => Promise.resolve(rows));
			const feed = sessionListFeed("global");
			const release = feed.retain();
			await vi.advanceTimersByTimeAsync(2000);
			const saved = snapshots().read<SessionInfo[]>("sessions", "local", "global")?.value;
			expect(saved).toHaveLength(150);
			release();
		} finally {
			vi.useRealTimers();
		}
	});

	it("a delete drops the row from every list of the device and from each one's last-known copy, held or not", async () => {
		snapshots().write("sessions", "local", "global", [row("/a"), row("/gone")]);
		snapshots().write("sessions", "local", "local", [row("/gone"), row("/b")]);
		const remove = vi.fn(async () => {});
		install(async () => [row("/a"), row("/b")], remove);
		const global = sessionListFeed("global");
		await global.deleteSession("/gone");
		expect(remove).toHaveBeenCalledWith("/gone");
		expect(global.store.getState().sessions.map(s => s.path)).not.toContain("/gone");
		// The local list nobody showed paints without it on its next mount (a relaunch, a phone reload).
		expect(
			snapshots()
				.read<SessionInfo[]>("sessions", "local", "local")
				?.value?.map(s => s.path),
		).toEqual(["/b"]);
		expect(
			snapshots()
				.read<SessionInfo[]>("sessions", "local", "global")
				?.value?.map(s => s.path),
		).toEqual(["/a"]);
		expect(
			sessionListFeed("local")
				.store.getState()
				.sessions.map(s => s.path),
		).toEqual(["/b"]);
	});

	it("keeps a deleted savedId absent from a late read, snapshots and a reconnecting host-list consumer", async () => {
		vi.useFakeTimers();
		const savedId = "/P";
		const device = "dev-host";
		const ns = `device:${device}`;
		const beforeDelete = [row(savedId), row("/kept")];
		const afterDelete = [row("/kept")];
		const staleRead = Promise.withResolvers<SessionInfo[]>();
		const freshRead = Promise.withResolvers<SessionInfo[]>();
		const list = vi.fn(() => freshRead.promise).mockImplementationOnce(() => staleRead.promise);
		const remove = vi.fn(async () => {});
		install(list, remove);
		snapshots().write("sessions", ns, "global", beforeDelete);
		snapshots().write("sessions", ns, "local", beforeDelete);
		const feed = sessionListFeed("global", device);
		let release = feed.retain();
		let unsubscribe = () => {};
		try {
			expect(feed.store.getState().sessions.map(s => s.path)).toContain(savedId);
			await feed.deleteSession(savedId);
			expect(remove).toHaveBeenCalledWith(savedId, device);
			expect(feed.store.getState().sessions.map(s => s.path)).not.toContain(savedId);
			const observed: string[] = [];
			unsubscribe = feed.store.subscribe(state => observed.push(...state.sessions.map(s => s.path)));

			staleRead.resolve(beforeDelete);
			await vi.runAllTimersAsync();
			expect.soft(observed).not.toContain(savedId);
			expect.soft(feed.store.getState().sessions.map(s => s.path)).toEqual(["/kept"]);
			for (const scope of ["global", "local"] as const)
				expect
					.soft(
						snapshots()
							.read<SessionInfo[]>("sessions", ns, scope)
							?.value.map(s => s.path),
					)
					.toEqual(["/kept"]);

			release();
			release = () => {};
			resetSessionListFeeds();
			resetSnapshotsForTest();
			const reconnected = sessionListFeed("global", device);
			expect.soft(reconnected.store.getState().sessions.map(s => s.path)).toEqual(["/kept"]);
			release = reconnected.retain();
			freshRead.resolve(afterDelete);
			await vi.runAllTimersAsync();
			expect(reconnected.store.getState().sessions.map(s => s.path)).toEqual(["/kept"]);
			expect(
				snapshots()
					.read<SessionInfo[]>("sessions", ns, "global")
					?.value.map(s => s.path),
			).toEqual(["/kept"]);
		} finally {
			unsubscribe();
			release();
			vi.useRealTimers();
		}
	});

	it.each([
		["global", "answer", "before"],
		["local", "answer", "before"],
		["global", "error", "before"],
		["local", "error", "before"],
		["global", "answer", "after"],
		["local", "answer", "after"],
		["global", "error", "after"],
		["local", "error", "after"],
	] as const)("%s deletion fences both scopes' late %s %s fresh reads", async (scope, outcome, order) => {
		vi.useFakeTimers();
		const before = [row("/P"), row("/kept")];
		const after = [row("/kept"), row("/new")];
		const lateGlobal = Promise.withResolvers<SessionInfo[]>();
		const lateLocal = Promise.withResolvers<SessionInfo[]>();
		const freshGlobal = Promise.withResolvers<SessionInfo[]>();
		const freshLocal = Promise.withResolvers<SessionInfo[]>();
		const globalRead = vi.fn(() => freshGlobal.promise).mockImplementationOnce(() => lateGlobal.promise);
		const localRead = vi.fn(() => freshLocal.promise).mockImplementationOnce(() => lateLocal.promise);
		vi.stubGlobal("window", {
			setTimeout,
			clearTimeout,
			omp: {
				sessions: {
					list: localRead,
					listShared: async (device?: string) => ({
						version: "e.1",
						sessions: device === "dev-other" ? before : await globalRead(),
					}),
					delete: async () => {},
				},
				events: { onSessionsChanged: () => () => {} },
			},
		});
		for (const each of ["global", "local"] as const) snapshots().write("sessions", "device:dev-host", each, before);
		const global = sessionListFeed("global", "dev-host");
		const local = sessionListFeed("local", "dev-host");
		const other = sessionListFeed("global", "dev-other");
		const releases = [global.retain(), local.retain(), other.retain()];
		try {
			await sessionListFeed(scope, "dev-host").deleteSession("/P");
			if (order === "after") {
				freshGlobal.resolve(after);
				freshLocal.resolve(after);
				await vi.runAllTimersAsync();
			}
			if (outcome === "answer") {
				lateGlobal.resolve(before);
				lateLocal.resolve(before);
			} else {
				lateGlobal.reject(new Error("old read failed"));
				lateLocal.reject(new Error("old read failed"));
			}
			await vi.runAllTimersAsync();
			const expected = order === "after" ? after : [row("/kept")];
			for (const feed of [global, local])
				expect(feed.store.getState()).toMatchObject({ sessions: expected, error: null });
			for (const each of ["global", "local"] as const)
				expect(
					snapshots()
						.read<SessionInfo[]>("sessions", "device:dev-host", each)
						?.value.map(s => s.path),
				).toEqual(expected.map(s => s.path));
			expect(other.store.getState().sessions.map(s => s.path)).toEqual(["/P", "/kept"]);

			freshGlobal.resolve(after);
			freshLocal.resolve(after);
			await vi.runAllTimersAsync();
			for (const feed of [global, local])
				expect(feed.store.getState().sessions.map(s => s.path)).toEqual(["/kept", "/new"]);
		} finally {
			for (const release of releases) release();
			vi.useRealTimers();
		}
	});

	it.each(["global", "local"] as const)(
		"a rejected %s delete leaves real rows and pending reads intact",
		async scope => {
			vi.useFakeTimers();
			const before = [row("/P"), row("/kept")];
			const read = Promise.withResolvers<SessionInfo[]>();
			const deletion = Promise.withResolvers<void>();
			install(
				() => read.promise,
				() => deletion.promise,
			);
			for (const each of ["global", "local"] as const) snapshots().write("sessions", "local", each, before);
			const global = sessionListFeed("global");
			const local = sessionListFeed("local");
			const releases = [global.retain(), local.retain()];
			const observed: string[][] = [];
			const subscriptions = [global, local].map(feed =>
				feed.store.subscribe(state => observed.push(state.sessions.map(s => s.path))),
			);
			try {
				const deleting = sessionListFeed(scope).deleteSession("/P");
				const rejected = expect(deleting).rejects.toThrow("delete refused");
				deletion.reject(new Error("delete refused"));
				await rejected;
				for (const feed of [global, local])
					expect(feed.store.getState().sessions.map(s => s.path)).toEqual(["/P", "/kept"]);
				for (const each of ["global", "local"] as const)
					expect(
						snapshots()
							.read<SessionInfo[]>("sessions", "local", each)
							?.value.map(s => s.path),
					).toEqual(["/P", "/kept"]);

				read.resolve([...before, row("/new")]);
				await vi.runAllTimersAsync();
				for (const feed of [global, local])
					expect(feed.store.getState().sessions.map(s => s.path)).toEqual(["/P", "/kept", "/new"]);
				expect(observed.length).toBeGreaterThan(0);
				for (const paths of observed) expect(paths).toContain("/P");
			} finally {
				for (const unsubscribe of subscriptions) unsubscribe();
				for (const release of releases) release();
				vi.useRealTimers();
			}
		},
	);

	it("a session deleted on another device leaves the local list's copy once the global list is read (a phone reload)", async () => {
		snapshots().write("sessions", "local", "local", [row("/gone"), row("/b")]);
		install(async () => [row("/a"), row("/b")]);
		const release = sessionListFeed("global").retain();
		await vi.waitFor(() =>
			expect(
				snapshots()
					.read<SessionInfo[]>("sessions", "local", "local")
					?.value?.map(s => s.path),
			).toEqual(["/b"]),
		);
		release();
		resetSessionListFeeds();
		expect(
			sessionListFeed("local")
				.store.getState()
				.sessions.map(s => s.path),
		).toEqual(["/b"]);
	});
});

describe("held list recovery", () => {
	it("waits for the read after an in-flight snapshot before acknowledging resync", async () => {
		const old = Promise.withResolvers<SessionInfo[]>();
		const fresh = Promise.withResolvers<SessionInfo[]>();
		let reads = 0;
		install(() => (++reads === 1 ? old.promise : fresh.promise));
		const feed = sessionListFeed("global");
		const release = feed.retain();
		try {
			let completed = false;
			const recovery = Promise.resolve(refreshHeldSessionLists()).then(value => {
				completed = true;
				return value;
			});
			await Promise.resolve();
			expect(completed).toBe(false);
			old.resolve([row("/deleted")]);
			await vi.waitFor(() => expect(reads).toBe(2));
			expect(completed).toBe(false);
			fresh.resolve([row("/kept")]);
			expect(await recovery).toBe(true);
			expect(feed.store.getState().sessions.map(session => session.path)).toEqual(["/kept"]);
		} finally {
			release();
		}
	});

	it("reports a failed authoritative read without clearing the last known rows", async () => {
		let reads = 0;
		install(() => (++reads === 1 ? Promise.resolve([row("/kept")]) : Promise.reject(new Error("list unavailable"))));
		const feed = sessionListFeed("global");
		const release = feed.retain();
		try {
			await vi.waitFor(() => expect(feed.store.getState().sessions.map(session => session.path)).toEqual(["/kept"]));
			expect(await Promise.resolve(refreshHeldSessionLists())).toBe(false);
			expect(feed.store.getState().error).toBe("list unavailable");
			expect(feed.store.getState().sessions.map(session => session.path)).toEqual(["/kept"]);
		} finally {
			release();
		}
	});
});

describe("the numbered global list", () => {
	const at = (path: string, title = path): SessionInfo =>
		({ path, title, modified: "2026-10-30T10:00:00.000Z", size: 1 }) as unknown as SessionInfo;

	/** A window whose main answers `listShared` with what `answer` holds when the read lands. */
	function numbered(first: VersionedSessionList) {
		vi.useFakeTimers();
		const listeners: Array<(change: IpcSessionsChanged) => void> = [];
		const pending: Array<() => void> = [];
		const state = { answer: first, reads: 0, hold: false };
		vi.stubGlobal("window", {
			setTimeout,
			clearTimeout,
			omp: {
				sessions: {
					listShared: () => {
						state.reads++;
						if (!state.hold) return Promise.resolve(state.answer);
						const read = Promise.withResolvers<VersionedSessionList>();
						pending.push(() => read.resolve(state.answer));
						return read.promise;
					},
					delete: async () => {},
				},
				events: {
					onSessionsChanged: (listener: (change: IpcSessionsChanged) => void) => {
						listeners.push(listener);
						return () => {};
					},
				},
			},
		});
		const push = async (change: IpcSessionsChanged) => {
			for (const listener of listeners) listener(change);
			await vi.runAllTimersAsync();
		};
		const land = async () => {
			for (const answer of pending.splice(0)) answer();
			await vi.runAllTimersAsync();
		};
		// The read's answer lands and a change is pushed in the same turn of the event loop, before the read's `.then`.
		const together = async (change: IpcSessionsChanged) => {
			for (const answer of pending.splice(0)) answer();
			for (const listener of listeners) listener(change);
			await vi.runAllTimersAsync();
		};
		return { state, push, land, together };
	}
	afterEach(() => vi.useRealTimers());

	it("keeps size changes in the numbered copy without waking list views", async () => {
		const row = at("/a");
		const { state, push } = numbered({ version: "e.1", sessions: [row] });
		const feed = sessionListFeed("global");
		const release = feed.retain();
		try {
			await vi.runAllTimersAsync();
			const changed = vi.fn();
			const stop = feed.view.subscribe(changed);
			const before = feed.view.getState();
			for (const size of [2, 3]) {
				const list = { base: `e.${size - 1}`, version: `e.${size}`, set: [{ ...row, size }], remove: [] };
				await push({ list });
				expect(feed.store.getState().sessions[0].size).toBe(size);
				expect(feed.view.getState()).toBe(before);
			}
			expect(changed).not.toHaveBeenCalled();
			const renamed = { ...row, size: 4, title: "Updated" };
			await push({ list: { base: "e.3", version: "e.4", set: [renamed], remove: [] } });
			expect(feed.view.getState().sessions).toEqual([renamed]);
			expect(changed).toHaveBeenCalledTimes(1);
			expect(state.reads).toBe(1);
			stop();
		} finally {
			release();
		}
	});

	it("searches only the moved row, preserving reconciled references and pruning the local snapshot", async () => {
		const rows = Array.from({ length: 10_000 }, (_, i) => at(`/${String(i).padStart(5, "0")}`));
		snapshots().write("sessions", "local", "global", rows.slice(0, 2));
		snapshots().write("sessions", "local", "local", rows.slice(0, 2));
		const { state, push } = numbered({ version: "e.1", sessions: rows });
		const feed = sessionListFeed("global");
		const seeded = feed.store.getState().sessions[0];
		const release = feed.retain();
		try {
			await vi.runAllTimersAsync();
			const before = feed.store.getState().sessions;
			expect(before[0]).toBe(seeded);
			const moved = { ...rows[7000], modified: "2026-10-31T10:00:00.000Z" };
			const parse = vi.spyOn(Date, "parse");
			try {
				await push({ list: { base: "e.1", version: "e.2", set: [moved], remove: [rows[1].path] } });
				expect(parse.mock.calls.length).toBeLessThan(100);
			} finally {
				parse.mockRestore();
			}
			const after = feed.store.getState().sessions;
			expect(after).toHaveLength(rows.length - 1);
			expect(after[0]).toBe(moved);
			expect(after[1]).toBe(seeded);
			expect(before[7000]).toBe(rows[7000]);
			expect(snapshots().read<SessionInfo[]>("sessions", "local", "local")?.value).toEqual([seeded]);
			await push({ list: { base: "e.2", version: "e.3", set: [{ ...moved }], remove: [] } });
			expect(feed.store.getState().sessions).toBe(after);
			expect(state.reads).toBe(1);
		} finally {
			release();
		}
	});

	it("reconciles an uncertain display and an older host's unordered rows before advancing the index", async () => {
		const { push } = numbered({ version: "e.1", sessions: [at("/b"), at("/a"), at("/b", "last")] });
		const feed = sessionListFeed("global");
		const release = feed.retain();
		try {
			await vi.runAllTimersAsync();
			await push({ list: { base: "e.1", version: "e.2", set: [at("/c")], remove: [] } });
			expect(feed.store.getState().sessions.map(s => s.title)).toEqual(["/a", "last", "/c"]);
			const optimistic = at("/a", "Renamed");
			feed.store.setState({ sessions: [optimistic, at("/b", "last"), at("/c")] });
			await push({ list: { base: "e.2", version: "e.3", set: [at("/a", "Renamed")], remove: ["/b"] } });
			expect(feed.store.getState().sessions).toEqual([optimistic, at("/c")]);
			expect(feed.store.getState().sessions[0]).toBe(optimistic);
		} finally {
			release();
		}
	});

	it("waits for another authoritative read if a new incarnation changes the list during recovery", async () => {
		const { state, push, land } = numbered({ version: "old.1", sessions: [at("/deleted")] });
		const feed = sessionListFeed("global");
		const release = feed.retain();
		try {
			await vi.runAllTimersAsync();
			state.hold = true;
			let completed = false;
			const recovery = Promise.resolve(refreshHeldSessionLists()).then(ok => {
				completed = true;
				return ok;
			});
			await push({ list: { base: "new.1", version: "new.2", set: [at("/kept")], remove: ["/deleted"] } });
			await land();
			expect(completed).toBe(false);
			state.answer = { version: "new.2", sessions: [at("/kept")] };
			await land();
			expect(await recovery).toBe(true);
			expect(feed.store.getState().sessions.map(session => session.path)).toEqual(["/kept"]);
		} finally {
			release();
		}
	});

	it("forgets the numbered copy on delete so a delta cannot restore its deleted row after a failed read", async () => {
		const { state, push, land } = numbered({ version: "e.1", sessions: [at("/P"), at("/kept")] });
		const feed = sessionListFeed("global");
		const release = feed.retain();
		let unsubscribe = () => {};
		try {
			await vi.runAllTimersAsync();
			state.hold = true;
			vi.spyOn(window.omp.sessions, "listShared").mockRejectedValueOnce(new Error("read failed"));
			await feed.deleteSession("/P");
			await vi.advanceTimersByTimeAsync(0);
			expect(feed.store.getState().error).toBe("read failed");
			const observed: string[] = [];
			unsubscribe = feed.store.subscribe(next => observed.push(...next.sessions.map(s => s.path)));

			await push({ list: { base: "e.1", version: "e.2", set: [at("/new")], remove: [] } });
			expect(observed).not.toContain("/P");
			expect(feed.store.getState().sessions.map(s => s.path)).toEqual(["/kept"]);
			state.answer = { version: "e.2", sessions: [at("/kept"), at("/new")] };
			await land();
			expect(feed.store.getState().sessions.map(s => s.path)).toEqual(["/kept", "/new"]);
			expect(observed).not.toContain("/P");
		} finally {
			unsubscribe();
			release();
		}
	});

	it("applies a pushed change of the version it holds and reads nothing", async () => {
		const { state, push } = numbered({ version: "e.1", sessions: [at("/a"), at("/b")] });
		const feed = sessionListFeed("global");
		const release = feed.retain();
		await vi.runAllTimersAsync();
		expect(state.reads).toBe(1);
		const kept = feed.store.getState().sessions[0];

		await push({ list: { base: "e.1", version: "e.2", set: [at("/b", "Renamed")], remove: [] } });
		expect(feed.store.getState().sessions.map(s => [s.path, s.title])).toEqual([
			["/a", "/a"],
			["/b", "Renamed"],
		]);
		// A row the change left alone keeps its object: nothing that shows it renders again.
		expect(feed.store.getState().sessions[0]).toBe(kept);
		await push({ list: { base: "e.2", version: "e.3", set: [], remove: ["/a"] } });
		expect(feed.store.getState().sessions.map(s => s.path)).toEqual(["/b"]);
		// The version it already holds (a read that answered with it) changes nothing either.
		await push({ list: { base: "e.2", version: "e.3", set: [], remove: ["/b"] } });
		expect(feed.store.getState().sessions.map(s => s.path)).toEqual(["/b"]);
		expect(state.reads).toBe(1);
		release();
	});

	it("reads the whole list once when it missed a change, then applies the next one", async () => {
		const { state, push } = numbered({ version: "e.1", sessions: [at("/a")] });
		const feed = sessionListFeed("global");
		const release = feed.retain();
		await vi.runAllTimersAsync();

		// e.2 never came (released meanwhile, a dropped link): e.3 does not apply to e.1.
		state.answer = { version: "e.3", sessions: [at("/a"), at("/c")] };
		await push({ list: { base: "e.2", version: "e.3", set: [at("/c")], remove: [] } });
		expect(state.reads).toBe(2);
		expect(feed.store.getState().sessions.map(s => s.path)).toEqual(["/a", "/c"]);
		await push({ list: { base: "e.3", version: "e.4", set: [at("/d")], remove: [] } });
		expect(feed.store.getState().sessions.map(s => s.path)).toEqual(["/a", "/c", "/d"]);
		expect(state.reads).toBe(2);
		release();
	});

	it("reads again after a read under way answered an older version than a change named meanwhile", async () => {
		const { state, push, land } = numbered({ version: "e.1", sessions: [at("/a")] });
		state.hold = true;
		const feed = sessionListFeed("global");
		const release = feed.retain();
		await push({ list: { base: "e.1", version: "e.2", set: [at("/b")], remove: [] } });
		expect(state.reads).toBe(1);
		// Main took the list before e.2 and sent it after: the read is behind the change, so it is read once more.
		await land();
		state.answer = { version: "e.2", sessions: [at("/a"), at("/b")] };
		await land();
		expect(state.reads).toBe(2);
		expect(feed.store.getState().sessions.map(s => s.path)).toEqual(["/a", "/b"]);

		// A read that already holds what a change under way named is not read again.
		await push({ list: { base: "e.2", version: "e.3", set: [at("/c")], remove: [] } });
		expect(state.reads).toBe(2);
		release();
	});

	it("keeps a change pushed in the same turn as the answer of the read under way", async () => {
		const { state, land, together } = numbered({ version: "e.1", sessions: [at("/a"), at("/b")] });
		state.hold = true;
		const feed = sessionListFeed("global");
		const release = feed.retain();
		await vi.runAllTimersAsync();
		expect(state.reads).toBe(1);
		// The answer was taken at e.1; the change of e.1 behind it removes /a.
		await together({ list: { base: "e.1", version: "e.2", set: [], remove: ["/a"] } });
		// The answer is older than the change: read once more, and the answer of that read is the list as of e.2.
		expect(state.reads).toBe(2);
		state.answer = { version: "e.2", sessions: [at("/b")] };
		await land();
		expect(feed.store.getState().sessions.map(s => s.path)).toEqual(["/b"]);
		// The next change applies to e.2, and nothing brings /a back.
		await together({ list: { base: "e.2", version: "e.3", set: [at("/c")], remove: [] } });
		expect(feed.store.getState().sessions.map(s => s.path)).toEqual(["/b", "/c"]);
		release();
	});
});

describe("a list whose machine never stops changing", () => {
	/** Every ask answers the newest row after `delay` ms; `changes` pushes a bare change every `every` ms. */
	function churning(delay = 0) {
		vi.useFakeTimers();
		let listeners: Array<(change: IpcSessionsChanged) => void> = [];
		const state = { version: 0, reads: 0, reading: 0, most: 0 };
		const list = async () => {
			state.reads++;
			state.most = Math.max(state.most, ++state.reading);
			const version = state.version;
			if (delay > 0) await new Promise(resolve => setTimeout(resolve, delay));
			state.reading--;
			return [row(`/v${version}`)];
		};
		vi.stubGlobal("window", {
			setTimeout,
			clearTimeout,
			omp: {
				sessions: {
					list,
					listShared: async () => {
						const sessions = await list();
						return { version: `e.${state.reads}`, sessions };
					},
				},
				events: {
					onSessionsChanged: (listener: (change: IpcSessionsChanged) => void) => {
						listeners.push(listener);
						return () => {
							listeners = listeners.filter(each => each !== listener);
						};
					},
				},
			},
		});
		const changes = async (count: number, every: number, device?: string) => {
			for (let i = 0; i < count; i++) {
				state.version++;
				for (const listener of listeners) listener(device === undefined ? {} : { device });
				await vi.advanceTimersByTimeAsync(every);
			}
		};
		return { state, changes };
	}
	const shown = (feed: ReturnType<typeof sessionListFeed>) =>
		Number(feed.store.getState().sessions[0]?.path.slice("/v".length));
	afterEach(() => vi.useRealTimers());

	for (const [scope, device] of [
		["global", "dev-studio"],
		["global", undefined],
		["local", undefined],
	] as const)
		it(`reads the ${device ? "paired host's" : "own"} ${scope} list within a bound, not once per change`, async () => {
			const { state, changes } = churning();
			const feed = sessionListFeed(scope, device);
			const release = feed.retain();
			await vi.advanceTimersByTimeAsync(0);
			expect(state.reads).toBe(1);
			// 30 s of changes 300 ms apart: the 350 ms quiet a read waits for never comes.
			for (let i = 0; i < 10; i++) {
				await changes(10, 300, device);
				expect(state.version - shown(feed)).toBeLessThanOrEqual(7);
			}
			expect(state.reads).toBeGreaterThanOrEqual(13);
			expect(state.reads).toBeLessThanOrEqual(16);
			// They stop: the last one is shown after the usual quiet, and nothing reads on.
			await vi.advanceTimersByTimeAsync(350);
			expect(shown(feed)).toBe(state.version);
			const reads = state.reads;
			await vi.advanceTimersByTimeAsync(60_000);
			expect(state.reads).toBe(reads);
			release();
		});

	it("reads once, 350 ms after it, for a lone change or a short burst", async () => {
		const { state, changes } = churning();
		const feed = sessionListFeed("local");
		const release = feed.retain();
		await vi.advanceTimersByTimeAsync(0);
		for (const burst of [1, 4]) {
			const before = state.reads;
			await changes(burst, 100);
			await vi.advanceTimersByTimeAsync(249);
			expect(state.reads).toBe(before);
			await vi.advanceTimersByTimeAsync(1);
			expect(state.reads).toBe(before + 1);
			await vi.advanceTimersByTimeAsync(10_000);
			expect(state.reads).toBe(before + 1);
			expect(shown(feed)).toBe(state.version);
		}
		release();
	});

	it("rests between reads that take longer than the bound, and still ends on the last change", async () => {
		const { state, changes } = churning(5000);
		const feed = sessionListFeed("global", "dev-slow");
		const release = feed.retain();
		// 70 s: a 5 s read and at most 2 s of rest each, so about ten reads, never two at once.
		await changes(233, 300, "dev-slow");
		expect(state.reads).toBeGreaterThanOrEqual(9);
		expect(state.reads).toBeLessThanOrEqual(11);
		expect(state.most).toBe(1);
		await vi.advanceTimersByTimeAsync(15_000);
		expect(shown(feed)).toBe(state.version);
		release();
	});

	it("leaves no read behind when its last holder goes, at any point of the wait", async () => {
		for (const [delay, wait] of [
			[0, 1500],
			[5000, 1500],
			[5000, 3000],
		] as const) {
			resetSessionListFeeds();
			const { state, changes } = churning(delay);
			const feed = sessionListFeed("global", "dev-gone");
			const release = feed.retain();
			await vi.advanceTimersByTimeAsync(0);
			await changes(wait / 300, 300, "dev-gone");
			const reads = state.reads;
			release();
			await vi.advanceTimersByTimeAsync(60_000);
			expect(state.reads).toBe(reads);
			vi.useRealTimers();
		}
	});
});

describe("the snapshot a list keeps", () => {
	const SESSIONS_KEY = "omp.snap.1.sessions.local.";

	/** A window whose main answers each read with a fresh copy of `state.rows` (new objects, as IPC gives them). */
	function window_(rows: SessionInfo[]) {
		vi.useFakeTimers();
		const storage = new Memory();
		Object.defineProperty(globalThis, "localStorage", { configurable: true, value: storage });
		const writes: string[] = [];
		const setItem = storage.setItem.bind(storage);
		storage.setItem = (key: string, value: string) => {
			if (key.startsWith(SESSIONS_KEY)) writes.push(key.slice(SESSIONS_KEY.length));
			setItem(key, value);
		};
		const listeners: Array<(change: IpcSessionsChanged) => void> = [];
		const state = { rows, version: 1 };
		const copy = () => state.rows.map(row => ({ ...row }));
		vi.stubGlobal("window", {
			setTimeout,
			clearTimeout,
			omp: {
				sessions: {
					list: async () => copy(),
					listShared: async () => ({ version: `e.${state.version}`, sessions: copy() }),
					delete: async () => {},
				},
				events: {
					onSessionsChanged: (listener: (change: IpcSessionsChanged) => void) => {
						listeners.push(listener);
						return () => {};
					},
				},
			},
		});
		const push = async (change: IpcSessionsChanged) => {
			for (const listener of listeners) listener(change);
			await vi.advanceTimersByTimeAsync(0);
		};
		return { storage, writes, state, push };
	}
	afterEach(() => vi.useRealTimers());

	it("schedules no write for answers and changes whose rows it already holds, and writes rows that changed", async () => {
		const { writes, state, push } = window_([row("/a"), row("/b")]);
		const feed = sessionListFeed("global");
		const release = feed.retain();
		try {
			await vi.advanceTimersByTimeAsync(2000);
			expect(writes).toEqual(["global"]);
			// Read again and again with the same rows, and a pushed change that moves none: nothing is scheduled.
			for (let i = 0; i < 5; i++) {
				feed.refresh();
				await vi.advanceTimersByTimeAsync(0);
				expect(vi.getTimerCount()).toBe(0);
			}
			await push({ list: { base: "e.1", version: "e.2", set: [row("/a")], remove: [] } });
			expect(vi.getTimerCount()).toBe(0);
			await vi.advanceTimersByTimeAsync(10_000);
			expect(writes).toEqual(["global"]);

			// A row that changed is written, once its answers rest.
			state.version = 3;
			state.rows = [row("/a", "Renamed"), row("/b")];
			feed.refresh();
			await vi.advanceTimersByTimeAsync(500);
			// An answer that moves nothing meanwhile does not put the pending write off.
			feed.refresh();
			await vi.advanceTimersByTimeAsync(1100);
			expect(writes).toEqual(["global", "global"]);
			expect(
				snapshots()
					.read<SessionInfo[]>("sessions", "local", "global")
					?.value.map(s => s.title),
			).toEqual(["Renamed", "/b"]);
			feed.refresh();
			await vi.advanceTimersByTimeAsync(10_000);
			expect(writes).toEqual(["global", "global"]);
		} finally {
			release();
		}
	});

	it("writes a last-known list once after its first read, then only when it changes or was written over", async () => {
		const { storage, writes } = window_([row("/a"), row("/b")]);
		snapshots().write("sessions", "local", "local", [row("/a"), row("/b")]);
		writes.length = 0;
		const feed = sessionListFeed("local");
		const release = feed.retain();
		try {
			// The seed is last run's write: the first read writes it again (its time), then nothing.
			await vi.advanceTimersByTimeAsync(2000);
			expect(writes).toEqual(["local"]);
			feed.refresh();
			await vi.advanceTimersByTimeAsync(2000);
			expect(writes).toEqual(["local"]);
			// Another window wrote the same key: the next answer puts this list's rows back.
			storage.setItem(
				`${SESSIONS_KEY}local`,
				JSON.stringify({ v: 1, at: Date.now() + 1, d: [row("/a"), row("/b"), row("/c")] }),
			);
			writes.length = 0;
			feed.refresh();
			await vi.advanceTimersByTimeAsync(2000);
			expect(writes).toEqual(["local"]);
			expect(
				snapshots()
					.read<SessionInfo[]>("sessions", "local", "local")
					?.value.map(s => s.path),
			).toEqual(["/a", "/b"]);
		} finally {
			release();
		}
	});

	it("still drops a session deleted elsewhere from the local list's copy, checking only when either side moved", async () => {
		const { storage, state } = window_([row("/a"), row("/b")]);
		snapshots().write("sessions", "local", "local", [row("/gone"), row("/b")]);
		const reads = vi.spyOn(snapshots(), "read");
		const localReads = () => reads.mock.calls.filter(([, , key]) => key === "local").length;
		const local = () =>
			snapshots()
				.read<SessionInfo[]>("sessions", "local", "local")
				?.value.map(s => s.path);
		const feed = sessionListFeed("global");
		const release = feed.retain();
		try {
			await vi.advanceTimersByTimeAsync(2000);
			expect(local()).toEqual(["/b"]);
			const checked = localReads();
			// The same rows against the same copy: not parsed again.
			for (let i = 0; i < 3; i++) {
				feed.refresh();
				await vi.advanceTimersByTimeAsync(0);
			}
			expect(localReads()).toBe(checked);

			// The copy moved (another window, the local list's own read): checked again, and pruned.
			storage.setItem(
				`${SESSIONS_KEY}local`,
				JSON.stringify({ v: 1, at: Date.now(), d: [row("/a"), row("/b"), row("/gone-too")] }),
			);
			feed.refresh();
			await vi.advanceTimersByTimeAsync(0);
			expect(local()).toEqual(["/a", "/b"]);

			// The rows moved: /a was deleted on another device, and the unchanged copy loses it too.
			state.version = 2;
			state.rows = [row("/b")];
			feed.refresh();
			await vi.advanceTimersByTimeAsync(0);
			expect(local()).toEqual(["/b"]);
		} finally {
			release();
		}
	});
});
