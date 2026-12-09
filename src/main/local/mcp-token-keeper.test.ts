import { afterEach, describe, expect, it, vi } from "vitest";
import { heldMcpFolders, keepMcpSignInsFresh } from "./mcp-token-keeper";

afterEach(() => {
	vi.useRealTimers();
});

describe("keepMcpSignInsFresh (#186)", () => {
	it("refreshes a folder's sign-ins at once and then on a timer, once per folder, until its last tab lets go", async () => {
		vi.useFakeTimers();
		const refresh = vi.fn(async (_cwd: string) => ({ refreshed: [] }));
		const first = keepMcpSignInsFresh("/repo", refresh, 1_000);
		const second = keepMcpSignInsFresh("/repo", refresh, 1_000);
		const other = keepMcpSignInsFresh("/other", refresh, 1_000);
		expect(refresh.mock.calls.map(([cwd]) => cwd)).toEqual(["/repo", "/other"]);
		expect(heldMcpFolders().sort()).toEqual(["/other", "/repo"]);

		await vi.advanceTimersByTimeAsync(1_000);
		expect(refresh).toHaveBeenCalledTimes(4);

		first();
		first();
		await vi.advanceTimersByTimeAsync(1_000);
		expect(refresh).toHaveBeenCalledTimes(6);

		second();
		other();
		expect(heldMcpFolders()).toEqual([]);
		await vi.advanceTimersByTimeAsync(5_000);
		expect(refresh).toHaveBeenCalledTimes(6);
	});

	it("never lets a failed refresh escape (omp missing, the helper down)", async () => {
		vi.useFakeTimers();
		const refresh = vi.fn(async () => {
			throw new Error("omp_unavailable");
		});
		const release = keepMcpSignInsFresh("/repo", refresh, 1_000);
		await vi.advanceTimersByTimeAsync(2_000);
		expect(refresh).toHaveBeenCalledTimes(3);
		release();
	});
});
