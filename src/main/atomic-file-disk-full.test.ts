import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AtomicSaver, writeFileAtomicDeferred, writeFileAtomicSync } from "./atomic-file";
import { type HubInstanceHandler, hub } from "./core/hub";
import { CoreError } from "./core/process";

// The core exercises real staging, retry, cancellation and the disk-full list in its disk tests. Script its replies
// here so main's side of a write that waits for space runs without filling the test runner's disk.
describe("an atomic writer waiting for disk space", () => {
	const file = "state.json";
	const instances = new Map<number, HubInstanceHandler>();

	beforeEach(() => {
		vi.spyOn(hub(), "open").mockImplementation((id, _kind, _opts, handler) => {
			instances.set(id, handler);
		});
		vi.spyOn(hub(), "close").mockImplementation(id => {
			instances.delete(id);
		});
		vi.spyOn(hub(), "call").mockImplementation((id, method) => {
			if (method === "cancel") return;
			if (method === "defer") return instances.has(id);
			throw new CoreError("ENOSPC", "ENOSPC: no space left on device");
		});
	});

	afterEach(() => {
		instances.clear();
		vi.restoreAllMocks();
	});

	it("replaces the previous pending write and cancels the last without reporting a failure", async () => {
		const failure = vi.fn();
		const saver = new AtomicSaver(file, {}, failure);
		saver.save("first");
		const [first] = instances.keys();
		saver.save("second");
		expect(instances.size).toBe(1);
		expect(vi.mocked(hub().call)).toHaveBeenCalledWith(first, "cancel");
		expect(vi.mocked(hub().close)).toHaveBeenCalledWith(first);
		expect(vi.mocked(hub().call)).toHaveBeenLastCalledWith(
			expect.any(Number),
			"defer",
			expect.objectContaining({ text: "second" }),
		);
		for (const writer of [...instances.values()]) writer.item({ k: "saved" });
		expect(instances.size).toBe(0);

		const cancel = writeFileAtomicDeferred(file, "third", {}, failure);
		const [third] = instances.keys();
		cancel();
		expect(vi.mocked(hub().call)).toHaveBeenLastCalledWith(third, "cancel");
		expect(instances.size).toBe(0);
		expect(failure).not.toHaveBeenCalled();
	});

	it("delivers a terminal retry error to the writer", () => {
		const failure = vi.fn();
		writeFileAtomicDeferred(file, "new", {}, failure);
		for (const writer of [...instances.values()])
			writer.item({ k: "failure", code: "EACCES", message: "EACCES: permission denied" });
		expect(failure).toHaveBeenCalledExactlyOnceWith(
			expect.objectContaining({ message: expect.stringContaining("EACCES") }),
		);
		expect(instances.size).toBe(0);
	});

	it("resubmits a pending write on the next core and cancels it on that generation", async () => {
		const failure = vi.fn();
		const cancel = writeFileAtomicDeferred(file, "new", {}, failure);
		await Promise.resolve();
		const lost = new CoreError("hub_lost", "core exited");
		const old = [...instances.values()];
		instances.clear();
		for (const writer of old) writer.lost(lost);
		await Promise.resolve();
		expect(vi.mocked(hub().call)).toHaveBeenCalledTimes(2);
		expect(vi.mocked(hub().call)).toHaveBeenLastCalledWith(
			expect.any(Number),
			"defer",
			expect.objectContaining({ text: "new" }),
		);
		cancel();
		expect(instances.size).toBe(0);
		expect(failure).not.toHaveBeenCalled();
	});

	it("propagates a blocking write's disk-full error to its caller", () => {
		expect(() => writeFileAtomicSync(file, "new")).toThrow(/ENOSPC/);
	});
});
