/**
 * The stock helper's `sessions.tail` and `sessions.row` on the installed omp: the end of what stock's own loader reads
 * of a session, and what the core's own reader of the same files (`agentctl/src/sessions/stored.rs`) is held to.
 */
import { spawn } from "node:child_process";
import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import { createInterface } from "node:readline";
import { expect, it } from "vitest";
import { ompPackageRoot } from "./omp-runtime";
import { INSTALLED_OMP } from "./test-bridge-probe";

const stockRoot = ompPackageRoot(INSTALLED_OMP);

type Answer = { result?: unknown[]; error?: unknown };

/** The helper on a fresh sessions folder, `ask` answering one request at a time. */
async function withHelper(
	run: (dir: string, sessionsRoot: string, ask: (method: string, file: string) => Promise<Answer>) => Promise<void>,
): Promise<void> {
	const dir = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), "momo-stored-tail-")));
	const sessionsRoot = path.join(dir, "sessions");
	await fs.mkdir(path.join(sessionsRoot, "project"), { recursive: true });
	const helper = spawn("bun", [path.resolve("resources/gui-bridge/stock-helper/host.ts")], {
		stdio: ["pipe", "pipe", "ignore"],
		env: { ...process.env, OMP_PACKAGE_ROOT: stockRoot!, PI_CODING_AGENT_DIR: dir },
	});
	try {
		const lines = createInterface({ input: helper.stdout })[Symbol.asyncIterator]();
		await run(dir, sessionsRoot, async (method, file) => {
			helper.stdin.write(`${JSON.stringify({ id: 1, method, params: { sessionsRoot, sessionPath: file } })}\n`);
			return JSON.parse((await lines.next()).value as string) as Answer;
		});
	} finally {
		helper.kill();
		await fs.rm(dir, { recursive: true, force: true });
	}
}

it.skipIf(!stockRoot)("answers the newest messages of the persisted leaf, and never a file outside the root", () =>
	withHelper(async (dir, sessionsRoot, ask) => {
		const sessionPath = path.join(sessionsRoot, "project", "long.jsonl");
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
		const whole = (await ask("sessions.messages", sessionPath)).result ?? [];
		const tail = (await ask("sessions.tail", sessionPath)).result ?? [];
		expect(tail).toHaveLength(120);
		expect(tail).toEqual(whole.slice(-120));
		expect(JSON.stringify(tail)).toContain("row 299");
		expect(JSON.stringify(tail)).not.toContain("a branch the person left");
		expect((await ask("sessions.tail", path.join(dir, "outside.jsonl"))).error).toBeTruthy();
	}),
);

/** Journals and what stock answers for them; the core's tests hold `stored.rs` to the same answers. */
interface Case {
	name: string;
	/** Whether the core reads it itself; it asks stock for the others. */
	here: boolean;
	lines: (object | string)[];
	end: string;
	stock: unknown[];
	folder: string | null;
}

it.skipIf(!stockRoot)("answers what the core's own reader of saved sessions is held to", () =>
	withHelper(async (_dir, sessionsRoot, ask) => {
		const cases = JSON.parse(
			await fs.readFile("native/momo/crates/agentctl/src/sessions/stored/cases.json", "utf8"),
		) as Case[];
		expect(cases.length).toBeGreaterThan(30);
		for (const { name, lines, end, stock, folder } of cases) {
			const file = path.join(sessionsRoot, "project", "case.jsonl");
			const text = lines.map(line => (typeof line === "string" ? line : JSON.stringify(line))).join("\n");
			await fs.writeFile(file, text + end);
			expect({ name, stock: (await ask("sessions.tail", file)).result }).toEqual({ name, stock });
			const [row] = (await ask("sessions.row", file)).result as { id: string; cwd: string }[];
			expect({ name, folder: row ? `${row.id} ${row.cwd}` : null }).toEqual({ name, folder });
			await fs.rm(file);
		}
	}),
);
