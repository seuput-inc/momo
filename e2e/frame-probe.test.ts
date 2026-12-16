import { describe, expect, it } from "vitest";
import {
	measureTree,
	parseNettop,
	parsePs,
	parsePsTime,
	parseWindowsCounters,
	processKind,
	sampleNet,
	sampleTree,
	summarizeTree,
	type TreeProcess,
	type TreeReader,
	treeBelow,
	withWindowsCounters,
} from "./frame-probe";
import type { WinProcess } from "./process-tree";

// FILETIMEs (100 ns ticks) as win-processes.ts prints them: decimal strings, past JSON's safe integers.
const T0 = 133_800_000_000_000_000n;
const at = (ticks: number) => String(T0 + BigInt(ticks));

const win = (pid: number, ppid: number, name: string, commandLine: string | null, created: number): WinProcess => ({
	pid,
	ppid,
	threads: 4,
	name,
	exe: null,
	commandLine,
	created: at(created),
});

const BRIDGE = String.raw`C:\Users\dev\momo\resources\gui-bridge`;
const CORE = String.raw`C:\Users\dev\momo\.cache\momo-bin\win32-x64\momo-core.exe`;
const WV = String.raw`"C:\Program Files (x86)\Microsoft\EdgeWebView\Application\131.0.2903.70\msedgewebview2.exe"`;
const OMP_CMD = String.raw`C:\Users\dev\AppData\Local\Temp\momo-load-1\fake omp\omp.cmd`;
const OMP_TS = String.raw`C:\Users\dev\AppData\Local\Temp\momo-load-1\fake omp\omp.ts`;

/** The native app below a Playwright worker (pid 900): the shell, WebView2, the core and what the core runs. */
const LISTING: WinProcess[] = [
	win(4000, 900, "momo-shell.exe", String.raw`C:\Users\dev\momo\resources\momo-tauri\win32-x64\momo-shell.exe`, 0),
	win(4100, 4000, "msedgewebview2.exe", `${WV} --embedded-browser-webview=1 --webview-exe-name=momo-shell.exe`, 100),
	win(4110, 4100, "msedgewebview2.exe", `${WV} --type=gpu-process --gpu-preferences=UAAAAAAAAADgAAA`, 110),
	win(
		4120,
		4100,
		"msedgewebview2.exe",
		`${WV} --type=utility --utility-sub-type=network.mojom.NetworkService --lang=en-US`,
		120,
	),
	win(
		4125,
		4100,
		"msedgewebview2.exe",
		`${WV} --type=utility --utility-sub-type=storage.mojom.StorageService --lang=en-US`,
		125,
	),
	win(4130, 4100, "msedgewebview2.exe", `${WV} --type=renderer --embedded-browser-webview=1 --lang=en-US`, 130),
	win(4140, 4100, "msedgewebview2.exe", `${WV} --type=crashpad-handler --monitor-self-annotation=ptype=crashpad`, 140),
	win(4200, 4000, "momo-core.exe", `"${CORE}"`, 200),
	win(4210, 4200, "momo-core.exe", `"${CORE}" --mcp-hub`, 210),
	win(
		4300,
		4200,
		"cmd.exe",
		String.raw`C:\WINDOWS\system32\cmd.exe /d /s /c ""${OMP_CMD}" --mode rpc-ui -e ${BRIDGE}\index.ts"`,
		300,
	),
	win(4301, 4300, "bun.exe", String.raw`bun "${OMP_TS}" --mode rpc-ui -e ${BRIDGE}\index.ts`, 301),
	win(4302, 4300, "conhost.exe", String.raw`\??\C:\WINDOWS\system32\conhost.exe 0xffffffff -ForceV1`, 302),
	win(4400, 4200, "bun.exe", String.raw`bun ${BRIDGE}\stock-helper\host.ts terminals`, 400),
	win(4500, 4200, "git.exe", "git status --porcelain=v2", 500),
	// What the Toolhelp snapshot narrowed to the tree by pid alone: a process older than the core it names as its
	// parent was started by an earlier holder of that pid, not by this app.
	win(4600, 4200, "svchost.exe", null, -50),
];

/** `Get-Process` for those pids, as countersScript's ConvertTo-Json writes it. */
const counters = (cpu: (pid: number) => number) =>
	JSON.stringify(
		LISTING.filter(entry => entry.pid !== 4500).map(entry => ({
			Id: entry.pid,
			Cpu: cpu(entry.pid),
			WorkingSet: 64 * 1024 * 1024,
			// The renderer's pid now belongs to a process started 5 s after the listing's.
			Start: entry.pid === 4130 ? at(130 + 50_000_000) : entry.created,
		})),
	);

const KINDS = {
	shell: 1,
	"webview-browser": 1,
	"webview-gpu": 1,
	"webview-network": 1,
	"webview-utility": 1,
	"webview-renderer": 1,
	"webview-crashpad": 1,
	core: 1,
	"mcp-hub": 1,
	omp: 2,
	conhost: 1,
	"helper-terminals": 1,
	git: 1,
};

/** A Windows reader whose two listings (before and after a window) are given; records every command it ran. */
function windowsReader(cpu: [(pid: number) => number, (pid: number) => number]) {
	const ran: { file: string; args: string[] }[] = [];
	let samples = 0;
	const reader: TreeReader = {
		platform: "win32",
		windowsProcesses: () => LISTING,
		run: async (file, args) => {
			ran.push({ file, args });
			return counters(cpu[Math.min(samples++, 1)] ?? (() => 0));
		},
	};
	return { reader, ran };
}

describe("processKind", () => {
	const kind = (name: string, commandLine: string | null) => processKind({ name, commandLine });

	it("names each WebView2 process by its Chromium role", () => {
		expect(LISTING.filter(entry => entry.name === "msedgewebview2.exe").map(entry => processKind(entry))).toEqual([
			"webview-browser",
			"webview-gpu",
			"webview-network",
			"webview-utility",
			"webview-renderer",
			"webview-crashpad",
		]);
		expect(kind("msedgewebview2.exe", null)).toBe("webview-browser");
	});

	it("tells the shell, the momo CLI and the core's modes apart", () => {
		expect(kind("momo-shell.exe", "momo-shell.exe")).toBe("shell");
		expect(kind("momo-shell", "/repo/resources/momo-tauri/darwin-arm64/momo-shell")).toBe("shell");
		expect(kind("Momo.exe", String.raw`"C:\Program Files\Momo\Momo.exe"`)).toBe("shell");
		expect(kind("momo-launcher", "/Applications/Momo.app/Contents/MacOS/momo-launcher")).toBe("shell");
		expect(kind("momo.exe", String.raw`C:\Program Files\Momo\resources\momo-bin\momo.exe worktree ps`)).toBe(
			"momo-cli",
		);
		expect(kind("momo-core.exe", `"${CORE}"`)).toBe("core");
		expect(kind("momo-core.exe", `"${CORE}" --mcp-hub`)).toBe("mcp-hub");
		expect(kind("momo-core.exe", `"${CORE}" --own`)).toBe("core-owner");
		expect(kind("momo-core", "/repo/.cache/momo-bin/darwin-arm64/momo-core --supervise")).toBe("core-supervise");
		// An argument that only mentions a mode (an askpass prompt) is not that mode.
		expect(kind("momo-core.exe", `"${CORE}" Password for --own:`)).toBe("core");
	});

	it("names omp by its RPC mode, whichever launcher runs it, and the bridge's helper workers by script", () => {
		expect(kind("cmd.exe", LISTING.find(entry => entry.pid === 4300)?.commandLine ?? "")).toBe("omp");
		expect(kind("bun.exe", LISTING.find(entry => entry.pid === 4301)?.commandLine ?? "")).toBe("omp");
		expect(kind("omp.exe", "omp.exe --mode rpc-ui --session x.jsonl")).toBe("omp");
		expect(kind("bun", "bun /Users/dev/.bun/bin/omp --mode=rpc")).toBe("omp");
		expect(kind("bun.exe", String.raw`bun "${BRIDGE}\stock-helper\host.ts" extensions`)).toBe("helper-extensions");
		expect(kind("bun", `bun ${BRIDGE.replaceAll("\\", "/")}/stock-helper/host.ts stock`)).toBe("helper-stock");
		expect(kind("bun.exe", String.raw`bun ${BRIDGE}\stats-host.ts`)).toBe("stats-host");
		expect(kind("bun.exe", "bun run build")).toBe("bun");
	});

	it("falls back to the image name without its extension", () => {
		expect(kind("git.exe", "git fetch")).toBe("git");
		expect(kind("conhost.exe", null)).toBe("conhost");
		expect(kind("ssh", "/usr/bin/ssh host")).toBe("ssh");
		expect(kind("", null)).toBe("?");
	});

	it("never reports an Electron kind", () => {
		const kinds = LISTING.map(entry => processKind(entry));
		expect(kinds.some(name => name.startsWith("electron"))).toBe(false);
	});
});

describe("Windows tree", () => {
	it("joins Get-Process counters to the Toolhelp tree, dropping a pid's other owner and a stranger's counts", () => {
		const parsed = parseWindowsCounters(`\uFEFF${counters(pid => pid / 1000)}\r\n`);
		expect(parsed.get(4000)).toEqual({ cpu: 4, memory: 64 * 1024 * 1024, start: at(0) });
		const tree = treeBelow(withWindowsCounters(LISTING, parsed), 4000);
		expect(tree.map(entry => entry.pid)).not.toContain(4600);
		expect(tree).toHaveLength(LISTING.length - 1);
		const byPid = new Map(tree.map(entry => [entry.pid, entry]));
		expect(byPid.get(4301)?.cpu).toBe(4.301);
		// Reused pid: the counter is another process's.
		expect(byPid.get(4130)?.cpu).toBeNull();
		// Exited between the snapshot and Get-Process.
		expect(byPid.get(4500)).toMatchObject({ cpu: null, memory: null });
	});

	it("reads one object, an empty answer and a null CPU (a process this user may not open)", () => {
		expect([...parseWindowsCounters('{"Id":7,"Cpu":null,"WorkingSet":4096,"Start":null}')]).toEqual([
			[7, { cpu: null, memory: 4096, start: null }],
		]);
		expect(parseWindowsCounters("").size).toBe(0);
		expect(parseWindowsCounters("[]").size).toBe(0);
	});

	it("samples with the Toolhelp listing and one Get-Process call, never ps or nettop", async () => {
		const { reader, ran } = windowsReader([() => 1, () => 1]);
		const sample = await sampleTree(4000, reader);
		expect(sample.error).toBeUndefined();
		expect(sample.processes).toHaveLength(LISTING.length - 1);
		expect(await sampleNet(reader)).toBeNull();
		expect(ran.map(call => call.file)).toEqual(["powershell.exe"]);
		expect(ran[0]?.args.slice(0, -1)).toEqual(["-NoProfile", "-NonInteractive", "-Command"]);
		const script = ran[0]?.args.at(-1) ?? "";
		// The tree's pids only (not the other owner of a reused one), two statements, no double quotes for
		// Windows' argument quoting to break.
		expect(script).toBe(
			"$rows = @(Get-Process -Id 4000,4100,4200,4110,4120,4125,4130,4140,4210,4300,4400,4500,4301,4302 " +
				"-ErrorAction SilentlyContinue | ForEach-Object { [pscustomobject]@{ Id = $_.Id; Cpu = $_.CPU; " +
				"WorkingSet = $_.WorkingSet64; Start = $(try { [string]$_.StartTime.ToFileTimeUtc() } catch { $null }) } }); " +
				"ConvertTo-Json -Compress -InputObject $rows",
		);
		expect(script).not.toMatch(/Cim|Wmi|Win32_Process|"/i);
	});

	it("measures the CPU of each native kind across the window", async () => {
		const { reader, ran } = windowsReader([pid => (pid === 4301 ? 10 : 1), pid => (pid === 4301 ? 12 : 1.5)]);
		const result = await measureTree(4000, async () => ({ seconds: 10 }), reader);
		expect(result.seconds).toBe(10);
		expect(result.tree.error).toBeUndefined();
		expect(result.tree.processes).toBe(LISTING.length - 1);
		expect(result.tree.kinds).toEqual(KINDS);
		expect(Object.keys(result.tree.cpuPct)[0]).toBe("omp");
		// The renderer's counter was another process's in both samples.
		expect(result.tree.cpuPct["webview-renderer"]).toBeUndefined();
		expect(result.tree.netBytesIn).toBeNull();
		expect(result.tree.netBytesOut).toBeNull();
		expect(ran.every(call => call.file === "powershell.exe")).toBe(true);
	});

	it("reports a failed listing instead of throwing, and counts no CPU from one good sample", async () => {
		let calls = 0;
		const reader: TreeReader = {
			platform: "win32",
			windowsProcesses: () => {
				if (calls++ === 0) throw new Error("bun exited 1");
				return LISTING;
			},
			run: async () => counters(() => 1),
		};
		const result = await measureTree(4000, async () => ({ seconds: 10 }), reader);
		expect(result.seconds).toBe(10);
		expect(result.tree.error).toMatch(/bun exited 1/);
		expect(result.tree.cpuPct).toEqual({});
		expect(result.tree.totalCpuPct).toBeNull();

		const failing: TreeReader = {
			platform: "win32",
			windowsProcesses: () => LISTING,
			run: () => Promise.reject(new Error("powershell timed out")),
		};
		expect(await sampleTree(4000, failing)).toEqual({ processes: [], error: expect.stringMatching(/timed out/) });
		const gone: TreeReader = { ...failing, windowsProcesses: () => [] };
		expect((await sampleTree(4000, gone)).error).toMatch(/4000/);
	});
});

describe("ps tree", () => {
	const PS = [
		"    1     0   1:02:03.50  12000 /sbin/launchd",
		" 5000     1      0:01.25  81920 /repo/resources/momo-tauri/darwin-arm64/momo-shell /repo/out/renderer/index.html",
		" 5100  5000      0:00.75  40960 /repo/.cache/momo-bin/darwin-arm64/momo-core",
		" 5200  5100      0:02.00  20480 bun /tmp/fake omp/omp.ts --mode rpc-ui -e /repo/resources/gui-bridge/index.ts",
		" 5300  5100   1-00:00:01   1024 /usr/bin/git status",
		" 6000     1      0:09.00   2048 /usr/bin/other",
		"garbage",
	].join("\n");

	it("parses ps's cumulative CPU times", () => {
		expect(parsePsTime("0:01.25")).toBe(1.25);
		expect(parsePsTime("1:02:03.50")).toBe(3723.5);
		expect(parsePsTime("1-00:00:01")).toBe(86_401);
		expect(parsePsTime("02:03:04")).toBe(7384);
	});

	it("keeps the root's tree with CPU seconds, resident bytes and kinds", () => {
		const tree = treeBelow(parsePs(PS), 5000);
		expect(tree.map(entry => [entry.pid, processKind(entry), entry.cpu, entry.memory])).toEqual([
			[5000, "shell", 1.25, 81920 * 1024],
			[5100, "core", 0.75, 40960 * 1024],
			[5200, "omp", 2, 20480 * 1024],
			[5300, "git", 86_401, 1024 * 1024],
		]);
	});

	it("runs ps and nettop on macOS, and a failed nettop only drops the byte counts", async () => {
		const ran: string[] = [];
		const reader: TreeReader = {
			platform: "darwin",
			windowsProcesses: () => {
				throw new Error("not on macOS");
			},
			run: async file => {
				ran.push(file);
				if (file === "nettop") throw new Error("nettop: not permitted");
				return PS;
			},
		};
		const result = await measureTree(5000, async () => ({ seconds: 1 }), reader);
		expect(ran.toSorted()).toEqual(["nettop", "nettop", "ps", "ps"]);
		expect(result.tree.error).toBeUndefined();
		expect(result.tree.kinds).toEqual({ shell: 1, core: 1, omp: 1, git: 1 });
		expect(result.tree.netBytesIn).toBeNull();
	});

	it("runs only ps on Linux", async () => {
		const ran: string[] = [];
		const reader: TreeReader = {
			platform: "linux",
			windowsProcesses: () => [],
			run: async file => {
				ran.push(file);
				return PS;
			},
		};
		expect(await sampleNet(reader)).toBeNull();
		expect((await sampleTree(5000, reader)).processes).toHaveLength(4);
		expect(ran).toEqual(["ps"]);
	});

	it("reads nettop's per-process external bytes", () => {
		const bytes = parseNettop(",bytes_in,bytes_out,\nmomo-core.5100,2048,512,\nbun.5200,10,20,\n");
		expect([...bytes]).toEqual([
			[5100, { in: 2048, out: 512 }],
			[5200, { in: 10, out: 20 }],
		]);
	});
});

describe("summarizeTree", () => {
	const row = (pid: number, ppid: number, name: string, cpu: number | null, memory: number | null): TreeProcess => ({
		pid,
		ppid,
		threads: 1,
		name,
		exe: null,
		commandLine: name,
		created: at(pid),
		cpu,
		memory,
	});

	it("adds each kind's CPU over the window, a process born inside it with all of its CPU", () => {
		const before = { processes: [row(1, 0, "momo-shell.exe", 10, 100), row(2, 1, "momo-core.exe", 4, 50)] };
		const after = {
			processes: [
				row(1, 0, "momo-shell.exe", 11, 200 * 1024 * 1024),
				row(2, 1, "momo-core.exe", 6, 50 * 1024 * 1024),
				row(3, 2, "git.exe", 0.5, 10 * 1024 * 1024),
				row(4, 2, "git.exe", null, null),
			],
		};
		const net = { before: new Map([[1, { in: 100, out: 10 }]]), after: new Map([[1, { in: 300, out: 15 }]]) };
		expect(summarizeTree(before, after, 1, 10, net.before, net.after)).toEqual({
			processes: 4,
			kinds: { git: 2, shell: 1, core: 1 },
			cpuPct: { core: 20, shell: 10, git: 5 },
			totalCpuPct: 35,
			memoryMb: { shell: 200, core: 50, git: 10 },
			netBytesIn: 200,
			netBytesOut: 5,
		});
	});

	it("names the root the shell whatever its image", () => {
		const sample = { processes: [row(1, 0, "launcher.exe", 1, 0)] };
		expect(summarizeTree(sample, sample, 1, 1, null, null).kinds).toEqual({ shell: 1 });
	});

	it("reports an unreadable sample and counts no CPU from it", () => {
		const after = { processes: [row(1, 0, "momo-shell.exe", 11, 1024 * 1024)] };
		expect(summarizeTree({ processes: [], error: "ps failed" }, after, 1, 10, null, null)).toEqual({
			processes: 1,
			kinds: { shell: 1 },
			cpuPct: {},
			totalCpuPct: null,
			memoryMb: { shell: 1 },
			netBytesIn: null,
			netBytesOut: null,
			error: "before: ps failed",
		});
	});
});
