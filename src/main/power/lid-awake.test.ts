import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import { core, stopCore } from "../core/process";
import { createLidAwake } from "./lid-awake";

describe("desktop lid power", () => {
	afterEach(() => vi.restoreAllMocks());

	it("publishes the latest power source on ready and waits for one restoration receipt at quit", async () => {
		const close = Promise.withResolvers<void>();
		const calls = vi.spyOn(core(), "call").mockImplementation(async method => {
			if (method === "keepAwake.lidClose") await close.promise;
			return { result: null, generation: 1, bin: null };
		});
		const events = vi.spyOn(core(), "on");
		const log = vi.fn();
		const lid = createLidAwake({ userData: "/app", onAc: true, log });
		const ready = events.mock.calls.find(([name]) => name === "ready")?.[1];
		lid.setOnAc(false);
		lid.setOnAc(false);
		ready?.(null, null, 2);
		expect(calls.mock.calls.map(([, params]) => params)).toEqual([
			{ userData: "/app", onAc: true },
			{ userData: "/app", onAc: false },
			{ userData: "/app", onAc: false },
		]);
		const stopped = vi.fn();
		const receipt = lid.dispose();
		expect(lid.dispose()).toBe(receipt);
		void receipt.then(stopped);
		lid.setOnAc(true);
		await Promise.resolve();
		expect(stopped).not.toHaveBeenCalled();
		expect(calls.mock.calls.at(-1)?.[0]).toBe("keepAwake.lidClose");
		close.resolve();
		await receipt;
		expect(stopped).toHaveBeenCalledOnce();
	});

	it.runIf(process.platform === "darwin" || process.platform === "win32")(
		"the core accepts the power source and completes quit with an idle, isolated profile",
		async () => {
			const userData = mkdtempSync(join(tmpdir(), "momo-lid-"));
			const log = vi.fn();
			try {
				const lid = createLidAwake({ userData, onAc: false, log });
				await lid.dispose();
				expect(log.mock.calls.filter(([message]) => message === "failed")).toEqual([]);
			} finally {
				await stopCore();
				rmSync(userData, { recursive: true, force: true });
			}
		},
	);
});
