import { mkdtemp, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import { StockHelper } from "../stock-helper";
import { keepMcpSignInsFresh } from "./mcp-token-keeper";

const releases: (() => void)[] = [];
function hold(cwd: string, host: () => string | null, everyMs: number) {
	const release = keepMcpSignInsFresh(cwd, host, everyMs);
	releases.push(release);
	return release;
}
afterEach(() => {
	for (const release of releases.splice(0)) release();
});

describe("keepMcpSignInsFresh (#186)", () => {
	it("refreshes immediately, shares a folder clock and stops after the last release", async () => {
		const first = vi.fn(() => null);
		const second = vi.fn(() => null);
		const other = vi.fn(() => null);
		const release = hold("/repo", first, 200);
		await vi.waitFor(() => expect(first).toHaveBeenCalled(), { timeout: 5000 });
		const releaseSecond = hold("/repo", second, 200);
		const releaseOther = hold("/other", other, 200);
		await vi.waitFor(() => expect(other).toHaveBeenCalled());
		expect(second).not.toHaveBeenCalled();

		release();
		release();
		await vi.waitFor(() => expect(second.mock.calls.length).toBeGreaterThanOrEqual(2));
		expect(other.mock.calls.length).toBeGreaterThan(1);
		releaseSecond();
		releaseOther();
		const counts = [second.mock.calls.length, other.mock.calls.length];
		await new Promise(resolve => setTimeout(resolve, 450));
		expect([second.mock.calls.length, other.mock.calls.length]).toEqual(counts);
	});

	it("retries with the current stock host after a missing omp and a failed refresh", async () => {
		const dir = await mkdtemp(join(tmpdir(), "momo-mcp-hold-"));
		const passes = join(dir, "refresh.jsonl");
		const helper = new StockHelper(dir, {
			launch: async () => ({
				bin: process.execPath,
				args: [
					"-e",
					`
const { appendFileSync } = require("node:fs");
require("node:readline").createInterface({input: process.stdin}).on("line", line => {
	const { id, method, params } = JSON.parse(line);
	appendFileSync(process.env.PASSES, JSON.stringify({method, params}) + "\\n");
	console.log(JSON.stringify({id, error: "sign-in expired"}));
});
`,
				],
				env: { ...process.env, PASSES: passes },
			}),
		});
		const host = vi.fn((): string | null => helper.host).mockReturnValueOnce(null);
		const release = hold("/repo", host, 80);
		try {
			await vi.waitFor(
				async () => {
					const rows = (await readFile(passes, "utf8"))
						.trim()
						.split("\n")
						.map(line => JSON.parse(line));
					expect(rows.length).toBeGreaterThanOrEqual(2);
					for (const row of rows) expect(row).toEqual({ method: "mcp.refresh", params: { cwd: "/repo" } });
				},
				{ timeout: 5000 },
			);
		} finally {
			release();
			await helper.stop();
			await rm(dir, { recursive: true, force: true });
		}
	});
});
