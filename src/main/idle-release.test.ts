import { spawn } from "node:child_process";
import { once } from "node:events";
import { expect, it } from "vitest";
import { canGiveBack, readWatchMemory } from "./idle-release";
import type { MemoryReading } from "./memory-sampler";
import { DIES_WITH_TEST } from "./test-fake-omp";

it("uses OS pressure or the core's reserve, strictly below 15 percent", async () => {
	for (const [availableBytes, pressure, short] of [
		[16, "normal", false],
		[15, "normal", false],
		[14, "normal", true],
		[90, "warn", true],
		[90, "critical", true],
	] as const) {
		const reading: MemoryReading = { totalBytes: 100, availableBytes, pressure };
		const sample = await readWatchMemory(reading);
		expect(sample?.memoryShort).toBe(short);
		expect(sample?.real?.totalBytes).toBeGreaterThan(100);
	}
});

it("gives back quiet processless Direct API and provider CLI lanes immediately", async () => {
	const tab = { tabId: "tab", quiet: true };
	for (const backend of [
		{ kind: "provider_cli", provider: "claude_code" },
		{ kind: "direct_api", provider: "anthropic" },
	] as const) {
		expect(await canGiveBack({ ...tab, backend })).toBe(true);
		expect(await canGiveBack({ ...tab, backend, quiet: false })).toBe(false);
		expect(await canGiveBack({ ...tab, backend, supportsHibernation: false })).toBe(false);
	}
	expect(await canGiveBack(tab)).toBe(false);
	expect(await canGiveBack(undefined)).toBe(false);
});

it("gives back a provider CLI leaf and keeps its parent with a live child", async () => {
	const child = spawn(
		process.execPath,
		["-e", `${DIES_WITH_TEST} process.stdout.write("up"); setInterval(() => {}, 1e9)`],
		{
			stdio: ["ignore", "pipe", "ignore"],
			windowsHide: true,
		},
	);
	try {
		await once(child.stdout, "data");
		const tab = { tabId: "cli", quiet: true, backend: { kind: "provider_cli", provider: "codex" } } as const;
		expect(await canGiveBack({ ...tab, pid: process.pid })).toBe(false);
		expect(await canGiveBack({ ...tab, pid: child.pid })).toBe(true);
	} finally {
		child.kill();
	}
});
