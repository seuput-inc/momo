import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import {
	artifactProblems,
	classify,
	executableOf,
	isNodeFile,
	launchAndTrace,
	launchEnv,
	ProcessTrace,
	parseProcessTable,
	pathWithoutNode,
	resourcesOf,
	shellProblems,
	verdict,
} from "./verify-no-node";

const folders: string[] = [];
function folder(): string {
	const dir = fs.mkdtempSync(path.join(os.tmpdir(), "verify-no-node-"));
	folders.push(dir);
	return dir;
}
function file(at: string, content = "") {
	fs.mkdirSync(path.dirname(at), { recursive: true });
	fs.writeFileSync(at, content);
}
afterEach(() => {
	for (const dir of folders.splice(0)) fs.rmSync(dir, { recursive: true, force: true });
});

describe("classify", () => {
	it("tells Node from stock Bun and the OS WebView's helpers", () => {
		expect(classify("node")).toBe("node");
		expect(classify("/Applications/Momo.app/Contents/Resources/node/node")).toBe("node");
		expect(classify(String.raw`C:\Program Files\Momo\resources\node\NODE.EXE`)).toBe("node");
		expect(classify("/Users/a/.bun/bin/bun")).toBe("bun");
		expect(classify("bun.exe")).toBe("bun");
		expect(classify("com.apple.WebKit.WebContent")).toBe("webview");
		expect(classify("/System/Library/Frameworks/WebKit.framework/XPCServices/com.apple.WebKit.Networking")).toBe(
			"webview",
		);
		expect(classify("msedgewebview2.exe")).toBe("webview");
		expect(classify("WebKitWebProcess")).toBe("webview");
		expect(classify("momo-core")).toBe("other");
		expect(classify("nodemon")).toBe("other");
	});
});

describe("parseProcessTable", () => {
	it("reads ps and Windows rows, program names with spaces included", () => {
		expect(
			parseProcessTable("  1     0 /sbin/launchd\n 501 1 /Applications/Momo App.app/Contents/MacOS/Momo\r\nnoise\n"),
		).toEqual([
			{ pid: 1, ppid: 0, program: "/sbin/launchd" },
			{ pid: 501, ppid: 1, program: "/Applications/Momo App.app/Contents/MacOS/Momo" },
		]);
	});
});

describe("ProcessTrace", () => {
	it("remembers a Node exec between two other programs under the same pid", () => {
		const trace = new ProcessTrace(10);
		trace.add([
			{ pid: 10, ppid: 1, program: "Momo" },
			{ pid: 11, ppid: 10, program: "sh" },
		]);
		trace.add([{ pid: 11, ppid: 1, program: "/opt/homebrew/bin/node" }]);
		trace.add([{ pid: 11, ppid: 1, program: "git" }]);
		expect(verdict(trace.rows(), 10, true, []).node).toEqual([
			{ pid: 11, ppid: 1, program: "/opt/homebrew/bin/node" },
		]);
	});

	it("does not follow a reused Windows pid or a child older than its parent", () => {
		const trace = new ProcessTrace(10);
		trace.add([
			{ pid: 10, ppid: 1, program: "Momo.exe", created: "100" },
			{ pid: 11, ppid: 10, program: "bun.exe", created: "110" },
			{ pid: 12, ppid: 10, program: "node.exe", created: "90" },
		]);
		const after = [
			{ pid: 11, ppid: 8, program: "bun.exe", created: "130" },
			{ pid: 13, ppid: 11, program: "node.exe", created: "140" },
		];
		trace.add(after);
		expect(verdict(trace.rows(), 10, true, after).problems).toEqual([]);
		// The same pid later assigned to one of the app's own children still belongs in the trace.
		trace.add([{ pid: 11, ppid: 10, program: "node.exe", created: "160" }]);
		expect(verdict(trace.rows(), 10, true, []).node.map(row => row.pid)).toEqual([11]);
	});

	it("keeps every descendant seen across samples, even after it ended, and nothing else", () => {
		const trace = new ProcessTrace(10);
		trace.add([
			{ pid: 1, ppid: 0, program: "launchd" },
			{ pid: 10, ppid: 1, program: "Momo" },
			{ pid: 11, ppid: 10, program: "momo-core" },
			{ pid: 99, ppid: 1, program: "node" },
		]);
		// 11 started 12 and ended; 12, reparented to 1, still counts: it was seen under the app first.
		trace.add([
			{ pid: 10, ppid: 1, program: "Momo" },
			{ pid: 12, ppid: 11, program: "bun" },
		]);
		trace.add([
			{ pid: 10, ppid: 1, program: "Momo" },
			{ pid: 12, ppid: 1, program: "bun" },
			{ pid: 13, ppid: 12, program: "git" },
		]);
		expect(
			trace
				.rows()
				.map(row => row.pid)
				.sort(),
		).toEqual([10, 11, 12, 13]);
	});
});

describe("verdict", () => {
	const traced = [
		{ pid: 10, ppid: 1, program: "Momo" },
		{ pid: 11, ppid: 10, program: "momo-core" },
		{ pid: 12, ppid: 11, program: "bun" },
		{ pid: 13, ppid: 10, program: "com.apple.WebKit.WebContent" },
	];

	it("passes a Node-free run that ended and left nothing", () => {
		const result = verdict(traced, 10, true, [{ pid: 1, ppid: 0, program: "launchd" }]);
		expect(result.ok).toBe(true);
		expect(result.problems).toEqual([]);
		expect(result.bun.map(row => row.pid)).toEqual([12]);
		expect(result.webview.map(row => row.pid)).toEqual([13]);
	});

	it("rejects Electron even when no standalone Node was sampled", () => {
		for (const program of [
			"Electron.exe",
			"/Applications/Electron.app/Contents/MacOS/Electron",
			"Electron Helper (GPU)",
		]) {
			expect(verdict([...traced, { pid: 20, ppid: 10, program }], 10, true, []).ok).toBe(false);
		}
	});
	it("fails closed when the launcher was never sampled", () => {
		expect(verdict([], 10, true, []).problems).toEqual(["the app (pid 10) was never observed"]);
	});

	it("refuses Node, an app that did not end and an orphan; a reused pid is not an orphan", () => {
		const result = verdict([...traced, { pid: 14, ppid: 10, program: "/opt/node/bin/node" }], 10, false, [
			{ pid: 10, ppid: 1, program: "Momo" },
			{ pid: 11, ppid: 1, program: "momo-core" },
			{ pid: 12, ppid: 1, program: "something-else" },
		]);
		expect(result.ok).toBe(false);
		expect(result.node.map(row => row.pid)).toEqual([14]);
		expect(result.orphans.map(row => row.pid)).toEqual([11]);
		expect(result.problems).toEqual([
			"Node ran under the app: pid 14 (/opt/node/bin/node)",
			"the app (pid 10) did not end after it was asked to quit",
			"left running after quit: pid 11 (momo-core)",
		]);
	});
});

describe("launch evidence", () => {
	it("requires a native page and catches the shell starting Node even between samples", () => {
		const page = JSON.stringify({ event: "desktop.page_loaded", wcId: 1 });
		expect(shellProblems("")).toEqual(["the shell did not load a native desktop page"]);
		expect(shellProblems(`${page}\n`)).toEqual([]);
		expect(shellProblems(`{"event":"node.spawned","pid":12}\r\n${page}\n`)).toEqual([
			"the shell started Node (pid 12)",
		]);
	});

	it("rejects a process that exits on the app's first switch", async () => {
		// Node rejects --user-data-dir immediately, before our quit request.
		const result = await launchAndTrace(process.execPath, { runMs: 10_000, sampleMs: 10, settleMs: 1 });
		expect(result.ok).toBe(false);
		expect(result.problems).toContain("the app ended before it was asked to quit");
	});
});

describe("artifactProblems", () => {
	it("finds the resources of a .app and of a Windows folder", () => {
		expect(resourcesOf("/x/Momo.app")).toBe(path.join("/x/Momo.app", "Contents", "Resources"));
		expect(executableOf("/x/Momo.app")).toBe(path.join("/x/Momo.app", "Contents", "MacOS", "momo-shell"));
		const win = folder();
		expect(resourcesOf(win)).toBe(path.join(win, "resources"));
		expect(executableOf(win)).toBe(path.join(win, "Momo.exe"));
	});

	it("uses both supplied package paths and keeps the recursive checks", () => {
		const root = folder();
		const resources = path.join(root, "assets");
		const executable = path.join(root, "shell");
		fs.mkdirSync(resources);
		const layout = { resources, executable };
		expect(artifactProblems(root, layout)).toEqual([`missing app executable: ${executable}`]);
		file(executable);
		expect(artifactProblems(root, layout)).toEqual([]);
		const node = path.join(resources, "node");
		fs.mkdirSync(node);
		expect(artifactProblems(root, layout)).toEqual([`Node's runtime folder is packed: ${node}`]);
	});

	it("checks Windows artifact names without relying on the verifier's filesystem case rules", () => {
		const root = folder();
		const resources = path.join(root, "resources");
		fs.mkdirSync(resources);
		expect(artifactProblems(root)).toEqual([`missing app executable: ${path.join(root, "Momo.exe")}`]);
		file(path.join(root, "Momo.exe"));
		file(path.join(resources, "momo-bin", "momo-core.exe"));
		expect(artifactProblems(root)).toEqual([]);
		file(path.join(resources, "app", "Out", "MAIN", "index.js"));
		fs.mkdirSync(path.join(resources, "NoDe"));
		expect(artifactProblems(root).sort()).toEqual(
			[
				`Node's runtime folder is packed: ${path.join(resources, "NoDe")}`,
				`the main bundle is packed: ${path.join(resources, "app", "Out", "MAIN")}`,
			].sort(),
		);
	});

	it("passes a macOS package with no Node and no main bundle", () => {
		const app = path.join(folder(), "Momo.app");
		const launcher = path.join(app, "Contents", "MacOS", "Momo");
		file(path.join(app, "Contents", "Resources", "momo-bin", "momo-core"));
		expect(artifactProblems(app)).toContain(`missing app executable: ${executableOf(app)}`);
		file(executableOf(app));
		expect(artifactProblems(app)).toEqual([`missing app executable: ${launcher}`]);
		file(launcher);
		file(path.join(app, "Contents", "Resources", "app", "out", "preload", "tauri.js"));
		file(path.join(app, "Contents", "Resources", "app", "out", "renderer", "index.html"));
		// Stock code's own node_modules folders are not Node.
		file(path.join(app, "Contents", "Resources", "momo-builtin", "node_modules", "x", "index.js"));
		expect(artifactProblems(app)).toEqual([]);
	});

	it("refuses Node's runtime, a Node executable anywhere and the main bundle", () => {
		const root = folder();
		const resources = path.join(root, "resources");
		file(path.join(root, "Momo.exe"));
		file(path.join(resources, "node", "node.exe"));
		file(path.join(resources, "momo-builtin", "bin", "libnode.so.115"));
		file(path.join(resources, "app", "out", "main", "index.js"));
		expect(artifactProblems(root).sort()).toEqual(
			[
				`Node's runtime folder is packed: ${path.join(resources, "node")}`,
				`a Node executable is packed: ${path.join(resources, "node", "node.exe")}`,
				`a Node executable is packed: ${path.join(resources, "momo-builtin", "bin", "libnode.so.115")}`,
				`the main bundle is packed: ${path.join(resources, "app", "out", "main")}`,
			].sort(),
		);
	});

	it("refuses a bundled browser in either package (Preview runs the installed Chrome, Edge or Chromium)", () => {
		const win = folder();
		file(path.join(win, "Momo.exe"));
		file(path.join(win, "resources", "Preview-Browser", "win32-x64", "brave.exe"));
		expect(artifactProblems(win).sort()).toEqual(
			[
				`a browser is packed: ${path.join(win, "resources", "Preview-Browser")}`,
				`a browser is packed: ${path.join(win, "resources", "Preview-Browser", "win32-x64", "brave.exe")}`,
			].sort(),
		);
		const app = path.join(folder(), "Momo.app");
		file(executableOf(app));
		file(path.join(app, "Contents", "MacOS", "Momo"));
		file(path.join(app, "Contents", "Resources", "vendor", "Brave Browser.app", "Contents", "Info.plist"));
		expect(artifactProblems(app)).toEqual([
			`a browser is packed: ${path.join(app, "Contents", "Resources", "vendor", "Brave Browser.app")}`,
		]);
	});

	it("names a missing package or resources folder", () => {
		const root = folder();
		expect(artifactProblems(path.join(root, "nope"))).toEqual([`${path.join(root, "nope")} does not exist`]);
		expect(artifactProblems(root)).toEqual([`${root} has no resources folder (${path.join(root, "resources")})`]);
	});

	it("knows Node's file names", () => {
		expect(isNodeFile("node")).toBe(true);
		expect(isNodeFile("Node.exe")).toBe(true);
		expect(isNodeFile("libnode.127.dylib")).toBe(true);
		expect(isNodeFile("libnode.dll")).toBe(true);
		expect(isNodeFile("node.dll")).toBe(true);
		expect(isNodeFile("nodejs.exe")).toBe(true);
		expect(isNodeFile("node.js")).toBe(false);
		expect(isNodeFile("nodes")).toBe(false);
	});
});

describe("launch environment", () => {
	it("drops every PATH folder that holds Node", () => {
		const has = new Set(["/opt/node/bin/node", "/usr/local/bin/node"]);
		expect(pathWithoutNode("/usr/bin:/opt/node/bin::/usr/local/bin:/bin", "darwin", at => has.has(at))).toBe(
			"/usr/bin:/bin",
		);
		const winHas = new Set([String.raw`C:\nodejs\node.exe`]);
		expect(pathWithoutNode(String.raw`C:\Windows;C:\nodejs;C:\bun`, "win32", at => winHas.has(at))).toBe(
			String.raw`C:\Windows;C:\bun`,
		);
		expect(pathWithoutNode(String.raw`"C:\nodejs";C:\bun`, "win32", at => winHas.has(at))).toBe(String.raw`C:\bun`);
		expect(pathWithoutNode(undefined, "linux", () => false)).toBe("");
	});

	it("removes the test Node, entry overrides and session endpoints, keeping the rest", () => {
		const env = launchEnv(
			{
				Path: "",
				HOME: "/Users/a",
				MOMO_TAURI_TEST_NODE: "/x/node",
				MOMO_NODE: "/x/node",
				MOMO_TEST_NODE_INSPECT: "1",
				MOMO_TEST_USER_DATA_DIR: "/x/profile",
				MOMO_TEST_WEBVIEW2_DEBUG_PORT: "9000",
				MOMO_CLIENTS_TOKEN: "fixture",
				MOMO_SHELL_TOKEN: "fixture",
				MOMO_APP_ENTRY: "/x/out/main/index.js",
				MOMO_SOCKET: "/tmp/s",
				NODE_OPTIONS: "--inspect",
				ELECTRON_RUN_AS_NODE: "1",
				MOMO_PROFILE_TEST_ROOT: "/tmp/p",
			},
			"win32",
		);
		expect(env).toEqual({ Path: "", HOME: "/Users/a", MOMO_PROFILE_TEST_ROOT: "/tmp/p" });
	});
});
