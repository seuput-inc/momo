import { getEventListeners } from "node:events";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { requestImageSnapshots, resolveImageSnapshots } from "../../resources/gui-bridge/modes/a2ui-images";

const messages = [{ createSurface: { components: [{ component: "Image", url: "/worktree/image.png" }] } }];
const pointer = "/0/createSurface/components/0/url";
const imageSnapshots = { [pointer]: `momo-image:${"b".repeat(64)}` };
const refusal = { errors: [{ code: "VALIDATION_FAILED", path: "/messages" }] };

function start(signal?: AbortSignal) {
	let id = "";
	const result = requestImageSnapshots(messages, signal, event => {
		id = event.id;
	});
	return { id, result };
}

describe("momo_ui image requests", () => {
	beforeEach(() => {
		vi.useFakeTimers();
	});
	afterEach(() => {
		vi.useRealTimers();
	});

	it("pairs simultaneous requests by id, accepts each reply once and refuses a missing snapshot", async () => {
		const first = start();
		const second = start();
		expect(resolveImageSnapshots({ id: second.id, imageSnapshots })).toBe(true);
		expect(resolveImageSnapshots({ id: second.id, imageSnapshots })).toBe(false);
		expect(resolveImageSnapshots({ id: first.id })).toBe(true);
		await expect(first.result).resolves.toMatchObject(refusal);
		await expect(second.result).resolves.toEqual({ imageSnapshots });
		expect(vi.getTimerCount()).toBe(0);
	});

	it("refuses empty, incomplete or mismatched maps and replies containing host paths", async () => {
		for (const invalid of [
			{},
			{ [pointer]: "/worktree/image.png" },
			{ "/other": imageSnapshots[pointer] },
			{ ...imageSnapshots, "/other": imageSnapshots[pointer] },
		]) {
			const { id, result } = start();
			expect(resolveImageSnapshots({ id, imageSnapshots: invalid })).toBe(true);
			await expect(result).resolves.toMatchObject(refusal);
		}
		const partial = requestImageSnapshots([...messages, ...messages], undefined, event => {
			resolveImageSnapshots({ id: event.id, imageSnapshots });
		});
		await expect(partial).resolves.toMatchObject(refusal);
	});

	it("times out after 30 seconds and ignores a late host reply", async () => {
		const { signal } = new AbortController();
		const { id, result } = start(signal);
		vi.advanceTimersByTime(30_000);
		await expect(result).resolves.toMatchObject(refusal);
		expect(resolveImageSnapshots({ id, imageSnapshots })).toBe(false);
		expect(getEventListeners(signal, "abort")).toHaveLength(0);
	});

	it("cleans up on Stop and never emits an already stopped request", async () => {
		const controller = new AbortController();
		const { id, result } = start(controller.signal);
		controller.abort();
		await expect(result).rejects.toThrow("Stopped");
		expect(resolveImageSnapshots({ id, imageSnapshots })).toBe(false);
		const emit = vi.fn();
		await expect(requestImageSnapshots(messages, controller.signal, emit)).rejects.toThrow();
		expect(emit).not.toHaveBeenCalled();
		expect(vi.getTimerCount()).toBe(0);
		expect(getEventListeners(controller.signal, "abort")).toHaveLength(0);
	});

	it("refuses a failed send without leaving a timer or a pending request", async () => {
		let id = "";
		const result = requestImageSnapshots(messages, undefined, event => {
			id = event.id;
			throw new Error("disconnected");
		});
		await expect(result).resolves.toMatchObject(refusal);
		expect(resolveImageSnapshots({ id, imageSnapshots })).toBe(false);
		expect(vi.getTimerCount()).toBe(0);
	});
});
