import { copyFileSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, normalize } from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import type { NotebookResult } from "../shared/notebook-types";
import { hub } from "./core/hub";
import { core, stopCore } from "./core/process";
import { IPC_POLICY } from "./web/ipc-policy";

let root: string;
let pool: number;

beforeEach(async () => {
	root = mkdtempSync(join(tmpdir(), "momo-notebook-ipc-"));
	await core().call("ipc.start", { policy: IPC_POLICY, userData: root });
	pool = hub().nextId();
	hub().open(pool, "pool", {}, { ask: () => null, item: () => {}, lost: () => {} });
	hub().call(pool, "seed", {
		tabs: [
			{ win: 7, tab: "local", cwd: root },
			{ win: 7, tab: "other:local", cwd: root },
			{ win: 7, tab: "peer", cwd: root, device: "remote" },
		],
	});
});

afterEach(async () => {
	hub().close(pool);
	await stopCore();
	rmSync(root, { recursive: true, force: true });
});

async function request(win: number, tab: unknown, operation: unknown): Promise<NotebookResult> {
	const { result } = await core().call<{ value: NotebookResult }>("ipc.call", {
		caller: { key: `w${win}`, window: win },
		channel: "notebook:request",
		dir: "invoke",
		args: [tab, operation],
	});
	return result.value;
}

describe("notebook requests through the core", () => {
	it("checks the operation before running anything on a remote, missing or unowned tab", async () => {
		const start = { action: "start", path: join(root, "a.ipynb") };
		for (const operation of [
			{ action: "execute", id: "../x", run: 1, code: "" },
			{ action: "poll", id: "nb-000000000000000000000001", after: -1, waitMs: 0 },
			{ action: "shell" },
			{ action: "start", path: "" },
		])
			expect(await request(7, "peer", operation)).toMatchObject({ ok: false, code: "invalid" });
		expect(await request(7, "", start)).toMatchObject({ ok: false, code: "invalid" });
		expect(await request(7, "peer", start)).toMatchObject({ ok: false, code: "remote" });
		expect(await request(7, "missing", start)).toMatchObject({ ok: false, code: "no_workspace" });
		expect(await request(8, "local", start)).toMatchObject({ ok: false, code: "no_workspace" });
		expect(await request(7, "local", { ...start, path: "..\\other.ipynb" })).toMatchObject({
			ok: false,
			code: "no_workspace",
		});
	});

	it("keeps each kernel with the asking page and tab, then forgets it on release or close", async () => {
		// An interpreter that exits immediately leaves its final poll in the table until its owner goes.
		const python = join(root, ".venv", process.platform === "win32" ? "Scripts/python.exe" : "bin/python");
		mkdirSync(dirname(python), { recursive: true });
		if (process.platform === "win32") copyFileSync(process.execPath, python);
		else writeFileSync(python, "#!/bin/sh\nexit 0\n", { mode: 0o755 });
		const start = async (tab: string) => {
			const result = await request(7, tab, {
				action: "start",
				path: tab === "~scratch" ? join(root, "a.ipynb") : "a.ipynb",
				owner: "8:local",
				root: "..",
				pathEnv: "ignored",
			});
			expect(result).toMatchObject({ ok: true, id: expect.stringMatching(/^nb-[0-9a-f]{24}$/) });
			if (!result.ok || !result.id) throw new Error("Missing notebook id");
			expect(normalize(result.python ?? "")).toBe(python);
			return { action: "poll", id: result.id, after: 0, waitMs: 0 };
		};
		const first = await start("local");
		// The released id is also a suffix of another tab id. Only the exact owner ends.
		const next = await start("other:local");
		// No pool tab owns the scratch notebook. Its window must end it independently.
		const scratch = await start("~scratch");
		const gone = { ok: false, code: "not_found" };
		expect(await request(8, "local", first)).toMatchObject(gone);
		expect(await request(7, "other:local", first)).toMatchObject(gone);
		expect(await request(7, "local", first)).toMatchObject({ ok: true });
		hub().call(pool, "releaseTab", { tab: "local" });
		expect(await request(7, "local", first)).toMatchObject(gone);
		expect(await request(7, "other:local", next)).toMatchObject({ ok: true });
		expect(await request(7, "~scratch", scratch)).toMatchObject({ ok: true });
		hub().call(pool, "windowClosed", { win: 7 });
		expect(await request(7, "~scratch", scratch)).toMatchObject(gone);
		expect(await request(7, "other:local", next)).toMatchObject(gone);
	});
});
