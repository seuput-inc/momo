/**
 * T01: a terminal split starts in the folder the shell it was split from is in now, read on the computer that runs
 * that PTY. Real `/bin/sh` shells behind the real terminal worker and the core's lane (`terminalTestHelper` with
 * `realShell`): `cd` into a folder whose name has a space, split, and the new shell's `pwd` names it. An ended shell,
 * a folder removed since, a folder whose name now holds a file or another folder and another owner's terminal (a
 * paired device asking about a terminal not its own) leave the tab's folder. The worker runs with no locale, as an app
 * opened from the Finder does: a Korean or emoji folder name comes back byte for byte all the same. Adapted from Orca's resolve-split-cwd.ts (stablyai/orca, MIT; THIRD_PARTY_NOTICES.txt).
 */
import { mkdir, mkdtemp, realpath, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import type { TerminalOperation, TerminalSnapshot } from "../../shared/terminal-types";
import type { StockHelper } from "../stock-helper";
import { validPageOperation } from "./requests";
import { terminalTestHelper } from "./test-helper";

describe.skipIf(process.platform === "win32")("a terminal split's folder (T01)", () => {
	let dir: string;
	let project: string;
	let helper: StockHelper;
	beforeEach(async () => {
		dir = await realpath(await mkdtemp(join(tmpdir(), "terminal-split-")));
		project = join(dir, "project");
		await mkdir(join(project, "sub dir"), { recursive: true });
		await mkdir(join(project, "gone"));
		// No LANG or LC_*: macOS's `lsof` then wrote a non-ASCII name as `\xed\x95\x9c…`, and the split fell back.
		const env = Object.fromEntries(
			Object.entries(process.env).filter(([key]) => key !== "LANG" && !key.startsWith("LC_")),
		);
		helper = await terminalTestHelper(dir, { realShell: true, env });
	});
	afterEach(async () => {
		await helper?.stop();
		await rm(dir, { recursive: true, force: true });
	});

	const local = "3:tab";
	const peer = { deviceId: "phone", rtab: "r1" };
	function request(operation: TerminalOperation, owner: string | typeof peer = local) {
		return helper.request<TerminalSnapshot[]>(
			typeof owner === "string" ? "terminal.request" : "terminal.peerRequest",
			{
				owner,
				cwd: project,
				env: {},
				operation,
			},
		);
	}
	async function shell(owner: string | typeof peer = local, from?: string): Promise<string> {
		const operation: TerminalOperation = { action: "create", cols: 80, rows: 24, ...(from ? { from } : {}) };
		const rows = await request(operation, owner);
		const id = rows.at(-1)?.id;
		if (!id) throw new Error("no terminal");
		return id;
	}
	/** Types `command` and waits (on the worker's long poll) until its marker line comes back. */
	async function run(id: string, command: string, owner: string | typeof peer = local): Promise<string> {
		const marker = `done-${Math.random().toString(36).slice(2)}`;
		await request({ action: "write", id, data: `${command}; echo ${marker}\n` }, owner);
		for (let poll = 0; poll < 50; poll++) {
			const output = (await request({ action: "list", offsets: { [id]: 0 }, waitMs: 1000 }, owner)).find(
				row => row.id === id,
			)?.output;
			const at = output?.indexOf(`${marker}\n`) ?? -1;
			if (output && at >= 0) return output.slice(0, at);
		}
		throw new Error(`no answer to ${command}`);
	}
	const lastLine = (text: string) => text.trimEnd().split("\n").at(-1);

	it("starts the split in the folder the shell moved to, spaces and all", async () => {
		const first = await shell();
		await run(first, 'cd "sub dir"');
		const split = await shell(local, first);
		expect(lastLine(await run(split, "pwd"))).toBe(join(project, "sub dir"));
		// Without `from` a new terminal starts in the tab's folder, as before.
		expect(lastLine(await run(await shell(), "pwd"))).toBe(project);
	});

	it("reads a Korean, emoji or accented folder byte for byte with no locale", async () => {
		for (const name of ["한글 폴더", "e😀 x/ünï"]) {
			await mkdir(join(project, name), { recursive: true });
			const first = await shell();
			await run(first, `cd '${name}'`);
			expect(lastLine(await run(first, "pwd"))).toBe(join(project, name));
			expect(lastLine(await run(await shell(local, first), "pwd"))).toBe(join(project, name));
		}
	});

	it("keeps the tab's folder for an ended shell and for a folder removed since", async () => {
		const ended = await shell();
		await run(ended, 'cd "sub dir"');
		await request({ action: "write", id: ended, data: "exit\n" });
		for (let poll = 0; poll < 50; poll++) {
			const row = (await request({ action: "list", offsets: { [ended]: 0 }, waitMs: 1000 })).find(
				r => r.id === ended,
			);
			if (row?.exited) break;
		}
		expect(lastLine(await run(await shell(local, ended), "pwd"))).toBe(project);

		const moved = await shell();
		await run(moved, "cd gone");
		await rm(join(project, "gone"), { recursive: true });
		expect(lastLine(await run(await shell(local, moved), "pwd"))).toBe(project);
	});

	/** A branch switch swaps the name under a shell left in it: the kernel still names the removed folder. */
	async function splitAfterReplacing(name: string, replace: (path: string) => Promise<unknown>): Promise<string> {
		await mkdir(join(project, name), { recursive: true });
		const first = await shell();
		await run(first, `cd '${name}'`);
		await rm(join(project, name), { recursive: true });
		await replace(join(project, name));
		return lastLine(await run(await shell(local, first), "pwd")) ?? "";
	}

	it("keeps the tab's folder when the shell's folder was replaced by a file", async () => {
		expect(await splitAfterReplacing("한글 폴더", path => writeFile(path, "a file now"))).toBe(project);
	});

	it("keeps the tab's folder when the shell's folder was replaced by another folder", async () => {
		expect(await splitAfterReplacing("sub dir", path => mkdir(path))).toBe(project);
	});

	it("follows a paired device's own terminal on the host, never another owner's", async () => {
		expect(validPageOperation({ action: "create", cols: 80, rows: 24, from: "x" })).toBe(true);
		expect(validPageOperation({ action: "create", cols: 80, rows: 24, from: "" })).toBe(false);
		const theirs = await shell(peer);
		await run(theirs, 'cd "sub dir"', peer);
		expect(lastLine(await run(await shell(peer, theirs), "pwd", peer))).toBe(join(project, "sub dir"));
		// This computer's tab names the device's terminal: not its own, so its split stays in the tab's folder.
		const mine = await shell(local, theirs);
		expect(lastLine(await run(mine, "pwd"))).toBe(project);
	});
});
