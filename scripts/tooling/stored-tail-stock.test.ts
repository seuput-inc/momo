/** The stock helper's `sessions.tail` on the installed omp: the end of what stock's own loader reads of a session. */
import { spawn } from "node:child_process";
import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import { createInterface } from "node:readline";
import { expect, it } from "vitest";
import { ompPackageRoot } from "./omp-runtime";
import { INSTALLED_OMP } from "./test-bridge-probe";

const stockRoot = ompPackageRoot(INSTALLED_OMP);

it.skipIf(!stockRoot)(
	"answers the newest messages of the persisted leaf, and never a file outside the root",
	async () => {
		const dir = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), "momo-stored-tail-")));
		const sessionsRoot = path.join(dir, "sessions");
		const sessionPath = path.join(sessionsRoot, "project", "long.jsonl");
		await fs.mkdir(path.dirname(sessionPath), { recursive: true });
		const timestamp = new Date(0).toISOString();
		const entry = (id: string, parentId: string | null, text: string, at: number) => ({
			type: "message",
			id,
			parentId,
			timestamp,
			message: { role: "user", content: [{ type: "text", text }], timestamp: at },
		});
		const rows = Array.from({ length: 300 }, (_, i) => entry(`e${i}`, i ? `e${i - 1}` : null, `row ${i}`, i));
		// A branch left behind stands between the leaf's rows in the file.
		rows.splice(299, 0, entry("left", "e200", "a branch the person left", 1));
		await fs.writeFile(
			sessionPath,
			`${[{ type: "session", version: 3, id: "long", cwd: dir, timestamp }, ...rows].map(row => JSON.stringify(row)).join("\n")}\n`,
		);
		const helper = spawn("bun", [path.resolve("resources/gui-bridge/stock-helper/host.ts")], {
			stdio: ["pipe", "pipe", "ignore"],
			env: { ...process.env, OMP_PACKAGE_ROOT: stockRoot!, PI_CODING_AGENT_DIR: dir },
		});
		try {
			const lines = createInterface({ input: helper.stdout })[Symbol.asyncIterator]();
			const ask = async (method: string, file: string) => {
				helper.stdin.write(`${JSON.stringify({ id: 1, method, params: { sessionsRoot, sessionPath: file } })}\n`);
				return JSON.parse((await lines.next()).value as string) as { result?: unknown[]; error?: unknown };
			};
			const whole = (await ask("sessions.messages", sessionPath)).result ?? [];
			const tail = (await ask("sessions.tail", sessionPath)).result ?? [];
			expect(tail).toHaveLength(120);
			expect(tail).toEqual(whole.slice(-120));
			expect(JSON.stringify(tail)).toContain("row 299");
			expect(JSON.stringify(tail)).not.toContain("a branch the person left");
			expect((await ask("sessions.tail", path.join(dir, "outside.jsonl"))).error).toBeTruthy();
		} finally {
			helper.kill();
			await fs.rm(dir, { recursive: true, force: true });
		}
	},
);
