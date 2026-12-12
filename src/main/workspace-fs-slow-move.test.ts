/** The core keeps the receipt even while the first caller is still waiting. The paused-clock
 * test in fs/move_journal.rs covers the 20 s pending reply during an unfinished disk operation. */
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, afterEach, expect, it, vi } from "vitest";
import type { CoreCallOptions } from "./core/process";
import { mutateWorkspace, statWorkspacePath } from "./workspace-fs";

/** process.ts's `REQUEST_TIMEOUT_MS`. */
const CORE_REQUEST_TIMEOUT_MS = 30_000;

const slow = vi.hoisted(() => ({
	release: null as PromiseWithResolvers<void> | null,
	landed: null as PromiseWithResolvers<void> | null,
}));

vi.mock("./core/process", async importOriginal => {
	const real = await importOriginal<typeof import("./core/process")>();
	const call = (method: string, params: unknown, options: CoreCallOptions = {}) => {
		const gate = slow.release;
		if (method !== "fs.mutate" || !gate) return real.core().call(method, params, options);
		slow.release = null;
		// Delay the first reply on its way back to main.
		const moved = real
			.core()
			.call(method, params, options)
			.then(async answer => {
				slow.landed?.resolve();
				await gate.promise;
				return answer;
			});
		const timeoutMs = options.timeoutMs ?? CORE_REQUEST_TIMEOUT_MS;
		if (!Number.isFinite(timeoutMs)) return moved;
		return new Promise((resolve, reject) => {
			const timer = setTimeout(
				() => reject(new real.CoreError("timeout", `momo-core did not answer ${method} in time`)),
				timeoutMs,
			);
			moved.then(
				answer => {
					clearTimeout(timer);
					resolve(answer);
				},
				error => {
					clearTimeout(timer);
					reject(error);
				},
			);
		});
	};
	return { ...real, core: () => ({ call }) };
});

const root = mkdtempSync(join(tmpdir(), "workspace-fs-slow-move-"));
const trash = async () => {};

afterEach(() => {
	vi.useRealTimers();
});

afterAll(async () => {
	rmSync(root, { recursive: true, force: true });
	const { core } = await vi.importActual<typeof import("./core/process")>("./core/process");
	await core().stop();
});

it("keeps a slow move's receipt and the identities Undo needs past the core request timeout", async () => {
	mkdirSync(join(root, "dest"));
	writeFileSync(join(root, "a.txt"), "A");
	// The core runs before the clock is faked.
	expect(await statWorkspacePath(root, "a.txt")).toMatchObject({ ok: true });
	vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
	const opId = "op-delta-b3-slow";
	const release = Promise.withResolvers<void>();
	slow.release = release;
	slow.landed = Promise.withResolvers<void>();
	const answer = mutateWorkspace(root, { op: "move", opId, items: [{ path: "a.txt", parent: "dest" }] }, trash);
	await slow.landed.promise;
	await vi.advanceTimersByTimeAsync(CORE_REQUEST_TIMEOUT_MS * 2);
	const moved = await mutateWorkspace(root, { op: "moveResult", opId }, trash);
	release.resolve();
	expect(await answer).toEqual(moved);
	expect(moved).toMatchObject({
		ok: true,
		moves: [{ path: "a.txt", to: "dest/a.txt", id: expect.any(String), parentId: expect.any(String) }],
	});
	expect(readFileSync(join(root, "dest", "a.txt"), "utf8")).toBe("A");

	// Its identities undo it.
	const entry = moved.moves?.[0];
	expect(
		await mutateWorkspace(
			root,
			{ op: "move", items: [{ path: "dest/a.txt", parent: "", id: entry?.id, parentId: entry?.parentId }] },
			trash,
		),
	).toMatchObject({ ok: true, moves: [{ path: "dest/a.txt", to: "a.txt" }] });
	expect(existsSync(join(root, "dest", "a.txt"))).toBe(false);
});
