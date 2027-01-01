/**
 * B4's (#361) proof that a packaged Momo needs no Node (docs/rust-node-removal.md §3, "Packaging cut" and "Proof on
 * both packaged OSes"). Run both checks with `package <Momo.app | Windows folder>`, or each separately:
 *
 *   bun scripts/verify-no-node.ts artifact <Momo.app | win-unpacked or installed folder>
 *     The package holds no Node executable (`node`, `node.exe`, `libnode`), no `node/` runtime folder in its
 *     resources, no main bundle (`out/main`) and no bundled browser (`preview-browser/`, Brave).
 *
 *   bun scripts/verify-no-node.ts launch <app executable> [--run-ms 20000] [--settle-ms 5000] [--sample-ms 50]
 *     Starts the app under a new, isolated profile (`--user-data-dir`) with every folder that holds a Node removed
 *     from `PATH` and no test Node override. Records descendants from launch through shutdown and checks the
 *     shell's own log for a native page load and any Node start. Asks only the shell to quit (SIGTERM on macOS,
 *     `taskkill` without `/F` or `/T` on Windows), so descendants left running fail the check.
 *
 * Sampling can miss a short-lived or renamed executable outside the shell's own launches. A release requiring
 * every process start still needs an OS trace (macOS eslogger exec, Windows ETW).
 */

import { spawn, spawnSync } from "node:child_process";
import { once } from "node:events";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { windowsProcesses } from "../e2e/process-tree";

export type Platform = "darwin" | "win32" | "linux";

/** One row of the process table. */
export interface ProcessRow {
	pid: number;
	ppid: number;
	/** The program's path or name, as the OS lists it. */
	program: string;
	/** Windows creation FILETIME, when available. */
	created?: string;
}

export type ProcessKind = "electron" | "node" | "bun" | "webview" | "other";

const NODE_NAMES = new Set(["node", "node.exe", "nodejs", "nodejs.exe"]);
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
	if (
		name === "electron" ||
		name === "electron.exe" ||
		name === "electron helper" ||
		name.startsWith("electron helper (")
	)
		return "electron";
	if (NODE_NAMES.has(name)) return "node";
	if (BUN_NAMES.has(name)) return "bun";
	if (name.startsWith("com.apple.webkit.") || name === "msedgewebview2.exe" || /^webkit\w*process$/.test(name))
		return "webview";
	return "other";
}

/** `ps -A -o pid=,ppid=,comm=` (POSIX) as rows. */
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
	let rows: ProcessRow[];
	if (platform === "win32") {
		rows = windowsProcesses().map(({ pid, ppid, name, created }) => ({ pid, ppid, program: name, created }));
	} else {
		const run = spawnSync("ps", ["-A", "-o", "pid=,ppid=,comm="], { encoding: "utf8" });
		if (run.status !== 0) throw new Error(`listing processes failed: ${run.stderr || run.error}`);
		rows = parseProcessTable(run.stdout);
	}
	if (!rows.length) throw new Error("empty process table");
	return rows;
}

/** Every process seen under one root across samples: a process belongs once its parent does when it is first seen. */
export class ProcessTrace {
	readonly #owners = new Map<number, string>();
	readonly #seen = new Map<string, ProcessRow>();

	constructor(readonly root: number) {
		this.#owners.set(root, "");
	}

	/** Keep every program that ran under a pid. A launcher can exec Node, then another program, without forking. */
	add(rows: ProcessRow[]): void {
		const current = new Map(rows.map(row => [row.pid, row]));
		const children = new Map<number, ProcessRow[]>();
		for (const row of rows) {
			const list = children.get(row.ppid) ?? [];
			list.push(row);
			children.set(row.ppid, list);
		}
		const stack = [...this.#owners.entries()];
		const visited = new Set<number>();
		for (const [parent, known] of stack) {
			if (visited.has(parent)) continue;
			const row = current.get(parent);
			// A Windows pid handed to a new owner no longer identifies our process or its children.
			// The new owner can still be reached independently via an app-owned parent in this sample.
			if (known && row?.created && row.created !== known) continue;
			visited.add(parent);
			const created = known || row?.created || "";
			this.#owners.set(parent, created);
			if (row) this.#seen.set(`${row.pid}:${created}:${row.program}`, row);
			for (const child of children.get(parent) ?? []) {
				if (child.created && created && BigInt(child.created) < BigInt(created)) continue;
				stack.push([child.pid, child.created ?? ""]);
			}
		}
	}

	rows(): ProcessRow[] {
		return [...this.#seen.values()];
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
	const still = new Map(after.map(row => [row.pid, row]));
	const orphans = traced.filter(row => {
		const current = still.get(row.pid);
		return (
			row.pid !== root &&
			current?.program === row.program &&
			(!row.created || !current.created || current.created === row.created)
		);
	});
	const problems: string[] = [];
	if (!traced.some(row => row.pid === root)) problems.push(`the app (pid ${root}) was never observed`);
	for (const row of of("electron")) problems.push(`Electron ran under the app: pid ${row.pid} (${row.program})`);
	for (const row of node) problems.push(`Node ran under the app: pid ${row.pid} (${row.program})`);
	if (!ended) problems.push(`the app (pid ${root}) did not end after it was asked to quit`);
	for (const row of orphans) problems.push(`left running after quit: pid ${row.pid} (${row.program})`);
	return { ok: problems.length === 0, node, bun: of("bun"), webview: of("webview"), orphans, problems };
}

/** The packaged app's resources folder: `Contents/Resources` of a `.app`, else `<folder>/resources`. */
export function resourcesOf(app: string): string {
	if (app.toLowerCase().endsWith(".app") || fs.existsSync(path.join(app, "Contents", "Resources")))
		return path.join(app, "Contents", "Resources");
	return path.join(app, "resources");
}

/** On macOS the Momo launcher starts momo-shell in a separate process group and exits immediately.
 * Trace the long-lived process directly so the quit and all samples refer to the same root. */
export function executableOf(app: string): string {
	return path.basename(resourcesOf(app)) === "Resources"
		? path.join(app, "Contents", "MacOS", "momo-shell")
		: path.join(app, "Momo.exe");
}

/** A file that is a Node executable or library, by name. */
export function isNodeFile(name: string): boolean {
	const lower = name.toLowerCase();
	return NODE_NAMES.has(lower) || lower === "node.dll" || /^libnode(\.\d+)*(\.(dylib|so|dll)(\.\d+)*)?$/.test(lower);
}

/**
 * Everything in the package that is Node or main: Node executables anywhere (stock code's `node_modules` folders
 * included), the `node/` runtime folder in the resources, and any `out/main` folder.
 */
/** Names of a bundled browser, lower case: the old `preview-browser` folder and Brave's app, framework and exe. */
const BUNDLED_BROWSER = new Set([
	"preview-browser",
	"brave browser.app",
	"brave browser framework.framework",
	"brave.exe",
]);

export function artifactProblems(app: string, layout?: { resources: string; executable: string }): string[] {
	if (!fs.existsSync(app)) return [`${app} does not exist`];
	const resources = layout?.resources ?? resourcesOf(app);
	if (!fs.statSync(resources, { throwIfNoEntry: false })?.isDirectory())
		return [`${app} has no resources folder (${resources})`];
	const problems: string[] = [];
	const executables = [layout?.executable ?? executableOf(app)];
	if (path.basename(resources) === "Resources") executables.push(path.join(app, "Contents", "MacOS", "Momo"));
	for (const executable of executables) {
		if (!fs.statSync(executable, { throwIfNoEntry: false })?.isFile())
			problems.push(`missing app executable: ${executable}`);
	}
	const walk = (dir: string) => {
		for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
			const full = path.join(dir, entry.name);
			const name = entry.name.toLowerCase();
			if (name === "node" && dir.toLowerCase() === resources.toLowerCase())
				problems.push(`Node's runtime folder is packed: ${full}`);
			if (name === "main" && path.basename(dir).toLowerCase() === "out")
				problems.push(`the main bundle is packed: ${full}`);
			if (classify(name) === "electron" || name === "electron framework.framework")
				problems.push(`Electron is packed: ${full}`);
			// Preview runs the browser installed on the computer; the package carries none (scripts/after-pack.cjs too).
			if (BUNDLED_BROWSER.has(name)) problems.push(`a browser is packed: ${full}`);
			if (entry.isDirectory()) {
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
	const names = platform === "win32" ? [...NODE_NAMES, "node.cmd", "node.bat"] : ["node", "nodejs"];
	return (value ?? "")
		.split(separator)
		.map(dir => (platform === "win32" ? dir.trim().replace(/^"(.*)"$/, "$1") : dir))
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
			/^(MOMO_(NODE|TAURI_TEST_NODE|TEST_NODE_INSPECT|TEST_DRIVER|TEST_MENU_ACTION|TEST_WEBDRIVER_ENABLED|TEST_USER_DATA_DIR|TEST_WEBVIEW2_DEBUG_PORT|TEST_WEBDRIVER_PORT|APP_ENTRY|APP_DIR|CORE_BIN|SOCKET|HUB(_TOKEN)?|CLIENTS(_TOKEN)?|SHELL_(SOCKET|TOKEN))|NODE_OPTIONS|NODE_PATH|ELECTRON_RUN_AS_NODE)$/i.test(
				key,
			)
		)
			continue;
		out[key] = key.toUpperCase() === "PATH" ? pathWithoutNode(value, platform) : value;
	}
	if (!Object.keys(out).some(key => key.toUpperCase() === "PATH")) out.PATH = "";
	return out;
}

interface LaunchOptions {
	runMs: number;
	settleMs: number;
	sampleMs: number;
}

const sleep = (ms: number) => new Promise(resolve => setTimeout(resolve, ms));

/** The shell records a Node launch even if the process exited between two snapshots. */
export function shellProblems(log: string): string[] {
	const problems: string[] = [];
	let painted = false;
	for (const line of log.split(/\r?\n/)) {
		if (!line.trim()) continue;
		const row = JSON.parse(line) as { event: string; pid?: number };
		if (row.event === "desktop.page_loaded") painted = true;
		if (row.event === "node.spawned") problems.push(`the shell started Node (pid ${row.pid})`);
	}
	if (!painted) problems.push("the shell did not load a native desktop page");
	return problems;
}

/** Launches `executable`, traces it through its quit and returns the verdict. */
export async function launchAndTrace(executable: string, options: LaunchOptions): Promise<Verdict> {
	const platform = process.platform as Platform;
	// Fail before starting the app if this machine cannot list processes.
	sampleProcesses(platform);
	const profile = fs.mkdtempSync(path.join(os.tmpdir(), "momo-no-node-"));
	try {
		// A normal Windows close must ask for quit, even when this machine has a tray.
		fs.writeFileSync(path.join(profile, "prefs.json"), JSON.stringify({ closeToTray: false }));
		const shell = executable.endsWith("/Contents/MacOS/Momo")
			? path.join(path.dirname(executable), "momo-shell")
			: executable;
		const child = spawn(shell, [`--user-data-dir=${profile}`], {
			env: {
				...launchEnv(process.env, platform),
				MOMO_TEST_MOMO_HOME: path.join(profile, "momo-home"),
				MOMO_TEST_OPEN_EXTERNAL: path.join(profile, "opened-external.jsonl"),
				MOMO_TEST_LAUNCHER_PID: String(process.pid),
				MOMO_HEADLESS: "1",
				PI_CODING_AGENT_DIR: path.join(profile, "agent"),
				PI_CONFIG_DIR: path.relative(os.homedir(), profile),
				OMP_PROFILE: "",
				PI_PROFILE: "",
			},
			stdio: "ignore",
			windowsHide: false,
		});
		await once(child, "spawn");
		const root = child.pid;
		if (root === undefined) throw new Error(`${executable} did not start`);
		const ended = () => child.exitCode !== null || child.signalCode !== null;
		const trace = new ProcessTrace(root);
		const sampleFor = async (ms: number, stopWhenEnded: boolean) => {
			const deadline = Date.now() + ms;
			while (Date.now() < deadline && !(stopWhenEnded && ended())) {
				trace.add(sampleProcesses(platform));
				await sleep(options.sampleMs);
			}
		};
		try {
			await sampleFor(options.runMs, true);
			const early = ended();
			if (!early) {
				if (platform === "win32") {
					const quit = spawnSync("taskkill", ["/PID", String(root)], { windowsHide: true, timeout: 10_000 });
					if (quit.status !== 0) throw new Error(`asking the app to quit failed: ${quit.stderr || quit.error}`);
				} else child.kill("SIGTERM");
				await sampleFor(30_000, true);
			}
			if (ended()) await sampleFor(options.settleMs, false);
			const after = sampleProcesses(platform);
			trace.add(after);
			const result = verdict(trace.rows(), root, ended(), after);
			if (early) result.problems.push("the app ended before it was asked to quit");
			if (ended() && child.exitCode !== 0)
				result.problems.push(`the app exited with ${child.signalCode ?? child.exitCode}`);
			const log = path.join(profile, "tauri-shell.jsonl");
			result.problems.push(...shellProblems(fs.existsSync(log) ? fs.readFileSync(log, "utf8") : ""));
			return { ...result, ok: result.problems.length === 0 };
		} finally {
			if (!ended()) {
				const exited = once(child, "exit");
				child.kill("SIGKILL");
				await exited;
			}
		}
	} finally {
		fs.rmSync(profile, { recursive: true, force: true, maxRetries: 5 });
	}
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
	if ((command === "artifact" || command === "package") && target) {
		const problems = artifactProblems(target);
		for (const problem of problems) console.error(`✗ ${problem}`);
		if (problems.length === 0) console.log(`✓ ${target} packs no Node executable, no main bundle and no browser`);
		if (problems.length) return 1;
		if (command === "artifact") return 0;
	}
	if ((command === "launch" || command === "package") && target) {
		const executable = command === "package" ? executableOf(target) : target;
		const result = await launchAndTrace(path.resolve(executable), {
			runMs: flag(args, "--run-ms", 20_000),
			settleMs: flag(args, "--settle-ms", 5_000),
			sampleMs: flag(args, "--sample-ms", 50),
		});
		for (const row of result.bun) console.log(`  stock Bun: pid ${row.pid} (${row.program})`);
		for (const row of result.webview) console.log(`  WebView helper: pid ${row.pid} (${row.program})`);
		for (const problem of result.problems) console.error(`✗ ${problem}`);
		if (result.ok) console.log(`✓ ${target} loaded and quit (Node/Electron processes observed: 0, orphans: 0)`);
		return result.ok ? 0 : 1;
	}
	console.error(
		"usage: bun scripts/verify-no-node.ts package <app> | artifact <app> | launch <executable> [--run-ms N] [--settle-ms N] [--sample-ms N]",
	);
	return 2;
}

if (import.meta.main) {
	process.exit(await main(process.argv.slice(2)));
}
