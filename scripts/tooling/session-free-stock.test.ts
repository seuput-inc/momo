import { type ChildProcessWithoutNullStreams, spawn } from "node:child_process";
import { createHash } from "node:crypto";
import { once } from "node:events";
import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import { createInterface } from "node:readline";
import { afterEach, describe, expect, it } from "vitest";
import { ompPackageRoot } from "./omp-runtime";
import { INSTALLED_OMP } from "./test-bridge-probe";

const stockRoot = ompPackageRoot(INSTALLED_OMP);
const children: ChildProcessWithoutNullStreams[] = [];
const dirs: string[] = [];

afterEach(async () => {
	for (const child of children.splice(0)) child.kill();
	await Promise.all(dirs.splice(0).map(dir => fs.rm(dir, { recursive: true, force: true })));
});

function bun(args: string[], env: Record<string, string>): ChildProcessWithoutNullStreams {
	const child = spawn("bun", args, { stdio: ["pipe", "pipe", "pipe"], env: { ...process.env, ...env } });
	children.push(child);
	return child;
}

describe.skipIf(!stockRoot)("sessions.owned against stock's ownership lease (installed omp)", () => {
	it("plans the same file stock moves to after the destination folder exists", async () => {
		const dir = await fs.mkdtemp(path.join(os.tmpdir(), "momo-bot-stock-"));
		dirs.push(dir);
		const sessionsRoot = path.join(dir, "sessions");
		const from = path.join(dir, "old"),
			to = path.join(dir, "new");
		await fs.mkdir(from);
		const helper = bun([path.resolve("resources/gui-bridge/stock-helper/host.ts")], {
			OMP_PACKAGE_ROOT: stockRoot!,
			PI_CODING_AGENT_DIR: dir,
			PI_TEST_SESSION_OWNERS_DIR: path.join(dir, "owners"),
		});
		const lines = createInterface({ input: helper.stdout });
		let id = 0;
		async function ask<T>(method: string, params: object): Promise<T> {
			const reply = once(lines, "line");
			helper.stdin.write(`${JSON.stringify({ id: ++id, method, params })}\n`);
			const [line] = await reply;
			const answer = JSON.parse(String(line));
			if (answer.error) throw new Error(JSON.stringify(answer.error));
			return answer.result;
		}
		const { sessionDir } = await ask<{ sessionDir: string }>("sessions.handoff_paths", { cwd: from });
		const sessionPath = path.join(sessionDir, "2026-12-05T00-00-00-000Z_first.jsonl");
		await fs.mkdir(sessionDir, { recursive: true });
		await fs.writeFile(
			sessionPath,
			JSON.stringify({ type: "session", version: 3, id: "first", cwd: from, timestamp: new Date().toISOString() }) +
				"\n",
		);
		const plan = await ask<string>("sessions.planMove", { sessionsRoot, sessionPath, cwd: to });
		await expect(fs.stat(path.dirname(plan))).rejects.toMatchObject({ code: "ENOENT" });
		// The core claims the planned path before the move: a session already in the folder is planned where it is.
		const stay = await ask<string>("sessions.planMove", { sessionsRoot, sessionPath, cwd: from });
		expect(await fs.realpath(stay)).toBe(await fs.realpath(sessionPath));
		await fs.rename(from, to);
		const moved = await ask<{ sessionPath: string }>("sessions.move", { sessionsRoot, sessionPath, cwd: to });
		expect(await fs.realpath(moved.sessionPath)).toBe(await fs.realpath(plan));
		await fs.rename(to, from);
		const restored = await ask<{ sessionPath: string }>("sessions.move", {
			sessionsRoot,
			sessionPath: plan,
			cwd: from,
		});
		expect(await fs.realpath(restored.sessionPath)).toBe(await fs.realpath(sessionPath));

		// Names earlier omp versions gave a project's folder. Stock's move empties such a folder into today's and lands
		// there, so the plan, which looks for none of them, still names the file.
		const olderNames = {
			hashed: (cwd: string) =>
				`tmp-${path.basename(cwd)}-${createHash("sha256").update(cwd.replaceAll("\\", "/")).digest("hex")}`,
			absolute: (cwd: string) => `--${cwd.replace(/^[/\\]/, "").replace(/[/\\:]/g, "-")}--`,
		};
		let source = restored.sessionPath;
		for (const [kind, olderName] of Object.entries(olderNames)) {
			const cwd = path.join(await fs.realpath(dir), kind);
			await fs.mkdir(cwd);
			const older = path.join(sessionsRoot, olderName(cwd));
			await fs.mkdir(older);
			await fs.writeFile(path.join(older, "other.jsonl"), "{}\n");
			const planned = await ask<string>("sessions.planMove", { sessionsRoot, sessionPath: source, cwd });
			source = (await ask<{ sessionPath: string }>("sessions.move", { sessionsRoot, sessionPath: source, cwd }))
				.sessionPath;
			expect(await fs.realpath(source), kind).toBe(await fs.realpath(planned));
			await expect(fs.stat(path.join(path.dirname(planned), "other.jsonl")), kind).resolves.toBeDefined();
			await expect(fs.stat(older), kind).rejects.toMatchObject({ code: "ENOENT" });
		}
	});

	it("says a session is owned while another process holds its lease, and free once that process is gone", async () => {
		const dir = await fs.mkdtemp(path.join(os.tmpdir(), "momo-owned-"));
		dirs.push(dir);
		const sessionsRoot = path.join(dir, "sessions");
		await fs.mkdir(path.join(sessionsRoot, "-p"), { recursive: true });
		const sessionPath = path.join(sessionsRoot, "-p", "2026-10-23T00-00-00-000Z_owned-1.jsonl");
		// omp 19.6 keeps ownership leases in its daemon (`session/lease-client.ts`): a process with no daemon to reach
		// holds its lease alone, as a live omp never does. Every process here reaches one isolated daemon, which exits
		// once nobody is connected.
		const env = {
			OMP_PACKAGE_ROOT: stockRoot ?? "",
			OMP_DAEMON_DIR: path.join(dir, "daemon"),
			OMP_DAEMON_IDLE_GRACE_MS: "0",
			OMP_DAEMON_IDLE_EXIT_GRACE_MS: "0",
		};
		// A titled journal as stock writes it: its fixed-width title slot first, then the session header.
		const titleSlot = path.join(stockRoot ?? "", "src", "session", "session-title-slot.ts");
		const writer = bun(
			[
				"-e",
				`const { serializeTitleSlot } = await import(${JSON.stringify(titleSlot)}); await Bun.write(${JSON.stringify(sessionPath)}, serializeTitleSlot({ title: "Review changes", source: "auto", updatedAt: "2026-10-23T00:00:00.000Z" }) + ${JSON.stringify(`${JSON.stringify({ type: "session", id: "owned-1", cwd: dir })}\n`)});`,
			],
			env,
		);
		expect((await once(writer, "exit"))[0]).toBe(0);
		expect((await fs.readFile(sessionPath, "utf8")).split("\n")[0]).not.toContain('"type":"session"');

		const helper = bun([path.resolve("resources/gui-bridge/stock-helper/host.ts")], env);
		const lines = createInterface({ input: helper.stdout });
		let id = 0;
		const owned = async (file = sessionPath, requireFreeLease = false): Promise<unknown> => {
			const reply = once(lines, "line");
			helper.stdin.write(
				`${JSON.stringify({ id: ++id, method: "sessions.owned", params: { sessionsRoot, sessionPath: file, requireFreeLease } })}\n`,
			);
			const [line] = await reply;
			const answer = JSON.parse(String(line)) as { result?: unknown; error?: unknown };
			if (answer.error) throw new Error(String(answer.error));
			return answer.result;
		};
		expect(await owned()).toBe(false);
		expect(await owned(sessionPath, true)).toBe(false);
		const missing = path.join(sessionsRoot, "-p", "missing.jsonl");
		expect(await owned(missing)).toBe(false);
		expect(await owned(missing, true)).toBe(true);
		const singleLine = path.join(sessionsRoot, "-p", "2026-10-23T00-00-01-000Z_single-1.jsonl");
		await fs.writeFile(singleLine, JSON.stringify({ type: "session", id: "single-1", cwd: dir }));
		expect(await owned(singleLine, true)).toBe(false);
		const outside = path.join(dir, "outside.jsonl");
		await fs.writeFile(outside, JSON.stringify({ type: "session", id: "outside-1", cwd: dir }));
		const escaped = path.join(sessionsRoot, "-p", "escaped.jsonl");
		await fs.symlink(outside, escaped);
		await expect(owned(escaped, true)).rejects.toThrow("Invalid session path");

		// sessions.delete rejects both a symlinked target and a real target with a symlinked companion artifact dir.
		const del = async (file: string): Promise<unknown> => {
			const reply = once(lines, "line");
			helper.stdin.write(
				`${JSON.stringify({ id: ++id, method: "sessions.delete", params: { sessionsRoot, sessionPath: file } })}\n`,
			);
			const [line] = await reply;
			const answer = JSON.parse(String(line)) as { result?: unknown; error?: unknown };
			if (answer.error) throw new Error(String(answer.error));
			return answer.result;
		};
		await expect(del(escaped)).rejects.toThrow("Invalid session path");
		const outsideDir = path.join(dir, "outside-artifacts");
		await fs.mkdir(outsideDir, { recursive: true });
		const outsideKeep = path.join(outsideDir, "keep.txt");
		await fs.writeFile(outsideKeep, "precious");
		const poisoned = path.join(sessionsRoot, "-p", "poisoned.jsonl");
		await fs.writeFile(poisoned, `${JSON.stringify({ type: "session", id: "poisoned-1", cwd: dir })}\n`);
		await fs.symlink(outsideDir, path.join(sessionsRoot, "-p", "poisoned"), "dir");
		await expect(del(poisoned)).rejects.toThrow("Invalid session artifact path");
		expect(await fs.readFile(outsideKeep, "utf8")).toBe("precious");
		expect(await fs.readFile(poisoned, "utf8")).toContain("poisoned-1");

		// sessions.delete also refuses empty-stem `.jsonl` (would target project dir) and regular-file companion paths.
		const emptyStem = path.join(sessionsRoot, "-p", ".jsonl");
		await fs.writeFile(emptyStem, `${JSON.stringify({ type: "session", id: "empty-stem", cwd: dir })}\n`);
		await expect(del(emptyStem)).rejects.toThrow("Invalid session artifact path");
		expect(await fs.readFile(emptyStem, "utf8")).toContain("empty-stem");
		const withRegularCompanion = path.join(sessionsRoot, "-p", "has-regular.jsonl");
		const regularCompanion = path.join(sessionsRoot, "-p", "has-regular");
		await fs.writeFile(withRegularCompanion, `${JSON.stringify({ type: "session", id: "reg-1", cwd: dir })}\n`);
		await fs.writeFile(regularCompanion, "keep-me");
		await expect(del(withRegularCompanion)).rejects.toThrow("Invalid session artifact path");
		expect(await fs.readFile(regularCompanion, "utf8")).toBe("keep-me");

		// Another omp's hold, the way stock takes it when a session is opened (`FileSessionStorage.claimSession`), through
		// the daemon a live omp starts.
		const storage = path.join(stockRoot ?? "", "src", "session", "session-storage.ts");
		const daemon = path.join(stockRoot ?? "", "src", "daemon", "client.ts");
		const holder = bun(
			[
				"-e",
				`const { daemonClient } = await import(${JSON.stringify(daemon)}); await daemonClient(); const { tryAcquireSessionLease } = await import(${JSON.stringify(storage)}); const lease = tryAcquireSessionLease("owned-1"); console.log(lease ? "held" : "busy"); await new Promise(() => {});`,
			],
			env,
		);
		const [held] = await once(createInterface({ input: holder.stdout }), "line");
		expect(String(held)).toBe("held");
		expect(await owned()).toBe(true);

		const exited = once(holder, "exit");
		holder.kill();
		await exited;
		expect(await owned()).toBe(false);
		lines.close();
	}, 30_000);
});
