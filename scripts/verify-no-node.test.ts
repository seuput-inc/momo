import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import {
	artifactProblems,
	classify,
	isNodeFile,
	launchEnv,
	ProcessTrace,
	parseProcessTable,
	pathWithoutNode,
	resourcesOf,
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

describe("artifactProblems", () => {
	it("finds the resources of a .app and of a Windows folder", () => {
		expect(resourcesOf("/x/Momo.app")).toBe(path.join("/x/Momo.app", "Contents", "Resources"));
		const win = folder();
		expect(resourcesOf(win)).toBe(path.join(win, "resources"));
	});

	it("passes a macOS package with no Node and no main bundle", () => {
		const app = path.join(folder(), "Momo.app");
		file(path.join(app, "Contents", "MacOS", "Momo"));
		file(path.join(app, "Contents", "Resources", "momo-bin", "momo-core"));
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
		expect(pathWithoutNode(undefined, "linux", () => false)).toBe("");
	});

	it("removes the test Node, entry overrides and session endpoints, keeping the rest", () => {
		const env = launchEnv(
			{
				Path: "",
				HOME: "/Users/a",
				MOMO_TAURI_TEST_NODE: "/x/node",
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
