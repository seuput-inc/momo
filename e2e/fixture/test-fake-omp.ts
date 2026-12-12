/**
 * Test-only fake omp: a bun script launched exactly the way the app launches
 * the real CLI (`OmpRuntime.bin` + `launchSpec`). POSIX runs the script through
 * its `env bun` shebang. Windows has no shebangs, so the fake is an `omp.cmd`
 * shim calling bun — the cmd.exe path npm's Windows install takes. The shim
 * sits in a directory with a space so the quoting of both the shim path and
 * its argv is exercised, as under `C:\Users\First Last\...`.
 *
 * The script itself only arms `DIES_WITH_TEST` and then imports the test's source from `body.ts` beside it. In one
 * file the guard would run only after every static import of the source had evaluated, and the e2e fixture's entry
 * imports modules whose top-level await never settles (`stats` waits on its child, `-p` on a hanging print), so such
 * a fake never armed it.
 */
import { execFile } from "node:child_process";
import { chmod, mkdir, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { promisify } from "node:util";
import { bunBin } from "../../scripts/test-bun";

const run = promisify(execFile);

/**
 * One line of source (CommonJS or ESM, run by Node or Bun) that ends the process running it within 2 s of this test
 * process ending, however it ends (`exitWhenGone`, scripts/vitest-orphan-guard.ts): a fake that ignores SIGTERM and
 * stdin's end outlived a killed Vitest worker under launchd for 33 hours (9 Nov 2026). It watches the test process,
 * not its own parent, so a fake the app under test started still sees only the app's stop while the test runs. Every
 * long-lived process a test starts carries it; `writeFakeOmp` adds it to every fake omp.
 */
export const DIES_WITH_TEST = `import(${JSON.stringify(new URL("../../scripts/vitest-orphan-guard.ts", import.meta.url).href)}).then(guard => guard.exitWhenGone(${process.pid}));`;

/** The policy query happens before a managed OMP session starts. */
export const OMP_CONFIG_PROBE = `if (process.argv.slice(2, 6).join(" ") === "config get disabledProviders --json") {
  console.log(JSON.stringify({key: "disabledProviders", value: ["openrouter"]}));
  process.exit(0);
}`;

/** Write `source` (TypeScript run by bun) as a fake omp under `dir`; returns the bin path. */
export async function writeFakeOmp(dir: string, source: string): Promise<string> {
	const binDir = join(dir, "fake omp");
	await mkdir(binDir, { recursive: true });
	await writeFile(join(binDir, "body.ts"), source);
	const entry = `${OMP_CONFIG_PROBE}
await ${DIES_WITH_TEST}\nawait import("./body.ts");\n`;
	const script = join(binDir, "omp.ts");
	if (process.platform !== "win32") {
		await writeFile(script, `#!/usr/bin/env bun\n${entry}`);
		await chmod(script, 0o755);
		return script;
	}
	await writeFile(script, entry);
	const shim = join(binDir, "omp.cmd");
	await writeFile(shim, `@bun "${script}" %*\r\n`);
	return shim;
}

/** A managed session's final config is unique per launch; the arguments before it are comparable. */
export function isolatedOmpArgs(args: string[]): string[] {
	const [flag, file] = args.slice(-2);
	if (flag !== "--config" || !/momo-omp-policy-[^/\\]+\.yml$/.test(file ?? "")) {
		throw new Error("Expected the isolated account provider policy as the final OMP config");
	}
	return args.slice(0, -2);
}

/**
 * Write `source` (TypeScript run by bun) as an executable named `name` under `dir`; returns its path. POSIX runs it
 * through its `env bun` shebang. Windows starts neither a shebang script nor, from Rust's `Command` or a spawn without
 * a shell, a `.cmd`, so there it is compiled to `<name>.exe` (a ~90 MB bun runtime, a few seconds), as a real gh or
 * agent-desktop is an exe.
 */
export async function writeFakeBin(dir: string, name: string, source: string): Promise<string> {
	if (process.platform !== "win32") {
		const bin = join(dir, name);
		await writeFile(bin, `#!/usr/bin/env bun\n${source}`);
		await chmod(bin, 0o755);
		return bin;
	}
	const script = join(dir, `${name}.ts`);
	await writeFile(script, source);
	const exe = join(dir, `${name}.exe`);
	// Never `execFileSync`: the compile takes seconds on a loaded Windows runner, and a worker blocked that long misses
	// vitest's `onTaskUpdate` call (an unhandled "Timeout calling onTaskUpdate" fails the whole run).
	await run(bunBin(), ["build", "--compile", script, "--outfile", exe]);
	return exe;
}

/**
 * Fake omp source that answers every RPC command with success, as stock does: a tab reads `ready` only once its omp
 * answered (sidecar.ts `#answered`), so a fake that never answers stays `starting`. Keeps stdin open.
 */
export const ANSWERS_COMMANDS =
	'import("node:readline").then(({ createInterface }) => createInterface({ input: process.stdin }).on("line", line => { const command = JSON.parse(line); process.stdout.write(JSON.stringify({ type: "response", id: command.id, command: command.type, success: true, data: {} }) + "\\n"); }));';

/**
 * Windows refuses to delete a directory that is still some process's cwd or
 * holds an open file; a just-killed child may need a moment to release it.
 */
export const RM_TEMP = { recursive: true, force: true, maxRetries: 20, retryDelay: 50 } as const;

/**
 * Whether the omp that ran as `pid` still runs, `exitedAt` (ms since the epoch) being a moment it had already ended by:
 * its own last log line, or the clock right after its stop was reported. A pid that answers `kill(pid, 0)` is not
 * enough on Windows, which hands a freed pid to the next process created, within a second (the suite creates many a
 * second: cmd.exe, conhost.exe, bun.exe of the tests beside it; the sidecar stop test failed on CI with the omp's pid
 * held by another test's conhost.exe or bun.exe, gone 0.2 to 0.4 s later). A process that started before `exitedAt`
 * is the omp; one that started after it is a stranger on a reused pid.
 */
export async function ompRuns(pid: number, exitedAt: number): Promise<boolean> {
	const alive = () => {
		try {
			process.kill(pid, 0);
			return true;
		} catch {
			return false;
		}
	};
	if (!alive()) return false;
	if (process.platform !== "win32") return true;
	const { stdout } = await run(
		"powershell.exe",
		[
			"-NoProfile",
			"-NonInteractive",
			"-Command",
			`Get-Process -Id ${pid} -ErrorAction SilentlyContinue | ForEach-Object { ([DateTimeOffset]$_.StartTime).ToUnixTimeMilliseconds() }`,
		],
		{ windowsHide: true },
	).catch(() => ({ stdout: "" }));
	const startedAt = Number.parseInt(stdout.trim(), 10);
	// No start time: the process ended meanwhile (gone), or its start time cannot be read (still counts as running).
	return Number.isNaN(startedAt) ? alive() : startedAt < exitedAt;
}
