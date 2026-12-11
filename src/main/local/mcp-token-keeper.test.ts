import { mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { setOmpAccountCheck } from "../omp-runtime";
import { configureStockHelper, stopStockHelper } from "../stock-helper";
import { keepMcpSignInsFresh } from "./mcp-token-keeper";

let dir: string;
let launcher: string;
const releases: (() => void)[] = [];
function hold(cwd: string, everyMs: number) {
	const release = keepMcpSignInsFresh(cwd, everyMs);
	releases.push(release);
	return release;
}

async function rows() {
	const log = await readFile(join(dir, "passes.jsonl"), "utf8").catch(() => "");
	return log
		.trim()
		.split("\n")
		.filter(Boolean)
		.map(line => JSON.parse(line) as { cwd: string; pid: number; method: string });
}
beforeEach(async () => {
	dir = await mkdtemp(join(tmpdir(), "momo-mcp-hold-"));
	launcher = join(dir, "bin", "omp");
	await mkdir(join(dir, "bin"));
	await mkdir(join(dir, "stock-helper"));
	await writeFile(join(dir, "package.json"), JSON.stringify({ name: "@oh-my-pi/pi-coding-agent" }));
	await writeFile(
		join(dir, "stock-helper", "host.ts"),
		`
const { appendFileSync } = require("node:fs");
require("node:readline").createInterface({input: process.stdin}).on("line", line => {
    const { id, method, params } = JSON.parse(line);
    appendFileSync(${JSON.stringify(join(dir, "passes.jsonl"))}, JSON.stringify({pid: process.pid, method, ...params}) + "\\n");
    console.log(JSON.stringify({id, error: "sign-in expired"}));
});
`,
	);
	vi.stubEnv("MOMO_OMP", launcher);
	setOmpAccountCheck(() => false);
	configureStockHelper(dir);
});
afterEach(async () => {
	for (const release of releases.splice(0)) release();
	await stopStockHelper();
	configureStockHelper(resolve("resources/gui-bridge"));
	setOmpAccountCheck(() => true);
	vi.unstubAllEnvs();
	await rm(dir, { recursive: true, force: true });
});

describe("keepMcpSignInsFresh (#186)", () => {
	it("refreshes immediately, shares a folder clock and stops after the last release", async () => {
		await writeFile(launcher, "");
		const first = hold("/repo", 400);
		const count = async (cwd: string) => (await rows()).filter(row => row.cwd === cwd).length;
		await expect.poll(() => count("/repo"), { timeout: 10000 }).toBeGreaterThan(0);
		const before = await count("/repo");
		const second = hold("/repo", 10);
		const other = hold("/other", 80);
		await expect.poll(() => count("/other")).toBeGreaterThanOrEqual(4);
		// The second hold's 10 ms interval would run many extra passes if it owned another clock.
		expect((await count("/repo")) - before).toBeLessThan(await count("/other"));
		first();
		first();
		await expect.poll(() => count("/repo"), { timeout: 3000 }).toBeGreaterThan(before);
		expect(await count("/other")).toBeGreaterThan(1);
		second();
		other();
		// A pass already admitted can finish after release.
		await new Promise(resolve => setTimeout(resolve, 150));
		const settled = await rows();
		await new Promise(resolve => setTimeout(resolve, 500));
		expect(await rows()).toEqual(settled);
	});
	it("retries after a missing installation and refresh failure, and uses the replacement host", async () => {
		hold("/repo", 80);
		await new Promise(resolve => setTimeout(resolve, 200));
		expect(await rows()).toEqual([]);
		await writeFile(launcher, "");
		await expect.poll(async () => (await rows()).length, { timeout: 10000 }).toBeGreaterThanOrEqual(2);
		const oldPid = (await rows())[0].pid;
		await stopStockHelper();
		await expect.poll(async () => (await rows()).some(row => row.pid !== oldPid), { timeout: 10000 }).toBe(true);
		for (const row of await rows()) expect(row).toMatchObject({ method: "mcp.refresh", cwd: "/repo" });
	});
});
