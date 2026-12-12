import type { ElectronApplication } from "playwright";

async function browserSession(app: ElectronApplication) {
	const browser = app.context().browser();
	if (!browser) throw new Error("Missing WebView2 browser connection");
	return browser.newBrowserCDPSession();
}

export async function gpuStatus(app: ElectronApplication) {
	const session = await browserSession(app);
	try {
		const { gpu } = await session.send("SystemInfo.getInfo");
		const value = gpu.featureStatus?.gpu_compositing;
		if (typeof value !== "string") throw new Error("WebView2 did not report its compositor");
		return value;
	} finally {
		await session.detach();
	}
}

/** CDP reports cumulative CPU seconds for each process. Measure the same PIDs over the actual interval. */
export async function cpu(app: ElectronApplication, ms: number) {
	const session = await browserSession(app);
	try {
		const sample = async () => (await session.send("SystemInfo.getProcessInfo")).processInfo;
		const before = new Map((await sample()).map(row => [row.id, row.cpuTime]));
		const start = performance.now();
		await new Promise(resolve => setTimeout(resolve, ms));
		const after = await sample();
		const elapsed = (performance.now() - start) / 1000;
		const sum = (type: string) => {
			const rows = after.filter(row => row.type.toLowerCase() === type && before.has(row.id));
			if (!rows.length) throw new Error(`No stable WebView2 ${type} process`);
			return (rows.reduce((total, row) => total + row.cpuTime - (before.get(row.id) ?? 0), 0) * 100) / elapsed;
		};
		return { renderer: sum("renderer"), gpu: sum("gpu") };
	} finally {
		await session.detach();
	}
}

import { execFile } from "node:child_process";
import { promisify } from "node:util";

const run = promisify(execFile);

/** Restrict OS measurements to the shell and the WebView2 processes named by this CDP connection. */
export async function processMetrics(app: ElectronApplication) {
	const session = await browserSession(app);
	try {
		const { processInfo } = await session.send("SystemInfo.getProcessInfo");
		const types = new Map<number, string>();
		const pid = app.process().pid;
		if (!pid) throw new Error("Shell exited");
		types.set(pid, "Browser");
		for (const p of processInfo) {
			const role = p.type.toLowerCase();
			if (role === "renderer" || role === "gpu") types.set(p.id, role === "renderer" ? "Tab" : "GPU");
		}
		const ids = [...types.keys()].join(",");
		const { stdout } = await run(
			"powershell.exe",
			[
				"-NoProfile",
				"-NonInteractive",
				"-Command",
				`Get-Process -Id ${ids} -ErrorAction SilentlyContinue | Select-Object Id,CPU,WorkingSet64 | ConvertTo-Json -Compress`,
			],
			{ windowsHide: true },
		);
		const rows = [JSON.parse(stdout)].flat() as { Id: number; CPU: number; WorkingSet64: number }[];
		if (!rows.some(r => types.get(r.Id) === "Tab") || !rows.some(r => r.Id === pid))
			throw new Error("Missing WebView2 renderer or shell sample");
		return rows.map(r => ({
			type: types.get(r.Id),
			cpu: { cumulativeCPUUsage: r.CPU },
			memory: { workingSetSize: r.WorkingSet64 / 1024 },
		}));
	} finally {
		await session.detach();
	}
}
export async function rendererMemory(app: ElectronApplication) {
	return (await processMetrics(app))
		.filter(p => p.type === "Tab")
		.reduce((sum, p) => sum + p.memory.workingSetSize, 0);
}
