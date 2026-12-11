/**
 * B4's (#361) proof that a packaged Momo needs no Node (docs/rust-node-removal.md §3, "Packaging cut" and "Proof on
 * both packaged OSes"). Two checks, each its own command:
 *
 *   bun scripts/verify-no-node.ts artifact <Momo.app | win-unpacked or installed folder>
 *     The package holds no Node executable (`node`, `node.exe`, `libnode`), no `node/` runtime folder in its
 *     resources, and no main bundle (`out/main`).
 *
 *   bun scripts/verify-no-node.ts launch <app executable> [--run-ms 20000] [--settle-ms 5000] [--sample-ms 50]
 *     Starts the app under a new, isolated profile (`--user-data-dir`) with every folder that holds a Node removed
 *     from `PATH` and no test Node override (`MOMO_TAURI_TEST_NODE`), samples the process table from before the start
 *     through the quit, then asks it to quit (SIGTERM on macOS, `taskkill` without `/F` on Windows). Fails when any
 *     descendant was Node, when the app did not end, or when a descendant outlived it (an orphan). Stock Bun and the
 *     OS WebView's helpers are told apart from Node and listed, not refused.
 *
 * The process table is sampled (every `--sample-ms`), so a descendant that starts and ends between two samples is not
 * seen; the sample also reads each process's command line, so a Node started under another name (a renamed binary,
 * `ELECTRON_RUN_AS_NODE`) is not seen either unless its program is called `node`. An OS-level start trace (macOS
 * `eslogger exec`, Windows ETW) would close both; this script's verdict is the same for its records (`verdict`).
 */

import { spawn, spawnSync } from "node:child_process";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";

export type Platform = "darwin" | "win32" | "linux";

/** One row of the process table. */
export interface ProcessRow {
	pid: number;
	ppid: number;
	/** The program's path or name, as the OS lists it. */
	program: string;
}

export type ProcessKind = "node" | "bun" | "webview" | "other";

const NODE_NAMES = new Set(["node", "node.exe"]);
const BUN_NAMES = new Set(["bun", "bun.exe", "bunx", "bunx.exe"]);

function baseName(program: string): string {
	const first = program.trim();
	return (first.split(/[\\/]/).pop() ?? first).toLowerCase();
}

/**
 * What a process is, by its program: Node (`node`, `node.exe`), stock Bun, an OS WebView helper (WebKit's
 * `com.apple.WebKit.*` and WebKitGTK's `WebKit*Process`, Edge WebView2's `msedgewebview2.exe`), or anything else.
 */
export function classify(program: string): ProcessKind {
	const name = baseName(program);
	if (NODE_NAMES.has(name)) return "node";
	if (BUN_NAMES.has(name)) return "bun";
	if (name.startsWith("com.apple.webkit.") || name === "msedgewebview2.exe" || /^webkit\w*process$/.test(name))
		return "webview";
	return "other";
}

/** `ps -A -o pid=,ppid=,comm=` (POSIX) or `"<pid> <ppid> <name>"` lines (Windows' CIM query) as rows. */
export function parseProcessTable(listing: string): ProcessRow[] {
	const rows: ProcessRow[] = [];
	for (const line of listing.split(/\r?\n/)) {
		const match = /^\s*(\d+)\s+(\d+)\s+(.+?)\s*$/.exec(line);
		if (!match) continue;
		rows.push({ pid: Number(match[1]), ppid: Number(match[2]), program: match[3] });
	}
	return rows;
}

/** The process table now. */
export function sampleProcesses(platform: Platform = process.platform as Platform): ProcessRow[] {
	const run =
		platform === "win32"
			? spawnSync(
					"powershell",
					[
						"-NoProfile",
						"-Command",
						'Get-CimInstance Win32_Process | ForEach-Object { "$($_.ProcessId) $($_.ParentProcessId) $($_.Name)" }',
					],
					{ encoding: "utf8", windowsHide: true },
				)
			: spawnSync("ps", ["-A", "-o", "pid=,ppid=,comm="], { encoding: "utf8" });
	if (run.status !== 0) throw new Error(`listing processes failed: ${run.stderr || run.error}`);
	return parseProcessTable(run.stdout);
}

/** Every process seen under one root across samples: a process belongs once its parent does when it is first seen. */
export class ProcessTrace {
	readonly seen = new Map<number, ProcessRow>();

	constructor(readonly root: number) {}

	/** Adds the root's descendants in `rows` (one sample). A pid seen before keeps its first row. */
	add(rows: ProcessRow[]): void {
		const children = new Map<number, ProcessRow[]>();
		for (const row of rows) {
			const list = children.get(row.ppid) ?? [];
			list.push(row);
			children.set(row.ppid, list);
		}
		const stack = [this.root, ...this.seen.keys()];
		const visited = new Set<number>();
		for (const row of rows) if (row.pid === this.root && !this.seen.has(row.pid)) this.seen.set(row.pid, row);
		while (stack.length > 0) {
			const parent = stack.pop() as number;
			if (visited.has(parent)) continue;
			visited.add(parent);
			for (const child of children.get(parent) ?? []) {
				if (child.pid === parent) continue;
				if (!this.seen.has(child.pid)) this.seen.set(child.pid, child);
				stack.push(child.pid);
			}
		}
	}

	rows(): ProcessRow[] {
		return [...this.seen.values()];
	}
}

export interface Verdict {
	ok: boolean;
	node: ProcessRow[];
	bun: ProcessRow[];
	webview: ProcessRow[];
	/** Descendants still running after the app ended. */
	orphans: ProcessRow[];
	problems: string[];
}

/**
 * The launch's verdict: no Node among `traced` (everything the app started, from launch through quit), the app ended,
 * and nothing of `traced` is in `after` (the table once the app ended and settled) under the same pid and program.
 */
export function verdict(traced: ProcessRow[], root: number, ended: boolean, after: ProcessRow[]): Verdict {
	const of = (kind: ProcessKind) => traced.filter(row => classify(row.program) === kind);
	const node = of("node");
	const still = new Map(after.map(row => [row.pid, row.program]));
	const orphans = traced.filter(row => row.pid !== root && still.get(row.pid) === row.program);
	const problems: string[] = [];
	for (const row of node) problems.push(`Node ran under the app: pid ${row.pid} (${row.program})`);
	if (!ended) problems.push(`the app (pid ${root}) did not end after it was asked to quit`);
	for (const row of orphans) problems.push(`left running after quit: pid ${row.pid} (${row.program})`);
	return { ok: problems.length === 0, node, bun: of("bun"), webview: of("webview"), orphans, problems };
}

/** The packaged app's resources folder: `Contents/Resources` of a `.app`, else `<folder>/resources`. */
export function resourcesOf(app: string): string {
	if (app.endsWith(".app") || fs.existsSync(path.join(app, "Contents", "Resources")))
		return path.join(app, "Contents", "Resources");
	return path.join(app, "resources");
}

/** A file that is a Node executable or library, by name. */
export function isNodeFile(name: string): boolean {
	const lower = name.toLowerCase();
	return NODE_NAMES.has(lower) || /^libnode(\.\d+)*\.(dylib|so|dll)(\.\d+)*$/.test(lower);
}

/**
 * Everything in the package that is Node or main: Node executables anywhere (stock code's `node_modules` folders
 * included), the `node/` runtime folder in the resources, and any `out/main` folder.
 */
export function artifactProblems(app: string): string[] {
	if (!fs.existsSync(app)) return [`${app} does not exist`];
	const resources = resourcesOf(app);
	if (!fs.existsSync(resources)) return [`${app} has no resources folder (${resources})`];
	const problems: string[] = [];
	if (fs.existsSync(path.join(resources, "node")))
		problems.push(`Node's runtime folder is packed: ${path.join(resources, "node")}`);
	const walk = (dir: string) => {
		for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
			const full = path.join(dir, entry.name);
			if (entry.isSymbolicLink()) {
				if (isNodeFile(entry.name)) problems.push(`a Node executable is packed: ${full}`);
				continue;
			}
			if (entry.isDirectory()) {
				if (entry.name === "main" && path.basename(dir) === "out")
					problems.push(`the main bundle is packed: ${full}`);
				walk(full);
			} else if (isNodeFile(entry.name)) {
				problems.push(`a Node executable is packed: ${full}`);
			}
		}
	};
	walk(app);
	return problems;
}

/** `PATH` without any folder that holds a Node executable. */
export function pathWithoutNode(
	value: string | undefined,
	platform: Platform = process.platform as Platform,
	exists: (file: string) => boolean = fs.existsSync,
): string {
	const separator = platform === "win32" ? ";" : ":";
	const join = platform === "win32" ? path.win32.join : path.posix.join;
	const names = platform === "win32" ? ["node.exe", "node"] : ["node"];
	return (value ?? "")
		.split(separator)
		.filter(dir => dir !== "" && !names.some(name => exists(join(dir, name))))
		.join(separator);
}

/** The app's environment: no Node on `PATH`, no test Node or entry override, no inherited Momo session endpoints. */
export function launchEnv(
	env: NodeJS.ProcessEnv,
	platform: Platform = process.platform as Platform,
): NodeJS.ProcessEnv {
	const out: NodeJS.ProcessEnv = {};
	for (const [key, value] of Object.entries(env)) {
		if (
			/^(MOMO_TAURI_TEST_NODE|MOMO_APP_ENTRY|MOMO_APP_DIR|MOMO_SOCKET|MOMO_HUB|MOMO_HUB_TOKEN|MOMO_CLIENTS|NODE_OPTIONS|ELECTRON_RUN_AS_NODE)$/i.test(
				key,
			)
		)
			continue;
		out[key] = value;
	}
	const pathKey = Object.keys(out).find(key => key.toUpperCase() === "PATH") ?? "PATH";
	out[pathKey] = pathWithoutNode(out[pathKey], platform);
	return out;
}

interface LaunchOptions {
	runMs: number;
	settleMs: number;
	sampleMs: number;
}

const sleep = (ms: number) => new Promise(resolve => setTimeout(resolve, ms));

/** Launches `executable`, traces it through its quit and returns the verdict. */
export async function launchAndTrace(executable: string, options: LaunchOptions): Promise<Verdict> {
	const platform = process.platform as Platform;
	const profile = fs.mkdtempSync(path.join(os.tmpdir(), "momo-no-node-"));
	const child = spawn(executable, [`--user-data-dir=${profile}`], {
		env: launchEnv(process.env, platform),
		stdio: "ignore",
		windowsHide: false,
	});
	const root = child.pid;
	if (root === undefined) throw new Error(`${executable} did not start`);
	let ended = false;
	child.on("exit", () => {
		ended = true;
	});
	const trace = new ProcessTrace(root);
	const sampleFor = async (ms: number, stopWhenEnded: boolean) => {
		const deadline = Date.now() + ms;
		while (Date.now() < deadline && !(stopWhenEnded && ended)) {
			trace.add(sampleProcesses(platform));
			await sleep(options.sampleMs);
		}
	};
	await sampleFor(options.runMs, true);
	if (!ended) {
		if (platform === "win32") spawnSync("taskkill", ["/PID", String(root), "/T"], { windowsHide: true });
		else child.kill("SIGTERM");
	}
	await sampleFor(30_000, true);
	if (ended) await sleep(options.settleMs);
	const after = sampleProcesses(platform);
	const result = verdict(trace.rows(), root, ended, after);
	if (!ended) child.kill("SIGKILL");
	fs.rmSync(profile, { recursive: true, force: true });
	return result;
}

function flag(args: string[], name: string, fallback: number): number {
	const index = args.indexOf(name);
	if (index === -1) return fallback;
	const value = Number(args[index + 1]);
	if (!Number.isFinite(value) || value <= 0) throw new Error(`${name} needs a positive number`);
	return value;
}

async function main(args: string[]): Promise<number> {
	const [command, target] = args;
	if (command === "artifact" && target) {
		const problems = artifactProblems(target);
		for (const problem of problems) console.error(`✗ ${problem}`);
		if (problems.length === 0) console.log(`✓ ${target} packs no Node executable and no main bundle`);
		return problems.length === 0 ? 0 : 1;
	}
	if (command === "launch" && target) {
		const result = await launchAndTrace(target, {
			runMs: flag(args, "--run-ms", 20_000),
			settleMs: flag(args, "--settle-ms", 5_000),
			sampleMs: flag(args, "--sample-ms", 50),
		});
		for (const row of result.bun) console.log(`  stock Bun: pid ${row.pid} (${row.program})`);
		for (const row of result.webview) console.log(`  WebView helper: pid ${row.pid} (${row.program})`);
		for (const problem of result.problems) console.error(`✗ ${problem}`);
		if (result.ok) console.log(`✓ ${target} ran and quit without Node and left nothing running`);
		return result.ok ? 0 : 1;
	}
	console.error(
		"usage: bun scripts/verify-no-node.ts artifact <app> | launch <executable> [--run-ms N] [--settle-ms N] [--sample-ms N]",
	);
	return 2;
}

if (import.meta.main) {
	process.exit(await main(process.argv.slice(2)));
}
