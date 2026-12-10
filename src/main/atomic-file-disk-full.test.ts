import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AtomicSaver, writeFileAtomicDeferred, writeFileAtomicSync } from "./atomic-file";
import { type HubInstanceHandler, hub } from "./core/hub";
import { CoreError } from "./core/process";
import { diskFull } from "./disk-full";
import { bindDiskFullNotice } from "./disk-full-notice";

// The core exercises real staging, retry, and cancellation in its disk tests. Script its
// replies here so a full disk can be reported to main without filling the test runner's disk.
describe("an atomic writer waiting for disk space", () => {
	const file = "state.json";
	const other = "other.json";
	const instances = new Map<number, HubInstanceHandler>();
	const heard: string[][] = [];
	let stop: () => void;

	beforeEach(() => {
		heard.length = 0;
		vi.spyOn(hub(), "open").mockImplementation((id, _kind, _opts, handler) => {
			instances.set(id, handler);
		});
		vi.spyOn(hub(), "close").mockImplementation(id => {
			instances.delete(id);
		});
		vi.spyOn(hub(), "call").mockImplementation((id, method) => {
			if (method === "cancel") return;
			if (method === "defer") {
				instances.get(id)?.item({ k: "full" });
				return true;
			}
			throw new CoreError("ENOSPC", "ENOSPC: no space left on device");
		});
		stop = diskFull.onChange(names => heard.push([...names]));
	});

	afterEach(() => {
		stop();
		diskFull.clear(file);
		diskFull.clear(other);
		instances.clear();
		vi.restoreAllMocks();
	});

	it("reports the names once and closes the notice only after the last file is saved", async () => {
		const close = vi.fn();
		const show = vi.fn(() => ({ close }));
		const unbind = bindDiskFullNotice(diskFull, {
			show,
			text: names => ({ title: "Disk is full", body: names.join(",") }),
		});
		try {
			const failure = vi.fn();
			writeFileAtomicDeferred(file, "first", {}, failure);
			writeFileAtomicDeferred(other, "second", {}, failure);
			const [first, second] = [...instances.values()];
			await Promise.resolve();
			expect(show).toHaveBeenCalledExactlyOnceWith({ title: "Disk is full", body: "state.json,other.json" });
			first?.item({ k: "full" });
			await Promise.resolve();
			first?.item({ k: "saved" });
			await Promise.resolve();
			expect(close).not.toHaveBeenCalled();

			second?.item({ k: "saved" });
			await Promise.resolve();
			expect(heard).toEqual([[file, other], [other], []]);
			expect(close).toHaveBeenCalledTimes(1);
			expect(failure).not.toHaveBeenCalled();
			expect(instances.size).toBe(0);
		} finally {
			unbind();
		}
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
		await Promise.resolve();
		expect(heard).toEqual([[file]]);
		for (const writer of [...instances.values()]) writer.item({ k: "saved" });
		await Promise.resolve();

		const cancel = writeFileAtomicDeferred(file, "third", {}, failure);
		await Promise.resolve();
		cancel();
		await Promise.resolve();
		expect(heard).toEqual([[file], [], [file], []]);
		expect(instances.size).toBe(0);
		expect(failure).not.toHaveBeenCalled();
	});

	it("clears the pending notice and delivers a terminal retry error to the writer", async () => {
		const failure = vi.fn();
		writeFileAtomicDeferred(file, "new", {}, failure);
		await Promise.resolve();
		for (const writer of [...instances.values()])
			writer.item({ k: "failure", code: "EACCES", message: "EACCES: permission denied" });
		await Promise.resolve();
		expect(heard).toEqual([[file], []]);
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
		await Promise.resolve();
		expect(heard).toEqual([[file], []]);
		expect(instances.size).toBe(0);
		expect(failure).not.toHaveBeenCalled();
	});

	it("propagates a blocking write's disk-full error to its caller", () => {
		expect(() => writeFileAtomicSync(file, "new")).toThrow(/ENOSPC/);
		expect(diskFull.names()).toEqual([]);
	});
});
