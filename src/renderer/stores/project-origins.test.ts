/**
 * A folder's origin lookup that failed (the computer restarting, a dropped link) is asked again by itself and never
 * reads as "git cannot place it", which would show a worktree as a removed folder.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { ProjectOrigin } from "../../shared/project-origin";
import { RECHECK_MS, RETRY_FAILED_MS, useProjectOrigins } from "./project-origins";

const WORKTREE = "/wt/2026-10-21-c1-tests";
const ORIGIN: ProjectOrigin = {
	project: "app",
	root: "/repo/app",
	worktree: { kind: "autopilot", branch: "autopilot/2026-10-21-c1-tests", slug: "2026-10-21-c1-tests" },
};

const get = vi.fn<(cwds: readonly string[]) => Promise<Record<string, ProjectOrigin | null>>>();

beforeEach(() => {
	vi.useFakeTimers();
	Object.assign(globalThis, { window: { omp: { projectOrigins: { get } } } });
});

afterEach(() => {
	useProjectOrigins.getState().reset();
	get.mockReset();
	vi.useRealTimers();
});

describe("project origins", () => {
	it("asks again by itself after a failed lookup, and never records the folder as unknown meanwhile", async () => {
		get.mockRejectedValueOnce(new Error("remote_offline"));
		get.mockResolvedValueOnce({ [WORKTREE]: ORIGIN });
		useProjectOrigins.getState().request([WORKTREE]);
		await vi.advanceTimersByTimeAsync(0);
		expect(useProjectOrigins.getState().origins[WORKTREE]).toBeUndefined();
		// No render asks again; the retry does.
		await vi.advanceTimersByTimeAsync(RETRY_FAILED_MS);
		expect(get).toHaveBeenCalledTimes(2);
		expect(useProjectOrigins.getState().origins[WORKTREE]).toEqual(ORIGIN);
	});

	it("asks a failed recheck again by itself, and reset calls off both the retry and a recheck still waiting", async () => {
		const store = useProjectOrigins.getState();
		get.mockResolvedValueOnce({ [WORKTREE]: ORIGIN, other: ORIGIN });
		store.request([WORKTREE, "other"]);
		await vi.advanceTimersByTimeAsync(RECHECK_MS);
		get.mockRejectedValueOnce(new Error("offline")).mockResolvedValueOnce({ [WORKTREE]: null, other: ORIGIN });
		store.recheck([WORKTREE, "other"]);
		await vi.advanceTimersByTimeAsync(RETRY_FAILED_MS);
		expect(get).toHaveBeenCalledTimes(3);
		expect(get).toHaveBeenLastCalledWith([WORKTREE, "other"]);
		expect(useProjectOrigins.getState().origins[WORKTREE]).toBeNull();
		// A worktree that is gone is not rechecked; the other one fails again and waits for its retry, and a recheck
		// inside its wait waits for the wait's end.
		await vi.advanceTimersByTimeAsync(RECHECK_MS);
		get.mockRejectedValueOnce(new Error("offline"));
		store.recheck([WORKTREE, "other"]);
		await vi.advanceTimersByTimeAsync(0);
		expect(get).toHaveBeenLastCalledWith(["other"]);
		store.recheck(["other"]);
		store.reset();
		await vi.advanceTimersByTimeAsync(RECHECK_MS * 2);
		expect(get).toHaveBeenCalledTimes(4);
		expect(useProjectOrigins.getState().origins).toEqual({});
	});

	it("ignores an outstanding answer after reset even for the same folder and timestamp", async () => {
		const slow = Promise.withResolvers<Record<string, ProjectOrigin | null>>();
		get.mockReturnValueOnce(slow.promise).mockResolvedValueOnce({ [WORKTREE]: null });
		const store = useProjectOrigins.getState();
		store.request([WORKTREE]);
		store.reset();
		store.request([WORKTREE]);
		slow.resolve({ [WORKTREE]: ORIGIN });
		await vi.advanceTimersByTimeAsync(0);
		expect(useProjectOrigins.getState().origins[WORKTREE]).toBeNull();
	});

	it("keeps what it knew when a later lookup fails", async () => {
		get.mockResolvedValueOnce({ [WORKTREE]: ORIGIN });
		useProjectOrigins.getState().request([WORKTREE]);
		await vi.advanceTimersByTimeAsync(RECHECK_MS);
		get.mockRejectedValueOnce(new Error("remote_offline"));
		useProjectOrigins.getState().recheck([WORKTREE]);
		await vi.advanceTimersByTimeAsync(0);
		expect(get).toHaveBeenCalledTimes(2);
		expect(useProjectOrigins.getState().origins[WORKTREE]).toEqual(ORIGIN);
	});

	it("asks again about known linked worktrees at most once a wait, however often the session list changes", async () => {
		// Seventy worktrees, as on the computer that reported the renderer asking main about all of them every few seconds.
		const worktrees = Array.from({ length: 70 }, (_, index) => `/wt/w${index}`);
		const answer = () =>
			Object.fromEntries(worktrees.map(cwd => [cwd, { ...ORIGIN, worktree: { ...ORIGIN.worktree! } }]));
		get.mockImplementation(async cwds =>
			Object.fromEntries(cwds.map(cwd => [cwd, cwd.startsWith("/wt/") ? answer()[cwd] : null])),
		);
		const store = useProjectOrigins.getState();
		store.request(worktrees);
		await vi.advanceTimersByTimeAsync(0);
		expect(get).toHaveBeenCalledTimes(1);
		// `sessions:changed` lands every 300 ms while agents work: each one rechecks the whole list.
		for (let change = 0; change < 40; change++) {
			store.recheck(worktrees);
			await vi.advanceTimersByTimeAsync(300);
		}
		// 12 s of changes: nothing asked again yet, and a folder never seen is still asked at once.
		expect(get).toHaveBeenCalledTimes(1);
		store.request(["/repo/new"]);
		expect(get).toHaveBeenCalledTimes(2);
		expect(get).toHaveBeenLastCalledWith(["/repo/new"]);
		// The changes inside the wait are not lost: one ask about all of them once it ends, then quiet again.
		await vi.advanceTimersByTimeAsync(RECHECK_MS);
		expect(get).toHaveBeenCalledTimes(3);
		expect(get.mock.calls[2]?.[0]).toEqual(worktrees);
		await vi.advanceTimersByTimeAsync(RECHECK_MS * 3);
		expect(get).toHaveBeenCalledTimes(3);
	});

	it("notifies no subscriber when an answer says what is already known", async () => {
		get.mockResolvedValueOnce({ [WORKTREE]: ORIGIN, "/repo/plain": null });
		const store = useProjectOrigins.getState();
		store.request([WORKTREE, "/repo/plain"]);
		await vi.advanceTimersByTimeAsync(RECHECK_MS);
		const before = useProjectOrigins.getState().origins;
		const listener = vi.fn();
		const unsubscribe = useProjectOrigins.subscribe(listener);
		// The same facts in fresh objects (every answer crosses IPC as new JSON).
		get.mockResolvedValueOnce({ [WORKTREE]: structuredClone(ORIGIN) });
		store.recheck([WORKTREE, "/repo/plain"]);
		await vi.advanceTimersByTimeAsync(0);
		expect(get).toHaveBeenCalledTimes(2);
		expect(listener).not.toHaveBeenCalled();
		expect(useProjectOrigins.getState().origins).toBe(before);
		// A real change (the worktree was removed) still lands, once.
		get.mockResolvedValueOnce({ [WORKTREE]: null });
		await vi.advanceTimersByTimeAsync(RECHECK_MS);
		store.recheck([WORKTREE]);
		await vi.advanceTimersByTimeAsync(0);
		expect(listener).toHaveBeenCalledTimes(1);
		expect(useProjectOrigins.getState().origins[WORKTREE]).toBeNull();
		expect(useProjectOrigins.getState().origins["/repo/plain"]).toBeNull();
		unsubscribe();
	});
	it("asks within one wait however far the clock is set back", async () => {
		get.mockImplementation(async cwds =>
			Object.fromEntries(cwds.map(cwd => [cwd, cwd === WORKTREE ? structuredClone(ORIGIN) : null])),
		);
		const store = useProjectOrigins.getState();
		store.request([WORKTREE, "/repo/unknown"]);
		await vi.advanceTimersByTimeAsync(0);
		expect(get).toHaveBeenCalledTimes(1);
		// The system clock goes back an hour (a time zone or NTP correction): time asked about is not an hour away.
		vi.setSystemTime(Date.now() - 3_600_000);
		store.recheck([WORKTREE]);
		await vi.advanceTimersByTimeAsync(RECHECK_MS);
		expect(get).toHaveBeenCalledTimes(2);
		expect(get).toHaveBeenLastCalledWith([WORKTREE]);
		// A folder git could not place is asked again after its own wait, not an hour later.
		store.request(["/repo/unknown"]);
		expect(get).toHaveBeenCalledTimes(3);
		expect(get).toHaveBeenLastCalledWith(["/repo/unknown"]);
	});

	it("moves the waiting ask earlier when a folder whose wait ends sooner joins it", async () => {
		get.mockImplementation(async cwds => Object.fromEntries(cwds.map(cwd => [cwd, structuredClone(ORIGIN)])));
		const store = useProjectOrigins.getState();
		store.request(["/wt/early"]);
		await vi.advanceTimersByTimeAsync(20_000);
		store.request(["/wt/late"]);
		await vi.advanceTimersByTimeAsync(1_000);
		// 21 s: the late one's wait ends at 50 s; at 22 s the early one's, ending at 30 s, joins.
		store.recheck(["/wt/late"]);
		await vi.advanceTimersByTimeAsync(1_000);
		store.recheck(["/wt/early"]);
		await vi.advanceTimersByTimeAsync(8_000);
		expect(get).toHaveBeenCalledTimes(3);
		expect(get).toHaveBeenLastCalledWith(["/wt/early"]);
		await vi.advanceTimersByTimeAsync(20_000);
		expect(get).toHaveBeenCalledTimes(4);
		expect(get).toHaveBeenLastCalledWith(["/wt/late"]);
	});
});
