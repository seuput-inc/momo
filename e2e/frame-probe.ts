import { execFile } from "node:child_process";
import * as fs from "node:fs/promises";
import * as path from "node:path";
import { promisify } from "node:util";
import type { Page } from "@playwright/test";
import type { ElectronApplication } from "playwright";
import { ask } from "./fixture/native-driver";
import { processMetrics } from "./fixture/webview-metrics";
import { processKey, processTree, type WinProcess, windowsProcesses } from "./process-tree";

const exec = promisify(execFile);

// Shared renderer frame probes and process-tree sampling for the opt-in performance audits
// (live-session-performance.e2e.ts, flow-performance.e2e.ts, load-performance.e2e.ts).

/**
 * Renderer probes installed before the app's scripts: long frames, React commits,
 * slow input events (Event Timing: input to the next paint) and the time of the
 * latest key or pointer press, which interaction latencies are measured from.
 */
export const PROBE = `(() => {
	const perf = { commits: 0, longtasks: [], frames: [], events: [], lastInput: 0 };
	window.__ompPerf = perf;
	for (const type of ["keydown", "pointerdown"])
		window.addEventListener(type, event => { perf.lastInput = event.timeStamp; }, { capture: true });
	window.__ompReady = {
		// A tab's pane is on screen with transcript rows in it.
		pane(tabId) {
			const pane = document.querySelector('.omp-session-pane[data-tab-id="' + CSS.escape(tabId) + '"][data-active="true"]');
			const rows = pane && pane.querySelector(".omp-transcript-rows");
			return !!pane && pane.offsetWidth > 0 && !!rows && rows.childElementCount > 0;
		},
		// The right panel is open with its view routed, or gone.
		panel(state) {
			const panel = document.querySelector(".omp-inspector");
			return state === "open" ? !!panel && panel.getAttribute("aria-busy") !== "true" : !panel;
		},
	};
	new PerformanceObserver(list => {
		for (const entry of list.getEntries())
			perf.events.push({ at: entry.startTime, name: entry.name, duration: entry.duration });
	}).observe({ type: "event", durationThreshold: 16, buffered: true });
	window.__REACT_DEVTOOLS_GLOBAL_HOOK__ = {
		supportsFiber: true,
		renderers: new Map(),
		inject() { return 1; },
		onCommitFiberRoot() { perf.commits++; },
		onCommitFiberUnmount() {},
		onPostCommitFiberRoot() {},
		onScheduleFiberRoot() {},
		setStrictMode() {},
		checkDCE() {},
	};
	new PerformanceObserver(list => {
		for (const entry of list.getEntries()) perf.longtasks.push({ at: entry.startTime, duration: entry.duration });
	}).observe({ type: "longtask", buffered: true });
	new PerformanceObserver(list => {
		for (const entry of list.getEntries())
			perf.frames.push({
				at: entry.startTime,
				duration: entry.duration,
				blocking: entry.blockingDuration,
				// Where a long frame went: render = rAF callbacks onward; styleLayout =
				// style, layout and paint (the remainder before render is tasks and scripts).
				render: entry.renderStart ? entry.startTime + entry.duration - entry.renderStart : 0,
				styleLayout: entry.styleAndLayoutStart ? entry.startTime + entry.duration - entry.styleAndLayoutStart : 0,
				scripts: entry.scripts.map(script => ({
					duration: script.duration,
					invoker: script.invoker,
					source: script.sourceURL.split("/").at(-1) + ":" + script.sourceCharPosition,
					fn: script.sourceFunctionName,
				})),
			});
	}).observe({ type: "long-animation-frame", buffered: true });
})();`;

export interface Probe {
	commits: number;
	longtasks: { at: number; duration: number }[];
	frames: {
		at: number;
		duration: number;
		blocking: number;
		render: number;
		styleLayout: number;
		scripts: { duration: number; invoker: string; source: string; fn: string }[];
	}[];
	events: { at: number; name: string; duration: number }[];
	lastInput: number;
}

/** The probe's interaction checks (`window.__ompReady`). */
export interface Ready {
	pane(tabId: string): boolean;
	panel(state: string): boolean;
}

export async function countIpc(app: ElectronApplication) {
	await ask(app, "startIpc");
}
/**
 * One process of the app's tree in one sample: the Toolhelp32 row on Windows (`win-processes.ts`), a `ps` row
 * elsewhere (no creation stamp, image name from the command's first word), with the CPU seconds it has used so far
 * (user and kernel) and its resident bytes (working set); `null` where the OS would not say.
 */
export interface TreeProcess extends WinProcess {
	cpu: number | null;
	memory: number | null;
}

/** One reading of the tree, or why there is none. */
export interface TreeSample {
	processes: TreeProcess[];
	error?: string;
}

/** Bytes in and out so far per pid over external interfaces. */
export type NetBytes = Map<number, { in: number; out: number }>;

/** How the tree is read: the OS's own commands, or a test's stand-ins. */
export interface TreeReader {
	platform: NodeJS.Platform;
	/** Runs `file` with `args` and resolves its stdout. */
	run(file: string, args: string[]): Promise<string>;
	/** Windows: the processes below `root` from a Toolhelp32 snapshot (`process-tree.ts`). */
	windowsProcesses(root: number): WinProcess[];
}

const osReader: TreeReader = {
	platform: process.platform,
	run: async (file, args) =>
		(await exec(file, args, { windowsHide: true, maxBuffer: 64 * 1024 * 1024, timeout: 60_000 })).stdout,
	windowsProcesses,
};

const PS_ARGS = ["-A", "-o", "pid=,ppid=,time=,rss=,command="];
// Loopback, where Playwright's CDP traffic and the bridge socket run, left out.
const NETTOP_ARGS = ["-P", "-L", "1", "-n", "-x", "-t", "external", "-J", "bytes_in,bytes_out"];

/** `ps`'s cumulative CPU time, `[[dd-]hh:]mm:ss[.ss]`, in seconds. */
export function parsePsTime(time: string): number {
	return time
		.replace("-", ":")
		.split(":")
		.reduce(
			(sum, part, index, parts) => sum + Number(part) * ([86_400, 3600, 60, 1].slice(-parts.length)[index] ?? 1),
			0,
		);
}

/** Every row of `ps -A -o pid=,ppid=,time=,rss=,command=` (rss in KiB). */
export function parsePs(stdout: string): TreeProcess[] {
	return stdout.split("\n").flatMap(line => {
		const match = /^\s*(\d+)\s+(\d+)\s+(\S+)\s+(\d+)\s+(.*)$/.exec(line);
		if (!match) return [];
		const [, pid, ppid, time, rss, command = ""] = match;
		return [
			{
				pid: Number(pid),
				ppid: Number(ppid),
				threads: 0,
				name: command.split(" ")[0]?.split("/").at(-1) ?? "",
				exe: null,
				commandLine: command,
				created: "",
				cpu: parsePsTime(time ?? ""),
				memory: Number(rss) * 1024,
			},
		];
	});
}

/** `nettop`'s per-process byte counts (`<name>.<pid>,<in>,<out>,`). */
export function parseNettop(stdout: string): NetBytes {
	const bytes: NetBytes = new Map();
	for (const line of stdout.split("\n")) {
		const match = /\.(\d+),(\d+),(\d+),/.exec(line);
		if (match) bytes.set(Number(match[1]), { in: Number(match[2]), out: Number(match[3]) });
	}
	return bytes;
}

/**
 * CPU seconds, working set and start of `pids`, one `Get-Process` call, which reads the kernel's process table and
 * not WMI: `Win32_Process` answers "call cancelled" while the machine is loaded (`process-tree.ts`), and the load
 * audit loads every core. The start goes out as a string: a FILETIME is past JSON's safe integers.
 */
function countersScript(pids: number[]): string {
	const row =
		"[pscustomobject]@{ Id = $_.Id; Cpu = $_.CPU; WorkingSet = $_.WorkingSet64; " +
		"Start = $(try { [string]$_.StartTime.ToFileTimeUtc() } catch { $null }) }";
	// -InputObject keeps an array of one, or of none, an array.
	return [
		`$rows = @(Get-Process -Id ${pids.join(",")} -ErrorAction SilentlyContinue | ForEach-Object { ${row} })`,
		"ConvertTo-Json -Compress -InputObject $rows",
	].join("; ");
}

type WindowsCounters = Map<number, { cpu: number | null; memory: number | null; start: string | null }>;

/** What `countersScript` printed: an array, one object, or nothing. */
export function parseWindowsCounters(stdout: string): WindowsCounters {
	// trim() also drops a byte-order mark.
	const text = stdout.trim();
	const rows = text ? ([JSON.parse(text)].flat() as Record<string, unknown>[]) : [];
	const number = (value: unknown) => (typeof value === "number" && Number.isFinite(value) ? value : null);
	return new Map(
		rows.map(row => [
			Number(row.Id),
			{
				cpu: number(row.Cpu),
				memory: number(row.WorkingSet),
				start: typeof row.Start === "string" && row.Start ? row.Start : null,
			},
		]),
	);
}

/**
 * The listing with each process's counters; a counter whose start is not the listed process's within a millisecond
 * (its pid was handed to another process between the two reads; Get-Process's StartTime and GetProcessTimes read
 * the same creation time) or that is missing (the process exited) leaves it unmeasured.
 */
export function withWindowsCounters(listed: WinProcess[], counters: WindowsCounters): TreeProcess[] {
	return listed.map(entry => {
		const counter = counters.get(entry.pid);
		if (!counter || (entry.created && counter.start && abs(BigInt(entry.created) - BigInt(counter.start)) >= 10_000n))
			return { ...entry, cpu: null, memory: null };
		return { ...entry, cpu: counter.cpu, memory: counter.memory };
	});
}

const abs = (value: bigint) => (value < 0n ? -value : value);

/** `root` and everything below it, with `process-tree.ts`'s rules for reused pids. */
export function treeBelow(rows: TreeProcess[], root: number): TreeProcess[] {
	const keys = new Set(processTree(rows, root).map(processKey));
	return rows.filter(row => keys.has(processKey(row)));
}

/**
 * The app's processes now: below `root` (the shell) on Windows from the Toolhelp32 listing and one `Get-Process`
 * call, elsewhere from `ps`. A failed read comes back as `error`, never a throw, so an audit window still reports
 * what the page measured.
 */
export async function sampleTree(root: number, reader: TreeReader = osReader): Promise<TreeSample> {
	try {
		if (reader.platform === "win32") {
			const tree = processTree(reader.windowsProcesses(root), root);
			if (!tree.length) return { processes: [], error: `process ${root} is not running` };
			const pids = [...new Set(tree.map(entry => entry.pid))];
			const script = countersScript(pids);
			const counters = parseWindowsCounters(
				await reader.run("powershell.exe", ["-NoProfile", "-NonInteractive", "-Command", script]),
			);
			return { processes: withWindowsCounters(tree, counters) };
		}
		const tree = treeBelow(parsePs(await reader.run("ps", PS_ARGS)), root);
		return tree.length ? { processes: tree } : { processes: [], error: `process ${root} is not running` };
	} catch (error) {
		return { processes: [], error: error instanceof Error ? error.message : String(error) };
	}
}

/** Per-process network bytes so far: macOS's `nettop` only; `null` elsewhere or when it fails. */
export async function sampleNet(reader: TreeReader = osReader): Promise<NetBytes | null> {
	if (reader.platform !== "darwin") return null;
	try {
		return parseNettop(await reader.run("nettop", NETTOP_ARGS));
	} catch {
		return null;
	}
}

const CORE_MODES: Record<string, string> = {
	"--own": "core-owner",
	"--mcp-hub": "mcp-hub",
	"--supervise": "core-supervise",
};

/**
 * What a process of the native app is: the shell (`momo-shell`, `momo-tauri-shell`, the launcher, a packaged
 * `Momo`), WebView2 by its Chromium role (Windows; WKWebView's processes are launchd's, never below the shell), the
 * core by its mode (`native/momo/crates/core/src/main.rs`), the `momo` CLI, omp by its `--mode rpc-ui` whatever
 * launches it (the fake omp's `cmd` shim and bun alike), the bridge's helper workers by script, else the image name.
 */
export function processKind(process: { name: string; commandLine: string | null }): string {
	const image = process.name.replace(/\.exe$/i, "");
	const command = process.commandLine ?? "";
	if (/^msedgewebview2$/i.test(image)) {
		const type = /--type=([\w-]+)/.exec(command)?.[1];
		if (!type) return "webview-browser";
		if (type === "gpu-process") return "webview-gpu";
		if (type === "utility")
			return /--utility-sub-type=network\./.test(command) ? "webview-network" : "webview-utility";
		return `webview-${type.replace(/-handler$/, "")}`;
	}
	if (/^momo-core$/i.test(image)) {
		const mode = /momo-core(?:\.exe)?"?\s+(--[\w-]+)(?=\s|$)/i.exec(command)?.[1] ?? "";
		return CORE_MODES[mode] ?? "core";
	}
	if (/^(momo-shell|momo-tauri-shell|momo-launcher|Momo)$/.test(image)) return "shell";
	if (image === "momo") return "momo-cli";
	if (/(?:^|\s)--mode[\s=]+"?rpc(?:-ui)?(?=[\s"]|$)/.test(command)) return "omp";
	const helper = /stock-helper[\\/]host\.ts"?(?:\s+(\w+))?/.exec(command);
	if (helper) return helper[1] ? `helper-${helper[1]}` : "helper";
	if (/stats-host\.ts/.test(command)) return "stats-host";
	return image.toLowerCase() || "?";
}

/** Each kind's value, largest first, zeros left out. */
const byKindDescending = (values: Map<string, number>, scale: (value: number) => number) =>
	Object.fromEntries(
		[...values]
			.filter(([, value]) => value > 0)
			.sort((a, b) => b[1] - a[1])
			.map(([kind, value]) => [kind, scale(value)]),
	);

/**
 * The tree across a window: processes per kind, CPU % of one core per kind (a process started inside the window
 * with all of its CPU; one that exited inside it is not counted), resident MB per kind at the end, network bytes
 * when both reads had them. No CPU is reported from a window one of whose samples failed.
 */
export function summarizeTree(
	before: TreeSample,
	after: TreeSample,
	root: number,
	elapsedSeconds: number,
	netBefore: NetBytes | null,
	netAfter: NetBytes | null,
) {
	const error = before.error ? `before: ${before.error}` : after.error ? `after: ${after.error}` : undefined;
	const elapsed = Math.max(elapsedSeconds, 0.001);
	const start = new Map(before.processes.map(entry => [processKey(entry), entry.cpu]));
	const counts = new Map<string, number>();
	const cpu = new Map<string, number>();
	const memory = new Map<string, number>();
	const net = netBefore && netAfter ? { in: 0, out: 0 } : null;
	for (const entry of after.processes) {
		const kind = entry.pid === root ? "shell" : processKind(entry);
		counts.set(kind, (counts.get(kind) ?? 0) + 1);
		if (entry.memory !== null) memory.set(kind, (memory.get(kind) ?? 0) + entry.memory);
		const from = start.get(processKey(entry));
		if (!error && entry.cpu !== null && from !== null)
			cpu.set(kind, (cpu.get(kind) ?? 0) + Math.max(0, entry.cpu - (from ?? 0)));
		const bytes = netAfter?.get(entry.pid);
		if (net && bytes) {
			net.in += bytes.in - (netBefore?.get(entry.pid)?.in ?? 0);
			net.out += bytes.out - (netBefore?.get(entry.pid)?.out ?? 0);
		}
	}
	const percent = (seconds: number) => Math.round((seconds / elapsed) * 1000) / 10;
	return {
		processes: after.processes.length,
		kinds: Object.fromEntries(counts),
		cpuPct: byKindDescending(cpu, percent),
		totalCpuPct: error ? null : percent([...cpu.values()].reduce((sum, seconds) => sum + seconds, 0)),
		memoryMb: byKindDescending(memory, bytes => Math.round(bytes / (1024 * 1024))),
		netBytesIn: net?.in ?? null,
		netBytesOut: net?.out ?? null,
		...(error ? { error } : {}),
	};
}

/**
 * CPU and memory of every process under `root` (the shell's pid: WebView2, the core, omp, the stock helper, ssh,
 * git) and, on macOS, their network bytes, across `during`; what the page's own probes cannot see. Short-lived
 * children that exit inside the window are not counted; their rate shows in measure()'s IPC counts.
 */
export async function measureTree<T extends object>(
	root: number,
	during: () => Promise<T>,
	reader: TreeReader = osReader,
) {
	const [treeBefore, netBefore] = await Promise.all([sampleTree(root, reader), sampleNet(reader)]);
	const started = performance.now();
	const result = await during();
	const elapsed = (performance.now() - started) / 1000;
	const [treeAfter, netAfter] = await Promise.all([sampleTree(root, reader), sampleNet(reader)]);
	return { ...result, tree: summarizeTree(treeBefore, treeAfter, root, elapsed, netBefore, netAfter) };
}

async function sample(app: ElectronApplication, page: Page) {
	const [metrics, ipc, probe, now] = await Promise.all([
		processMetrics(app),
		ask<Record<string, number>>(app, "counts"),
		page.evaluate(() => {
			const perf = Reflect.get(window, "__ompPerf") as Probe;
			return { commits: perf.commits, longtasks: perf.longtasks.length, frames: perf.frames.length };
		}),
		page.evaluate(() => performance.now()),
	]);
	const cpu = (type: string) =>
		metrics
			.filter(metric => metric.type === type)
			.reduce((sum, metric) => sum + (metric.cpu.cumulativeCPUUsage ?? 0), 0);
	const memory = (type: string) =>
		metrics.filter(metric => metric.type === type).reduce((sum, metric) => sum + metric.memory.workingSetSize, 0);
	return {
		wall: Date.now(),
		now,
		shell: cpu("Browser"),
		renderer: cpu("Tab"),
		gpu: cpu("GPU"),
		rendererKb: memory("Tab"),
		shellKb: memory("Browser"),
		ipc,
		...probe,
	};
}

/**
 * Measure one window of `seconds`, running `during` (if any) inside it. With
 * MOMO_LIVE_SESSION_PROFILE (a directory) the window's renderer CPU profile
 * is written there as `<name>.cpuprofile`. `idle` leaves out the frame-interval
 * probe, whose callback every frame keeps the renderer and GPU drawing and so
 * inflates an idle window's CPU (Long Animation Frames are still recorded).
 */
export async function measure(
	app: ElectronApplication,
	page: Page,
	name: string,
	seconds: number,
	during?: () => Promise<void>,
	options: { idle?: boolean } = {},
) {
	// Row churn inside the transcript canvas: how many row slots mount, how many
	// of them had already been mounted in this window or were mounted when it
	// began (remounts), the most mounted by one commit, and how many elements
	// appear inside rows that stayed mounted.
	await page.evaluate(() => {
		// Rows sit in the canvas, or in its rows layer (a fixed-size containing block).
		const outer = document.querySelector(".omp-transcript-canvas");
		const canvas = outer?.querySelector(":scope > .omp-transcript-rows") ?? outer;
		const mounted = canvas ? [...canvas.children].map(row => (row as HTMLElement).dataset.rowKey ?? "") : [];
		const churn = {
			rowMounts: 0,
			rowRemounts: 0,
			burst: 0,
			innerElements: 0,
			seen: new Set(mounted),
			mounts: [] as { at: number; rows: number }[],
		};
		const observer = new MutationObserver(records => {
			let batch = 0;
			for (const record of records)
				for (const node of record.addedNodes) {
					if (!(node instanceof HTMLElement)) continue;
					if (record.target === canvas) {
						const key = node.dataset.rowKey ?? "";
						batch++;
						churn.rowMounts++;
						if (churn.seen.has(key)) churn.rowRemounts++;
						churn.seen.add(key);
					} else churn.innerElements += 1 + node.getElementsByTagName("*").length;
				}
			churn.burst = Math.max(churn.burst, batch);
			if (batch) churn.mounts.push({ at: performance.now(), rows: batch });
		});
		if (canvas) observer.observe(canvas, { childList: true, subtree: true });
		Reflect.set(window, "__ompMounts", churn.mounts);
		Reflect.set(window, "__ompChurn", { churn, observer });
	});
	// Every frame's interval, end to end (scripts, style, layout, paint, raster
	// waits): the gap between consecutive frame callbacks. A gap over 50 ms is a
	// frame the reader saw stall, whatever the main thread did inside it.
	await page.evaluate(idle => {
		const raf = { deltas: [] as [number, number][], last: 0, running: !idle };
		const tick = (now: number) => {
			if (raf.last) raf.deltas.push([raf.last, now - raf.last]);
			raf.last = now;
			if (raf.running) requestAnimationFrame(tick);
		};
		if (!idle) requestAnimationFrame(tick);
		// flow-performance's document-start frame probe would keep drawing too.
		const boot = Reflect.get(window, "__ompBoot") as { running: boolean } | undefined;
		if (idle && boot) boot.running = false;
		Reflect.set(window, "__ompRaf", raf);
	}, options.idle === true);
	// MOMO_LIVE_SESSION_STABILITY: after every painted frame, read the transcript as
	// it was painted (row transforms and the scroll offset; layout is clean then) and
	// record viewport pixels no row covered, and visible rows that moved up on screen
	// while the reader scrolls up (an anchoring jump). Off for timing runs: it reads
	// layout every frame.
	if (process.env.MOMO_LIVE_SESSION_STABILITY)
		await page.evaluate(() => {
			const stability = {
				frames: 0,
				blankFrames: 0,
				paintedBlankFrames: 0,
				maxBlankPx: 0,
				jumpFrames: 0,
				maxJumpPx: 0,
				events: [] as string[],
				// Each row's last painted height by row kind, to compare with the estimates.
				heights: new Map<string, { kind: string; h: number }>(),
				running: true,
			};
			let last: Map<string, number> | null = null;
			const channel = new MessageChannel();
			// The viewport's uncovered pixels as the DOM stands now.
			const coverage = (scroller: HTMLElement, canvas: HTMLElement) => {
				const top = scroller.scrollTop;
				const bottom = Math.min(top + scroller.clientHeight, canvas.offsetHeight);
				const rows = [...(canvas.querySelector(":scope > .omp-transcript-rows") ?? canvas).children]
					.map(node => {
						const row = node as HTMLElement;
						// Rows sit at a transform (translateY, or the virtualizer's direct
						// translate3d) or at `top`.
						const y = row.style.transform
							? Number(/translate(?:Y\(|3d\([^,]+,\s*)(-?[\d.]+)px/.exec(row.style.transform)?.[1] ?? Number.NaN)
							: Number.parseFloat(row.style.top);
						const sized = { key: row.dataset.rowKey ?? "", y, h: row.offsetHeight };
						stability.heights.set(sized.key, {
							kind: `${row.dataset.transcriptKind ?? ""}${row.querySelector(".omp-user-turn") ? ":user" : ""}`,
							h: sized.h,
						});
						return sized;
					})
					.filter(row => Number.isFinite(row.y))
					.sort((a, b) => a.y - b.y);
				let covered = top;
				let blank = 0;
				let blankAt = -1;
				for (const row of rows) {
					if (row.y >= bottom) break;
					if (row.y > covered) {
						if (blankAt < 0) blankAt = covered - top;
						blank += row.y - covered;
					}
					covered = Math.max(covered, row.y + row.h);
				}
				if (covered < bottom) {
					if (blankAt < 0) blankAt = covered - top;
					blank += bottom - covered;
				}
				return { top, bottom, rows, blank, blankAt };
			};
			channel.port1.onmessage = () => {
				const scroller = document.querySelector<HTMLElement>(".omp-transcript-scroll");
				const canvas = scroller?.querySelector<HTMLElement>(".omp-transcript-canvas");
				if (scroller && canvas) {
					const { top, bottom, rows, blank, blankAt } = coverage(scroller, canvas);
					// This sample runs after a paint, but a task may have changed the DOM since
					// (a page commit whose offset lands on the next frame). Look again in a
					// frame callback queued now, which runs after the app's and right before
					// that frame paints: only a blank still there is one the reader saw.
					if (blank > 4)
						requestAnimationFrame(() => {
							if (coverage(scroller, canvas).blank > 4) stability.paintedBlankFrames++;
						});
					const visible = new Map(
						rows.filter(row => row.y + row.h > top && row.y < bottom).map(row => [row.key, row.y - top]),
					);
					let jump = 0;
					let jumpKey = "";
					if (last)
						for (const [key, screen] of visible) {
							const previous = last.get(key);
							if (previous !== undefined && previous - screen > jump) {
								jump = previous - screen;
								jumpKey = key;
							}
						}
					last = visible;
					stability.frames++;
					if (blank > 4) stability.blankFrames++;
					stability.maxBlankPx = Math.max(stability.maxBlankPx, Math.round(blank));
					if (jump > 2) stability.jumpFrames++;
					stability.maxJumpPx = Math.max(stability.maxJumpPx, Math.round(jump));
					if ((blank > 4 || jump > 2) && stability.events.length < 60)
						stability.events.push(
							`${Math.round(performance.now())} top=${Math.round(top)} rows=${rows.length}${blank > 4 ? ` blank=${Math.round(blank)}@${Math.round(blankAt)}` : ""}${jump > 2 ? ` jump=${Math.round(jump)} ${jumpKey}` : ""}`,
						);
				}
				if (stability.running) requestAnimationFrame(() => channel.port2.postMessage(0));
			};
			requestAnimationFrame(() => channel.port2.postMessage(0));
			Reflect.set(window, "__ompStability", stability);
		});
	const profileDir = process.env.MOMO_LIVE_SESSION_PROFILE;
	const cdp = profileDir ? await page.context().newCDPSession(page) : undefined;
	if (cdp) {
		await cdp.send("Profiler.enable");
		await cdp.send("Profiler.setSamplingInterval", { interval: 200 });
		await cdp.send("Profiler.start");
	}
	// MOMO_LIVE_SESSION_TRACE (a directory) writes the window's Chrome trace as
	// `<name>.trace.json`: native work (IPC decode, GC, style, layout) by task.
	// MOMO_LIVE_SESSION_TRACE_CATEGORIES adds categories (comma list), e.g.
	// `disabled-by-default-devtools.timeline.invalidationTracking` to see what restyled.
	const traceDir = process.env.MOMO_LIVE_SESSION_TRACE;
	const tracer = traceDir ? await page.context().newCDPSession(page) : undefined;
	const traceEvents: unknown[] = [];
	if (tracer) {
		tracer.on("Tracing.dataCollected", ({ value }) => traceEvents.push(...value));
		await tracer.send("Tracing.start", {
			transferMode: "ReportEvents",
			traceConfig: {
				includedCategories: [
					"toplevel",
					"ipc",
					"mojom",
					"blink",
					"devtools.timeline",
					"disabled-by-default-devtools.timeline",
					// Forced style and layout events then carry the JS stack that forced them.
					"disabled-by-default-devtools.timeline.stack",
					"v8",
					"v8.execute",
					"disabled-by-default-v8.gc",
					"disabled-by-default-v8.cpu_profiler",
					...(process.env.MOMO_LIVE_SESSION_TRACE_CATEGORIES?.split(",") ?? []),
				],
			},
		});
	}
	const before = await sample(app, page);
	await Promise.all([during?.(), page.waitForTimeout(seconds * 1000)]);
	const after = await sample(app, page);
	if (cdp && profileDir) {
		const { profile } = await cdp.send("Profiler.stop");
		await fs.mkdir(profileDir, { recursive: true });
		await fs.writeFile(path.join(profileDir, `${name}.cpuprofile`), JSON.stringify(profile));
		await cdp.detach();
	}
	if (tracer && traceDir) {
		const { promise: complete, resolve } = Promise.withResolvers<void>();
		tracer.once("Tracing.tracingComplete", () => resolve());
		await tracer.send("Tracing.end");
		await complete;
		await fs.mkdir(traceDir, { recursive: true });
		await fs.writeFile(path.join(traceDir, `${name}.trace.json`), JSON.stringify({ traceEvents }));
		await tracer.detach();
	}
	const elapsed = (after.wall - before.wall) / 1000;
	const churn = await page.evaluate(() => {
		const { churn, observer } = Reflect.get(window, "__ompChurn") as {
			churn: { rowMounts: number; rowRemounts: number; burst: number; innerElements: number; seen: Set<string> };
			observer: MutationObserver;
		};
		observer.disconnect();
		return {
			rowMounts: churn.rowMounts,
			rowRemounts: churn.rowRemounts,
			largestMountBurst: churn.burst,
			distinctRows: churn.seen.size,
			innerElements: churn.innerElements,
		};
	});
	const rafFrames = await page.evaluate(
		({ from, to }) => {
			const raf = Reflect.get(window, "__ompRaf") as { deltas: [number, number][]; running: boolean };
			raf.running = false;
			// Only intervals inside the window: the ones around it span the harness's own
			// setup and teardown (starting and flushing a trace stalls the renderer).
			const deltas = raf.deltas.filter(([at, ms]) => at >= from && at + ms <= to);
			const sorted = deltas.map(([, ms]) => ms).sort((a, b) => a - b);
			return {
				count: sorted.length,
				maxMs: Math.round(sorted.at(-1) ?? 0),
				p99Ms: Math.round(sorted[Math.floor(sorted.length * 0.99)] ?? 0),
				over33: sorted.filter(ms => ms > 34).length,
				over50: sorted.filter(ms => ms > 50).length,
				// The longest intervals, at their start (ms into the window).
				worst: [...deltas]
					.sort((a, b) => b[1] - a[1])
					.slice(0, 5)
					.map(([at, ms]) => `${Math.round(ms)}ms@${Math.round(at - from)}`),
			};
		},
		{ from: before.now, to: after.now },
	);
	const stability = await page.evaluate(() => {
		const probe = Reflect.get(window, "__ompStability") as
			| { running: boolean; heights: Map<string, { kind: string; h: number }> }
			| undefined;
		if (!probe) return undefined;
		probe.running = false;
		const { running: _running, heights, ...result } = probe;
		const byKind = Object.groupBy(heights.values(), row => row.kind);
		const sizes = Object.fromEntries(
			Object.entries(byKind).map(([kind, rows = []]) => {
				const sorted = rows.map(row => row.h).sort((a, b) => a - b);
				const at = (q: number) => sorted[Math.min(sorted.length - 1, Math.floor(q * sorted.length))];
				return [kind, `n=${sorted.length} p10=${at(0.1)} p50=${at(0.5)} p90=${at(0.9)}`];
			}),
		);
		return { ...result, sizes };
	});
	const detail = await page.evaluate(
		({ from, to }) => {
			const perf = Reflect.get(window, "__ompPerf") as Probe;
			// Commit times of row mounts, set when the window began (in-page probe state).
			const mounts = Reflect.get(window, "__ompMounts") as { at: number; rows: number }[];
			const frames = perf.frames.filter(frame => frame.at >= from && frame.at <= to);
			const longtasks = perf.longtasks.filter(task => task.at >= from && task.at <= to);
			const events = perf.events.filter(event => event.at >= from && event.at <= to);
			const scripts = new Map<string, number>();
			for (const frame of frames)
				for (const script of frame.scripts) {
					const key = `${script.invoker} ${script.fn}@${script.source}`;
					scripts.set(key, (scripts.get(key) ?? 0) + script.duration);
				}
			return {
				longFrames: frames.length,
				longFrameMs: Math.round(frames.reduce((sum, frame) => sum + frame.duration, 0)),
				blockingMs: Math.round(frames.reduce((sum, frame) => sum + frame.blocking, 0)),
				renderMs: Math.round(frames.reduce((sum, frame) => sum + frame.render, 0)),
				styleLayoutMs: Math.round(frames.reduce((sum, frame) => sum + frame.styleLayout, 0)),
				worstFrameMs: Math.round(Math.max(0, ...frames.map(frame => frame.duration))),
				worstFrames: [...frames]
					.sort((a, b) => b.duration - a.duration)
					.slice(0, 3)
					.map(frame => ({
						at: Math.round(frame.at - from),
						ms: Math.round(frame.duration),
						blocking: Math.round(frame.blocking),
						render: Math.round(frame.render),
						styleLayout: Math.round(frame.styleLayout),
						// Row slots mounted by commits inside this frame.
						rowsMounted: mounts
							.filter(mount => mount.at >= frame.at && mount.at <= frame.at + frame.duration)
							.reduce((sum, mount) => sum + mount.rows, 0),
						scripts: frame.scripts.map(
							script => `${Math.round(script.duration)}ms ${script.invoker} ${script.fn}@${script.source}`,
						),
					})),
				longtasks: longtasks.length,
				longtaskMs: longtasks.map(task => Math.round(task.duration)).sort((a, b) => b - a),
				topScripts: [...scripts]
					.sort((a, b) => b[1] - a[1])
					.slice(0, 6)
					.map(([key, ms]) => `${Math.round(ms)}ms ${key}`),
				// Input to next paint, for inputs slower than 16 ms.
				inputMaxMs: Math.round(Math.max(0, ...events.map(event => event.duration))),
				inputOver50: events.filter(event => event.duration > 50).length,
				inputWorst: [...events]
					.sort((a, b) => b.duration - a.duration)
					.slice(0, 3)
					.map(event => `${Math.round(event.duration)}ms ${event.name}@${Math.round(event.at - from)}`),
				// What keeps compositing and painting while nothing else changes.
				animations: Object.entries(
					Object.groupBy(
						document.getAnimations().filter(animation => animation.playState === "running"),
						animation => {
							const target = animation.effect instanceof KeyframeEffect ? animation.effect.target : null;
							const kind =
								animation instanceof CSSAnimation
									? animation.animationName
									: animation instanceof CSSTransition
										? `transition:${animation.transitionProperty}`
										: "script";
							const owner = target?.parentElement
								?.closest("[class*='omp-']")
								?.getAttribute("class")
								?.split(" ")[0];
							return `${kind} on ${target?.getAttribute("class")?.split(" ")[0] ?? target?.tagName ?? "?"} in ${owner ?? "?"}`;
						},
					),
				).map(([key, list]) => `${list?.length ?? 0}× ${key}`),
			};
		},
		{ from: before.now, to: after.now },
	);
	const per10 = 10 / elapsed;
	return {
		seconds: Math.round(elapsed * 10) / 10,
		rendererCpuPct: Math.round(((after.renderer - before.renderer) / elapsed) * 1000) / 10,
		shellCpuPct: Math.round(((after.shell - before.shell) / elapsed) * 1000) / 10,
		gpuCpuPct: Math.round(((after.gpu - before.gpu) / elapsed) * 1000) / 10,
		commitsPerSecond: Math.round(((after.commits - before.commits) / elapsed) * 10) / 10,
		longtasksPer10s: Math.round(detail.longtasks * per10 * 10) / 10,
		longtasks: detail.longtasks,
		longtaskMs: detail.longtaskMs,
		longFramesPer10s: Math.round(detail.longFrames * per10 * 10) / 10,
		blockingMsPer10s: Math.round(detail.blockingMs * per10),
		worstFrameMs: detail.worstFrameMs,
		worstFrames: detail.worstFrames,
		rafFrames,
		input: { maxMs: detail.inputMaxMs, over50: detail.inputOver50, worst: detail.inputWorst },
		churn,
		...(stability ? { stability } : {}),
		// Of the long frames' time: total, rAF-onward, and style/layout/paint.
		longFrameMsSplit: { total: detail.longFrameMs, render: detail.renderMs, styleLayout: detail.styleLayoutMs },
		rendererMb: Math.round(after.rendererKb / 1024),
		shellMb: Math.round(after.shellKb / 1024),
		topScripts: detail.topScripts,
		animations: detail.animations,
		// Main → renderer sends and renderer → main invokes, per channel per second
		// (to 0.01, so a 30 s poll still shows).
		ipcPerSecond: Object.fromEntries(
			Object.entries(after.ipc)
				.map(([channel, count]) => [
					channel,
					Math.round(((count - (before.ipc[channel] ?? 0)) / elapsed) * 100) / 100,
				])
				.filter(([, rate]) => Number(rate) > 0),
		),
	};
}
