import { mkdtemp, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { expect, it, vi } from "vitest";
import { StockHelper } from "../stock-helper";
import { terminalTestHelper } from "../terminal/test-helper";
import { openLoginPty } from "./pty";

it("keeps independent login cursors and wakes a retired handle's pending read", async () => {
	const cwd = await mkdtemp(join(tmpdir(), "momo-login-pty-"));
	const helper = await terminalTestHelper(cwd);
	const launchLog = join(cwd, "launches");
	const spawn = { application: "gh", args: ["auth", "login"], cwd, env: { STOCK_TEST_LAUNCH_LOG: launchLog } };
	try {
		const a = await openLoginPty(spawn, helper.host);
		const b = await openLoginPty(spawn, helper.host);
		const launches = (await readFile(launchLog, "utf8")).trim().split("\n");
		expect(launches.map(line => JSON.parse(line))).toEqual(
			Array(2).fill({
				application: "gh",
				args: ["auth", "login"],
				cwd,
				cols: 120,
				rows: 30,
			}),
		);
		a.write("first");
		await expect(a.read()).resolves.toMatchObject({ data: "first", exited: false });
		a.write("before ");
		a.write("after");
		await expect(a.read()).resolves.toMatchObject({ data: "before after", exited: false });
		const waiting = a.read();
		a.kill();
		a.kill();
		await expect(waiting).resolves.toEqual({ data: "", exited: true });
		await expect(a.read()).resolves.toEqual({ data: "", exited: true });
		b.write("second login");
		await expect(b.read()).resolves.toMatchObject({ data: "second login", exited: false });
		b.kill();
	} finally {
		await helper.stop();
		await rm(cwd, { recursive: true, force: true });
	}
});

it("reports a failed worker launch without starting a disposal worker", async () => {
	const launch = vi.fn(async () => {
		throw new Error("worker unavailable");
	});
	const helper = new StockHelper(".", { launch });
	try {
		await expect(openLoginPty({ application: "gh", args: [], cwd: ".", env: {} }, helper.host)).rejects.toThrow(
			"worker unavailable",
		);
		expect(launch).toHaveBeenCalledTimes(1);
	} finally {
		await helper.stop();
	}
});
