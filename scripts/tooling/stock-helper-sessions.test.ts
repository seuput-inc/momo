import { type ChildProcessWithoutNullStreams, spawn } from "node:child_process";
import { once } from "node:events";
import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import { createInterface, type Interface } from "node:readline";
import { afterEach, describe, expect, it } from "vitest";

import { isStrictlyInsideRoot } from "../../resources/gui-bridge/stock-helper/session-path";
import { ompPackageRoot } from "./omp-runtime";
import { INSTALLED_OMP } from "./test-bridge-probe";

it("compares Windows realpaths with different drive, separator and verbatim spellings", () => {
	const root = "C:\\Users\\admin\\.omp\\agent\\sessions";
	const chat = "\\\\?\\c:\\Users/admin\\.omp\\agent\\sessions\\스풋\\chat.jsonl";
	expect(isStrictlyInsideRoot(chat, root, true)).toBe(true);
	expect(isStrictlyInsideRoot(`${root}/스풋/chat.jsonl`, `\\\\?\\${root}`, true)).toBe(true);
	expect(isStrictlyInsideRoot("\\\\?\\UNC\\server\\share\\chat.jsonl", "\\\\server\\share", true)).toBe(true);
	for (const other of [root, `${root}-other\\chat.jsonl`, chat.replace("admin", "Admin"), chat.replace("c:", "D:")]) {
		expect(isStrictlyInsideRoot(other, root, true)).toBe(false);
	}
});

const tempDirs: string[] = [];
const children: ChildProcessWithoutNullStreams[] = [];

afterEach(async () => {
	for (const child of children.splice(0)) child.kill();
	await Promise.all(tempDirs.splice(0).map(dir => fs.rm(dir, { recursive: true, force: true })));
});

/**
 * A stock install that serves only the listing modules, like an older or fake
 * omp: the first-prompt fill's session-loader/transcript-entry do not resolve.
 * session-loader is still mapped, to a module that records being imported.
 */
async function listingOnlyInstall(rows: Array<{ path: string; firstMessage: string }>) {
	const dir = await fs.mkdtemp(path.join(os.tmpdir(), "momo-helper-"));
	tempDirs.push(dir);
	const root = path.join(dir, "node_modules", "@oh-my-pi", "pi-coding-agent");
	await fs.mkdir(root, { recursive: true });
	const marker = path.join(dir, "loader-imported");
	await fs.writeFile(
		path.join(root, "package.json"),
		JSON.stringify({
			name: "@oh-my-pi/pi-coding-agent",
			type: "module",
			exports: {
				"./session/session-listing": "./listing.ts",
				"./session/session-storage": "./listing.ts",
				"./session/session-loader": "./loader.ts",
			},
		}),
	);
	const listed = rows.map(row => ({ ...row, id: path.basename(row.path), size: 1, modified: "2026-01-01T00:00:00Z" }));
	await fs.writeFile(
		path.join(root, "listing.ts"),
		`export class FileSessionStorage {}\nexport async function listAllSessions() { return ${JSON.stringify(listed)}; }\n`,
	);
	await fs.writeFile(
		path.join(root, "loader.ts"),
		`import { writeFileSync } from "node:fs";\nwriteFileSync(${JSON.stringify(marker)}, "");\nexport function visitEntriesFromFileStream() {}\n`,
	);
	return { root, marker, sessionsRoot: path.join(dir, "sessions") };
}

function startHelper(root: string): { input: Interface; stderr: () => string } {
	const child = spawn("bun", [path.resolve("resources/gui-bridge/stock-helper/host.ts")], {
		stdio: ["pipe", "pipe", "pipe"],
		env: { ...process.env, OMP_PACKAGE_ROOT: root },
	});
	children.push(child);
	let stderr = "";
	child.stderr.on("data", chunk => {
		stderr += String(chunk);
	});
	return { input: createInterface({ input: child.stdout }), stderr: () => stderr };
}

async function request(helper: Interface, id: number, sessionsRoot: string): Promise<unknown> {
	const child = children.at(-1);
	if (!child) throw new Error("no helper");
	const reply = once(helper, "line");
	child.stdin.write(`${JSON.stringify({ id, method: "sessions.list", params: { sessionsRoot } })}\n`);
	const [line] = await reply;
	return JSON.parse(String(line));
}

describe("stock helper first-prompt fill", () => {
	const stock = ompPackageRoot(INSTALLED_OMP);
	it.skipIf(!stock)("keeps a settings-only session empty when stock records a model preset or sampling", async () => {
		const sessionsRoot = await fs.mkdtemp(path.join(os.tmpdir(), "momo-empty-"));
		tempDirs.push(sessionsRoot);
		const folder = path.join(sessionsRoot, "-project");
		await fs.mkdir(folder);
		const timestamp = "2026-12-22T00:00:00.000Z";
		for (const type of ["model_preset", "sampling_change"]) {
			const entries = [
				{ type: "session", id: type, cwd: folder, version: 3, timestamp },
				{ type, id: "setting", parentId: null, timestamp, preset: "work", sampling: {} },
			];
			await fs.writeFile(
				path.join(folder, `2026-12-22T00-00-00-000Z_${type}.jsonl`),
				`${entries.map(entry => JSON.stringify(entry)).join("\n")}\n`,
			);
		}
		const { input } = startHelper(stock!);
		expect(await request(input, 1, sessionsRoot)).toMatchObject({
			result: [{ firstMessage: "" }, { firstMessage: "" }],
		});
	});

	it("never imports the fill's stock modules when no row needs it", async () => {
		const { root, marker, sessionsRoot } = await listingOnlyInstall([
			{ path: "/s/a.jsonl", firstMessage: "Create the file notes.txt" },
		]);
		const { input } = startHelper(root);
		const reply = await request(input, 1, sessionsRoot);
		expect(reply).toMatchObject({ id: 1, result: [{ firstMessage: "Create the file notes.txt" }] });
		await expect(fs.access(marker)).rejects.toThrow();
	});

	it("blanks stock's placeholder and logs once when the fill's modules cannot load", async () => {
		const rows = [
			{ path: "/s/hidden.jsonl", firstMessage: "(no messages)" },
			{ path: "/s/plain.jsonl", firstMessage: "hello" },
		];
		const { root, sessionsRoot } = await listingOnlyInstall(rows);
		const { input, stderr } = startHelper(root);
		for (const id of [1, 2]) {
			const reply = await request(input, id, sessionsRoot);
			expect(reply).not.toHaveProperty("error");
			expect(reply).toMatchObject({
				id,
				result: [{ firstMessage: "" }, { firstMessage: "hello" }],
			});
		}
		await expect.poll(() => stderr().match(/first-prompt fill unavailable/g)?.length).toBe(1);
	});
});

describe("stock helper picks of one saved session", () => {
	const stock = ompPackageRoot(INSTALLED_OMP);

	it("answers a pick's row and tail while a scan of every session still runs", async () => {
		const dir = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), "momo-pick-")));
		tempDirs.push(dir);
		const root = path.join(dir, "node_modules", "@oh-my-pi", "pi-coding-agent");
		await fs.mkdir(root, { recursive: true });
		const sessionsRoot = path.join(dir, "sessions");
		const file = path.join(sessionsRoot, "-project", "a.jsonl");
		await fs.mkdir(path.dirname(file), { recursive: true });
		await fs.writeFile(file, "");
		await fs.writeFile(
			path.join(root, "package.json"),
			JSON.stringify({
				name: "@oh-my-pi/pi-coding-agent",
				type: "module",
				exports: {
					"./session/session-listing": "./stock.ts",
					"./session/session-storage": "./stock.ts",
					"./session/session-loader": "./stock.ts",
				},
			}),
		);
		// The scan never ends; the folder's own listing names what its storage lists.
		await fs.writeFile(
			path.join(root, "stock.ts"),
			`export class FileSessionStorage { listFilesSync(dir) { return ["a", "b"].map(name => dir + "/" + name + ".jsonl"); } }
export const listAllSessions = () => new Promise(() => {});
export const listSessionsReadOnly = async (dir, storage) =>
	storage.listFilesSync(dir, "*.jsonl").map(path => ({ path, firstMessage: "hi", size: 1, modified: "2026-01-01T00:00:00Z" }));
export const loadSessionMessagesReadOnly = async () => [{ role: "user", content: "last" }];
`,
		);
		const { input } = startHelper(root);
		const child = children.at(-1)!;
		const ask = async (id: number, method: string) => {
			const reply = once(input, "line");
			child.stdin.write(`${JSON.stringify({ id, method, params: { sessionsRoot, sessionPath: file } })}\n`);
			return JSON.parse(String((await reply)[0]));
		};
		child.stdin.write(`${JSON.stringify({ id: 1, method: "sessions.list", params: { sessionsRoot } })}\n`);
		expect(await ask(2, "sessions.row")).toMatchObject({ id: 2, result: [{ path: file, firstMessage: "hi" }] });
		expect(await ask(3, "sessions.tail")).toEqual({ id: 3, result: [{ role: "user", content: "last" }] });
	});

	it.skipIf(!stock)("projects the row the whole list has for that file, and only that one", async () => {
		const dir = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), "momo-row-")));
		tempDirs.push(dir);
		const sessionsRoot = path.join(dir, "sessions");
		const folder = path.join(sessionsRoot, "-project");
		await fs.mkdir(folder, { recursive: true });
		const timestamp = "2026-12-22T00:00:00.000Z";
		for (const id of ["one", "two", "three"]) {
			const entries = [
				{ type: "session", id, cwd: folder, version: 3, timestamp },
				{ type: "message", id: "m", parentId: null, timestamp, message: { role: "user", content: `ask ${id}` } },
			];
			await fs.writeFile(
				path.join(folder, `2026-12-22T00-00-00-000Z_${id}.jsonl`),
				`${entries.map(entry => JSON.stringify(entry)).join("\n")}\n`,
			);
		}
		const { input } = startHelper(stock!);
		const child = children.at(-1)!;
		const all = (await request(input, 1, sessionsRoot)) as { result: { path: string; id: string }[] };
		const two = all.result.find(row => row.id === "two")!;
		const reply = once(input, "line");
		child.stdin.write(
			`${JSON.stringify({ id: 2, method: "sessions.row", params: { sessionsRoot, sessionPath: two.path } })}\n`,
		);
		expect(JSON.parse(String((await reply)[0]))).toEqual({ id: 2, result: [two] });
	});
});
