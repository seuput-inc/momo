import * as fs from "node:fs/promises";
import * as path from "node:path";
import { StockHelper } from "../stock-helper";

/**
 * The real terminal worker and scrollback with a PTY that records launches and kills instead of starting shells; with
 * `realShell` (POSIX) each terminal is a real `/bin/sh` on pipes, started in its folder, so its working folder can be
 * read by its pid as a PTY's shell's is (T01). `env` replaces the test's own environment as the worker's.
 */
export async function terminalTestHelper(
	dir: string,
	options: { realShell?: boolean; env?: NodeJS.ProcessEnv } = {},
): Promise<StockHelper> {
	const bridge = path.resolve("resources/gui-bridge");
	const natives = path.join(dir, "node_modules/@oh-my-pi/pi-natives");
	await fs.mkdir(natives, { recursive: true });
	await fs.writeFile(path.join(dir, "package.json"), "{}");
	await fs.writeFile(path.join(natives, "package.json"), JSON.stringify({ main: "index.js" }));
	const realShell = `import { spawn } from "node:child_process";
export class PtySession {
	startArgv({ cwd, env }, emit) {
		this.child = spawn("/bin/sh", [], { cwd, env: { PATH: env.PATH ?? process.env.PATH ?? "/usr/bin:/bin" } });
		this.child.stdout.on("data", data => emit(null, data.toString()));
		this.child.stderr.on("data", data => emit(null, data.toString()));
		queueMicrotask(() => emit(null, ""));
		return new Promise(resolve => this.child.on("exit", code => resolve(code === null ? {} : { exitCode: code })));
	}
	pid() { return this.child?.pid ?? null; }
	write(text) { this.child.stdin.write(text); }
	resize() {}
	kill() { this.child.kill(); }
}`;
	await fs.writeFile(
		path.join(natives, "index.js"),
		options.realShell
			? realShell
			: `import { appendFileSync } from "node:fs";
export class PtySession {
	startArgv({ application, args, cwd, cols, rows, env }, emit) {
		this.emit = emit;
		// A shell's first output, however empty: input written after it is not held for the shell (D90).
		queueMicrotask(() => emit(null, ""));
		if (env.STOCK_TEST_LAUNCH_LOG) {
			appendFileSync(env.STOCK_TEST_LAUNCH_LOG, JSON.stringify({ application, args, cwd, cols, rows }) + "\\n");
		}
		return new Promise(() => {});
	}
	write(text) { this.emit(null, text); }
	resize() {}
	kill() { appendFileSync(${JSON.stringify(path.join(dir, "kills"))}, "x"); }
}`,
	);
	return new StockHelper(bridge, {
		launch: async () => ({
			bin: "bun",
			args: [path.join(bridge, "stock-helper/host.ts"), "terminals"],
			env: {
				...(options.env ?? process.env),
				OMP_PACKAGE_ROOT: dir,
				// Node keeps the first sorted spelling when a Windows environment also contains ComSpec.
				[process.platform === "win32" ? "COMSPEC" : "SHELL"]: path.join(dir, "worker-default"),
			},
		}),
	});
}
