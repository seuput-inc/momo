/**
 * A move the core takes longer over than a core request's timeout (a slow network volume, thousands of items): main
 * never caches its own wait running out as the move's answer. `moveResult` says "still running" until the core's real
 * answer comes, then hands back that answer, identities and all, so Undo works (B3 of the F02 delta review).
 *
 * The move itself is the real core's; only its start is held back, while a timer stands in for process.ts's own
 * (`REQUEST_TIMEOUT_MS`, or none for `timeoutMs: Infinity`) the way it fails a call: the late answer is dropped.
 */
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, afterEach, expect, it, vi } from "vitest";
import type { CoreCallOptions } from "./core/process";
import { mutateWorkspace, statWorkspacePath } from "./workspace-fs";

/** process.ts's `REQUEST_TIMEOUT_MS`. */
const CORE_REQUEST_TIMEOUT_MS = 30_000;

const slow = vi.hoisted(() => ({ release: null as PromiseWithResolvers<void> | null }));

vi.mock("./core/process", async importOriginal => {
	const real = await importOriginal<typeof import("./core/process")>();
	const call = (method: string, params: unknown, options: CoreCallOptions = {}) => {
		const gate = slow.release;
		if (method !== "fs.mutate" || !gate) return real.core().call(method, params, options);
		slow.release = null;
		// The core starts moving only once the gate opens, and then finishes whatever main's wait did.
		const moved = gate.promise.then(() => real.core().call(method, params, options));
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

it("says a move past the core's request timeout is still running, then hands back its real answer (B3)", async () => {
	mkdirSync(join(root, "dest"));
	writeFileSync(join(root, "a.txt"), "A");
	// The core runs before the clock is faked.
	expect(await statWorkspacePath(root, "a.txt")).toMatchObject({ ok: true });
	vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
	const opId = "op-delta-b3-slow";
	const release = Promise.withResolvers<void>();
	slow.release = release;
	const answer = mutateWorkspace(root, { op: "move", opId, items: [{ path: "a.txt", parent: "dest" }] }, trash);
	await vi.advanceTimersByTimeAsync(CORE_REQUEST_TIMEOUT_MS * 2);
	expect(await answer).toMatchObject({ ok: false, code: "operation_pending", uncertain: true });
	expect(await mutateWorkspace(root, { op: "moveResult", opId }, trash)).toMatchObject({
		ok: false,
		code: "operation_pending",
	});
	expect(readFileSync(join(root, "a.txt"), "utf8")).toBe("A");

	// The core gets to it and finishes.
	release.resolve();
	let moved = await mutateWorkspace(root, { op: "moveResult", opId }, trash);
	await vi.waitFor(async () => {
		moved = await mutateWorkspace(root, { op: "moveResult", opId }, trash);
		expect(moved.code).not.toBe("operation_pending");
	});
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
