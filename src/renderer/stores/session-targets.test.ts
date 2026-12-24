/**
 * Rows ask the computer that runs each session what it works in: once per journal stamp (a tab's unstamped ask never
 * re-asks a row the list already asked about), the picture once per repository, and a failed call keeps the row on
 * its fallback until a later ask after the retry wait.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
	SESSION_TARGET_BATCH,
	type SessionArtworks,
	type SessionTargetQuery,
	type SessionTargets,
} from "../../shared/session-target";
import { resolveRowTarget } from "../components/layout/sidebar/session-row-target";
import { lastRead, resetLastReadForTest } from "../lib/last-read";
import {
	ARTWORKS_KEPT,
	FOCUS_REFRESH_MS,
	requestSessionTargets,
	resetSessionTargetsForTest,
	TARGETS_KEPT,
	TARGETS_RETRY_MS,
	targetKey,
	targetSizesForTest,
	useSessionTargets,
} from "./session-targets";

const targets = vi.fn<(sessions: SessionTargetQuery[], device?: string) => Promise<SessionTargets>>();
const artwork = vi.fn<(roots: string[], device?: string) => Promise<SessionArtworks>>();
const PNG = "data:image/png;base64,AAAA";
const FALLBACK = { name: "app", artwork: null, head: null };

beforeEach(() => {
	vi.useFakeTimers();
	Object.assign(globalThis, { window: Object.assign(new EventTarget(), { omp: { sessions: { targets, artwork } } }) });
});

afterEach(() => {
	resetSessionTargetsForTest();
	resetLastReadForTest();
	targets.mockReset();
	artwork.mockReset();
	vi.useRealTimers();
});

describe("session targets", () => {
	it("asks once per stamp, looks the picture up once per repository, and a row then reads branch and picture", async () => {
		targets.mockResolvedValue({
			"/s/a.jsonl": {
				path: "/repo/app",
				repository: { root: "/repo/app", name: "app" },
				head: { kind: "branch", name: "main" },
			},
			"/s/b.jsonl": {
				path: "/wt/x",
				repository: { root: "/repo/app", name: "app" },
				head: { kind: "detached", commit: "0123456789abcdef" },
			},
		});
		artwork.mockResolvedValue({ "/repo/app": { src: PNG, source: "owner" } });
		const rows = [
			{ sessionPath: "/s/a.jsonl", cwd: "/repo/app", stamp: "1" },
			{ sessionPath: "/s/b.jsonl", cwd: "/wt/x", stamp: "1" },
		];
		requestSessionTargets("host", rows);
		await vi.advanceTimersByTimeAsync(0);
		// The same rows again, and a tab's unstamped ask for one of them: nothing new to ask.
		requestSessionTargets("host", rows);
		requestSessionTargets("host", [{ sessionPath: "/s/a.jsonl", cwd: "/repo/app" }]);
		await vi.advanceTimersByTimeAsync(0);
		expect(targets).toHaveBeenCalledTimes(1);
		expect(targets.mock.calls[0]?.[1]).toBe("host");
		expect(artwork).toHaveBeenCalledTimes(1);
		expect(artwork.mock.calls[0]).toEqual([["/repo/app"], "host"]);

		const state = useSessionTargets.getState();
		expect(resolveRowTarget(state, "host", "/s/a.jsonl", FALLBACK)).toEqual({
			name: "app",
			artwork: PNG,
			head: { kind: "branch", name: "main" },
			root: "/repo/app",
		});
		expect(resolveRowTarget(state, "host", "/s/b.jsonl", FALLBACK).head).toEqual({
			kind: "detached",
			commit: "0123456789abcdef",
		});
		// Another computer's session at the same path is not this one's.
		expect(resolveRowTarget(state, undefined, "/s/a.jsonl", FALLBACK)).toBe(FALLBACK);

		// A newer journal stamp asks again.
		requestSessionTargets("host", [{ ...rows[0], stamp: "2" }]);
		await vi.advanceTimersByTimeAsync(0);
		expect(targets).toHaveBeenCalledTimes(2);
	});

	it("refreshes only mounted views, sharing overlapping rows and removing the final focus listener", async () => {
		const removed = vi.spyOn(window, "removeEventListener");
		targets.mockResolvedValue({});
		const a = { sessionPath: "a", cwd: "/a" };
		const b = { sessionPath: "b", cwd: "/b" };
		const sidebar = requestSessionTargets("host", [{ ...a, stamp: "1" }, b]);
		const board = requestSessionTargets("host", [a]);
		const local = requestSessionTargets(undefined, [a]);
		targets.mockClear();
		await vi.advanceTimersByTimeAsync(FOCUS_REFRESH_MS);
		window.dispatchEvent(new Event("focus"));
		expect(targets.mock.calls).toEqual([
			[[a, b], "host"],
			[[a], undefined],
		]);
		sidebar();
		local();
		targets.mockClear();
		await vi.advanceTimersByTimeAsync(FOCUS_REFRESH_MS);
		window.dispatchEvent(new Event("focus"));
		expect(targets.mock.calls).toEqual([[[a], "host"]]);
		board();
		await vi.advanceTimersByTimeAsync(FOCUS_REFRESH_MS);
		window.dispatchEvent(new Event("focus"));
		expect(targets).toHaveBeenCalledTimes(1);
		expect(removed).toHaveBeenCalledWith("focus", expect.any(Function));
		await vi.advanceTimersByTimeAsync(0);
	});

	it("ignores stale replies and failures even when a focus refresh asks for the same stamp", async () => {
		const first = Promise.withResolvers<SessionTargets>();
		const second = Promise.withResolvers<SessionTargets>();
		const row = { sessionPath: "s", cwd: "/repo", stamp: "1" };
		const target = { path: "/repo", repository: null, head: null };
		targets.mockReturnValueOnce(first.promise).mockReturnValueOnce(second.promise).mockResolvedValue({ s: target });
		requestSessionTargets("host", [row]);
		await vi.advanceTimersByTimeAsync(FOCUS_REFRESH_MS);
		window.dispatchEvent(new Event("focus"));
		await vi.advanceTimersByTimeAsync(FOCUS_REFRESH_MS);
		window.dispatchEvent(new Event("focus"));
		await vi.advanceTimersByTimeAsync(0);
		first.resolve({ s: null });
		second.reject(new Error("offline"));
		await vi.advanceTimersByTimeAsync(TARGETS_RETRY_MS + 1);
		requestSessionTargets("host", [row]);
		expect(targets).toHaveBeenCalledTimes(3);
		expect(useSessionTargets.getState().targets[targetKey("host", "s")]).toEqual(target);
	});

	it("does not replace inline artwork with an earlier picture lookup", async () => {
		const slow = Promise.withResolvers<SessionArtworks>();
		const row = { sessionPath: "s", cwd: "/repo" };
		const target = { path: "/repo", repository: { root: "/repo", name: "repo" }, head: null };
		const picture = { src: PNG, source: "repository" } as const;
		artwork.mockReturnValueOnce(slow.promise);
		targets.mockResolvedValueOnce({ s: target }).mockResolvedValueOnce({ s: { ...target, artwork: picture } });
		requestSessionTargets(undefined, [row]);
		await vi.advanceTimersByTimeAsync(FOCUS_REFRESH_MS);
		window.dispatchEvent(new Event("focus"));
		await vi.advanceTimersByTimeAsync(0);
		slow.resolve({ "/repo": null });
		await vi.advanceTimersByTimeAsync(0);
		expect(artwork).toHaveBeenCalledTimes(1);
		expect(useSessionTargets.getState().artworks[targetKey(undefined, "/repo")]).toEqual(picture);
	});

	it("keeps a row on its fallback when the computer cannot answer, and asks again only after the wait", async () => {
		targets.mockRejectedValueOnce(Object.assign(new Error("unsupported"), { code: "unsupported" }));
		const row = { sessionPath: "/s/a.jsonl", cwd: "/repo/app", stamp: "1" };
		requestSessionTargets(undefined, [row]);
		await vi.advanceTimersByTimeAsync(0);
		expect(useSessionTargets.getState().targets[targetKey(undefined, row.sessionPath)]).toBeUndefined();
		requestSessionTargets(undefined, [row]);
		expect(targets).toHaveBeenCalledTimes(1);
		await vi.advanceTimersByTimeAsync(TARGETS_RETRY_MS);
		targets.mockResolvedValueOnce({ [row.sessionPath]: null });
		requestSessionTargets(undefined, [row]);
		await vi.advanceTimersByTimeAsync(0);
		expect(targets).toHaveBeenCalledTimes(2);
		// A folder that is gone keeps its letter mark and shows no branch.
		expect(
			resolveRowTarget(useSessionTargets.getState(), undefined, row.sessionPath, {
				name: "app",
				artwork: null,
				head: { kind: "branch", name: "stale" },
			}),
		).toEqual({ name: "app", artwork: null, head: null });
	});
	it("asks again on focus only about rows not asked about for a while, however often the window comes back", async () => {
		targets.mockResolvedValue({});
		const rows = Array.from({ length: 30 }, (_, index) => ({
			sessionPath: `/s/${index}.jsonl`,
			cwd: `/wt/${index}`,
		}));
		const release = requestSessionTargets(undefined, rows);
		await vi.advanceTimersByTimeAsync(0);
		expect(targets).toHaveBeenCalledTimes(2);
		// Switching windows back and forth: each focus inside the wait asks nothing.
		for (let flip = 0; flip < 10; flip++) {
			window.dispatchEvent(new Event("focus"));
			await vi.advanceTimersByTimeAsync(1_000);
		}
		expect(targets).toHaveBeenCalledTimes(2);
		// Past the wait the next focus asks about every row once (a branch switched in a terminal), then waits again.
		await vi.advanceTimersByTimeAsync(FOCUS_REFRESH_MS);
		window.dispatchEvent(new Event("focus"));
		window.dispatchEvent(new Event("focus"));
		await vi.advanceTimersByTimeAsync(0);
		expect(targets).toHaveBeenCalledTimes(4);
		expect(targets.mock.calls.slice(2).flatMap(([asked]) => asked)).toEqual(rows);
		// A row whose journal moved is asked at once, focus or not.
		requestSessionTargets(undefined, [{ ...rows[0], stamp: "2" }])();
		expect(targets).toHaveBeenCalledTimes(5);
		release();
	});

	it("notifies no subscriber and writes no snapshot when an answer says what is already known", async () => {
		const answer: SessionTargets = {
			"/s/a.jsonl": {
				path: "/repo/app",
				repository: { root: "/repo/app", name: "app" },
				head: { kind: "branch", name: "main" },
			},
		};
		targets.mockImplementation(async () => structuredClone(answer));
		artwork.mockImplementation(async () => ({ "/repo/app": { src: PNG, source: "owner" } }));
		const release = requestSessionTargets(undefined, [{ sessionPath: "/s/a.jsonl", cwd: "/repo/app" }]);
		await vi.advanceTimersByTimeAsync(0);
		const before = useSessionTargets.getState();
		expect(before.artworks[targetKey(undefined, "/repo/app")]).toEqual({ src: PNG, source: "owner" });
		const listener = vi.fn();
		const unsubscribe = useSessionTargets.subscribe(listener);
		const saved = lastRead(undefined, "session-targets");
		expect(saved).toBeDefined();
		await vi.advanceTimersByTimeAsync(FOCUS_REFRESH_MS);
		window.dispatchEvent(new Event("focus"));
		await vi.advanceTimersByTimeAsync(0);
		expect(targets).toHaveBeenCalledTimes(2);
		expect(listener).not.toHaveBeenCalled();
		expect(lastRead(undefined, "session-targets")).toBe(saved);
		expect(useSessionTargets.getState()).toBe(before);
		// The branch switched: that answer lands, once.
		answer["/s/a.jsonl"] = { ...answer["/s/a.jsonl"]!, head: { kind: "branch", name: "feature" } };
		await vi.advanceTimersByTimeAsync(FOCUS_REFRESH_MS);
		window.dispatchEvent(new Event("focus"));
		await vi.advanceTimersByTimeAsync(0);
		expect(listener).toHaveBeenCalledTimes(1);
		expect(useSessionTargets.getState().artworks).toBe(before.artworks);
		unsubscribe();
		release();
	});

	it("keeps each of its maps bounded over sessions and repositories that come and go, and never what is shown", async () => {
		const repo = (path: string) => path.replace("/s/", "/repo/").replace(".jsonl", "");
		targets.mockImplementation(async rows =>
			Object.fromEntries(
				rows.map(({ sessionPath }) => [
					sessionPath,
					{ path: "/w", repository: { root: repo(sessionPath), name: "r" }, head: null },
				]),
			),
		);
		artwork.mockImplementation(async roots =>
			Object.fromEntries(roots.map(root => [root, { src: PNG, source: "owner" as const }])),
		);
		const row = (name: string) => ({ sessionPath: `/s/${name}.jsonl`, cwd: "/w", stamp: "1" });
		const first = row("first");
		requestSessionTargets("host", [row("shown")]);
		requestSessionTargets("host", [first])();
		await vi.advanceTimersByTimeAsync(0);
		for (let turn = 0; turn < 60; turn++) {
			requestSessionTargets(
				"host",
				Array.from({ length: 48 }, (_, i) => row(`${turn}-${i}`)),
			)();
			await vi.advanceTimersByTimeAsync(0);
		}
		// Asks that fail leave no row or picture behind them, only the ask.
		targets.mockRejectedValue(new Error("offline"));
		for (let turn = 0; turn < 60; turn++) {
			requestSessionTargets(
				"host",
				Array.from({ length: 48 }, (_, i) => row(`lost-${turn}-${i}`)),
			)();
			await vi.advanceTimersByTimeAsync(0);
		}
		const sizes = targetSizesForTest();
		expect(sizes.targets).toBeLessThanOrEqual(TARGETS_KEPT);
		expect(sizes.asked).toBeLessThanOrEqual(TARGETS_KEPT);
		expect(sizes.artworks).toBeLessThanOrEqual(ARTWORKS_KEPT);
		expect(sizes.askedArtwork).toBeLessThanOrEqual(ARTWORKS_KEPT);
		const shown = useSessionTargets.getState();
		expect(shown.targets[targetKey("host", "/s/shown.jsonl")]).toBeTruthy();
		expect(shown.artworks[targetKey("host", "/repo/shown")]).toBeTruthy();

		// A view that comes back to a row let go of finds its picture again.
		targets.mockResolvedValue({
			[first.sessionPath]: { path: "/w", repository: { root: "/repo/first", name: "r" }, head: null },
		});
		expect(shown.artworks[targetKey("host", "/repo/first")]).toBeUndefined();
		requestSessionTargets("host", [first]);
		await vi.advanceTimersByTimeAsync(0);
		expect(useSessionTargets.getState().artworks[targetKey("host", "/repo/first")]).toBeTruthy();
	});

	describe("a view of more rows than are kept", () => {
		const COUNT = TARGETS_KEPT + 400;
		const rows = Array.from({ length: COUNT }, (_, i) => ({ sessionPath: `/s/${i}.jsonl`, cwd: "/w", stamp: "1" }));
		const within = () => {
			const sizes = targetSizesForTest();
			expect(Math.max(sizes.targets, sizes.asked)).toBeLessThanOrEqual(TARGETS_KEPT);
			expect(Math.max(sizes.artworks, sizes.askedArtwork)).toBeLessThanOrEqual(ARTWORKS_KEPT);
		};
		beforeEach(() => {
			targets.mockImplementation(async asked =>
				Object.fromEntries(
					asked.map(({ sessionPath }) => [
						sessionPath,
						{ path: "/w", repository: { root: `/repo${sessionPath}`, name: "r" }, head: null },
					]),
				),
			);
			artwork.mockImplementation(async roots =>
				Object.fromEntries(roots.map(root => [root, { src: PNG, source: "owner" as const }])),
			);
		});

		it("lets go of the rest as soon as it leaves, with no other view asking", async () => {
			const release = requestSessionTargets("host", rows);
			await vi.advanceTimersByTimeAsync(0);
			expect(targetSizesForTest()).toEqual({ targets: COUNT, asked: COUNT, artworks: COUNT, askedArtwork: COUNT });
			release();
			await Promise.resolve();
			within();
		});

		it("keeps every row through a change of its rows, and asks about the new one alone", async () => {
			const release = requestSessionTargets("host", rows);
			await vi.advanceTimersByTimeAsync(0);
			targets.mockClear();
			release();
			requestSessionTargets("host", [...rows, { sessionPath: "/s/new.jsonl", cwd: "/w", stamp: "1" }]);
			await vi.advanceTimersByTimeAsync(0);
			expect(targets.mock.calls.flatMap(([asked]) => asked.map(row => row.sessionPath))).toEqual(["/s/new.jsonl"]);
			expect(targetSizesForTest().targets).toBe(COUNT + 1);
		});

		it.each(["land", "fail"])("stays within the limits when its answers %s after it left", async outcome => {
			// Rows of an earlier view fill the maps up to the limit first.
			requestSessionTargets(
				"host",
				Array.from({ length: TARGETS_KEPT }, (_, i) => ({ sessionPath: `/s/old-${i}.jsonl`, cwd: "/w" })),
			)();
			await vi.advanceTimersByTimeAsync(0);
			const waiting: (() => void)[] = [];
			const answer = targets.getMockImplementation()!;
			targets.mockImplementation(async (asked, device) => {
				await new Promise<void>(resolve => waiting.push(resolve));
				if (outcome === "fail") throw new Error("offline");
				return answer(asked, device);
			});
			if (outcome === "fail") artwork.mockRejectedValue(new Error("offline"));
			requestSessionTargets("host", rows.slice(0, 480))();
			await vi.advanceTimersByTimeAsync(0);
			for (const land of waiting) {
				land();
				await vi.advanceTimersByTimeAsync(0);
				within();
			}
			expect(waiting).toHaveLength(480 / SESSION_TARGET_BATCH);
			expect(outcome === "fail" || !!useSessionTargets.getState().targets[targetKey("host", "/s/479.jsonl")]).toBe(
				true,
			);
			// What was saved for the next launch is what was kept.
			const saved = lastRead<{ targets: object }>("host", "session-targets");
			expect(Object.keys(saved?.targets ?? {}).length).toBeLessThanOrEqual(TARGETS_KEPT);
		});

		it("stays within the limits when the pictures asked for after it left are never answered", async () => {
			artwork.mockImplementation(() => new Promise(() => {}));
			const answer = targets.getMockImplementation()!;
			targets.mockImplementation(async (asked, device) => {
				await new Promise(resolve => setTimeout(resolve, 10));
				return answer(asked, device);
			});
			// The last answer is the one that goes over: nothing trims after it, the leaving view did before them all.
			requestSessionTargets("host", rows.slice(0, 9 * SESSION_TARGET_BATCH))();
			await vi.advanceTimersByTimeAsync(10);
			expect(artwork.mock.calls.flatMap(([roots]) => roots).length).toBeGreaterThan(ARTWORKS_KEPT);
			within();
		});

		it("asks again for a picture whose ask was let go of before it was answered", async () => {
			let answered = false;
			artwork.mockImplementation(async roots => {
				if (!answered) await new Promise(() => {});
				return Object.fromEntries(roots.map(root => [root, { src: PNG, source: "owner" as const }]));
			});
			requestSessionTargets("host", rows.slice(0, 480))();
			await vi.advanceTimersByTimeAsync(0);
			requestSessionTargets("host", [])();
			await vi.advanceTimersByTimeAsync(0);
			within();
			answered = true;
			requestSessionTargets("host", rows.slice(0, 1));
			await vi.advanceTimersByTimeAsync(0);
			expect(useSessionTargets.getState().artworks[targetKey("host", "/repo/s/0.jsonl")]).toBeTruthy();
		});
	});
});
