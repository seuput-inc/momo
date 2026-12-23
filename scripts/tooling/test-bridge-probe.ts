import assert from "node:assert/strict";
import { execFile, spawnSync } from "node:child_process";
import { chmodSync, cpSync, existsSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { homedir, tmpdir } from "node:os";
import { join, relative, resolve } from "node:path";
import { promisify } from "node:util";
import { processAlive } from "../process-alive";
import { bunBin } from "../test-bun";

/** Bun's launcher for the global omp (`omp.exe` on Windows); a stock-pinned test skips when it is not installed. */
export const INSTALLED_OMP = join(homedir(), ".bun", "bin", process.platform === "win32" ? "omp.exe" : "omp");
const stockScope = join(homedir(), ".bun", "install", "global", "node_modules", "@oh-my-pi");
const stockCli = join(stockScope, "pi-coding-agent", "dist", "cli.js");

/** The installed omp's `@oh-my-pi/<pkg>/src/<file>`, or null without omp or that file (a stock-pinned test skips). */
export function stockSource(pkg: string, file: string): string | null {
	const full = join(stockScope, pkg, "src", file);
	return existsSync(full) ? full : null;
}

/** Runs `script` in Bun, which loads stock's TypeScript as omp does, and parses the JSON line it prints. */
export function runStock<T>(script: string): T {
	const ran = spawnSync(bunBin(), ["-e", script], { encoding: "utf8", timeout: 60_000 });
	if (ran.status !== 0) throw new Error(`stock probe failed: ${ran.stderr || ran.error}`);
	return JSON.parse(ran.stdout) as T;
}

/**
 * What a test starts to run the installed omp: `spawn(OMP_COMMAND.file, [...OMP_COMMAND.args, ...omp's own args])`.
 * On Windows Bun's `omp.exe` is a launcher that runs `bun <package>/dist/cli.js` as its own child and relays its
 * stdio, so a signal to it (`child.kill`) ends only the launcher: omp then reads its stdin's end and stops gracefully
 * (a `session_exit` "normal" in the journal of a test that meant a crash) and keeps its folders open past the test's
 * cleanup. The product stops the whole tree (`taskkill /T`, sidecar.ts), so a test starts omp itself there.
 */
export const OMP_COMMAND: { file: string; args: readonly string[] } =
	process.platform === "win32" && existsSync(stockCli)
		? { file: bunBin(), args: [stockCli] }
		: { file: INSTALLED_OMP, args: [] };

/**
 * `PI_CONFIG_DIR` naming `folder` for an omp whose home folder is `home`. Stock joins the value to the home folder
 * (pi-utils dirs.ts `getBaseConfigRoot`), so an absolute path fails on Windows (`C:\Users\x\C:\…`) and lands under
 * home on macOS. An empty value would mean stock's `.omp`, hence `.` for the home folder itself.
 */
export function configDirName(folder: string, home = homedir()): string {
	return relative(home, folder) || ".";
}

/** A stock fixture inherits the executable search path, not accounts, daemon endpoints or Bun caches. */
export function stockFixtureEnv(home: string): NodeJS.ProcessEnv {
	return {
		PATH: process.env.PATH,
		SystemRoot: process.env.SystemRoot,
		ComSpec: process.env.ComSpec,
		PATHEXT: process.env.PATHEXT,
		HOME: home,
		USERPROFILE: home,
		APPDATA: join(home, "AppData", "Roaming"),
		LOCALAPPDATA: join(home, "AppData", "Local"),
		TMP: tmpdir(),
		TEMP: tmpdir(),
		TMPDIR: tmpdir(),
		PI_CONFIG_DIR: ".",
		PI_CODING_AGENT_DIR: join(home, "agent"),
		OMP_DAEMON_DIR: join(home, "run", "daemon"),
		OMP_DAEMON_IDLE_GRACE_MS: "0",
		OMP_DAEMON_IDLE_EXIT_GRACE_MS: "0",
		AWS_EC2_METADATA_DISABLED: "true",
		OTEL_SDK_DISABLED: "true",
	};
}

export const DAEMON_COMMAND_MS = 30_000;
const psArgs = [...OMP_COMMAND.args, "ps", "--json"];
function daemonOptions(folder: string, privateEnv?: NodeJS.ProcessEnv) {
	return {
		env: {
			...(privateEnv ?? process.env),
			PI_CONFIG_DIR: configDirName(folder, privateEnv?.[process.platform === "win32" ? "USERPROFILE" : "HOME"]),
		},
		cwd: privateEnv ? folder : undefined,
		encoding: "utf8" as const,
		timeout: DAEMON_COMMAND_MS,
	};
}

function daemonPid(stdout: string): number | undefined {
	const report: unknown = JSON.parse(stdout);
	const daemon = report && typeof report === "object" && "daemon" in report ? report.daemon : undefined;
	const pid = daemon && typeof daemon === "object" && "pid" in daemon ? daemon.pid : undefined;
	return typeof pid === "number" && Number.isSafeInteger(pid) && pid > 0 ? pid : undefined;
}

const taskkillArgs = (pid: number) => ["/T", "/F", "/PID", String(pid)];

/** omp 19's daemon outlives the session and keeps the test's folders busy on Windows. Older omps report no daemon. */
export function stopOmpDaemon(folder: string, privateEnv?: NodeJS.ProcessEnv): number | undefined {
	const ps = spawnSync(OMP_COMMAND.file, psArgs, daemonOptions(folder, privateEnv));
	let pid: number | undefined;
	try {
		pid = daemonPid(ps.stdout);
		if (pid === undefined) return;
		if (process.platform === "win32") spawnSync("taskkill", taskkillArgs(pid), { timeout: DAEMON_COMMAND_MS });
		else process.kill(pid);
	} catch {
		// Best effort for synchronous probes.
	}
	return pid;
}

/** Let concurrent restore tests keep draining RPC and child exits while this folder's `omp ps` starts. */
export async function requestDaemonStop(folder: string): Promise<number | undefined> {
	const run = promisify(execFile);
	let pid: number | undefined;
	try {
		const { stdout } = await run(OMP_COMMAND.file, psArgs, daemonOptions(folder));
		pid = daemonPid(stdout);
	} catch (error) {
		// Older omp versions may lack ps. Keep cleaning the folders without logging command output.
		let reason = error instanceof Error ? error.name : "unknown error";
		if (error instanceof SyntaxError) reason = "invalid JSON";
		else if (error instanceof Error && "signal" in error && error.signal) reason = `signal ${error.signal}`;
		else if (error instanceof Error && "code" in error) reason = `code ${error.code}`;
		console.warn(`omp ps --json failed (${reason}), continuing folder cleanup`);
		return;
	}
	if (pid === undefined) return;
	try {
		if (process.platform === "win32") await run("taskkill", taskkillArgs(pid), { timeout: DAEMON_COMMAND_MS });
		else process.kill(pid);
	} catch (error) {
		// The daemon may have exited between ps and taskkill.
		if (processAlive(pid)) throw error;
	}
	return pid;
}

/**
 * Takes every AWS credential source out of `env`, an environment a test hands the installed omp as "no provider but
 * the fake key it adds". Stock counts Amazon Bedrock as signed in on any host that has one (pi-ai
 * `registry/aws.ts` `hasAwsCredentialSource`): `AWS_*` keys, the shared files under the home folder and, on an EC2
 * instance, its instance role, which it finds by the machine's DMI ids (`isEc2Host`). CI's runners are sometimes
 * hosted on AWS ("Cloud: AWS" in the job log), where a probe's smol role then resolved to `amazon-bedrock/…` and
 * `accounts.signedIn` read true (run 43366738799, attempt 1). `AWS_EC2_METADATA_DISABLED` is stock's own switch for
 * the instance role; the shared files are pointed into `folder`, where none exist.
 */
export function withoutAwsCredentials(env: Record<string, string | undefined>, folder: string): void {
	for (const key of Object.keys(env)) {
		if (key.startsWith("AWS_")) Reflect.deleteProperty(env, key);
	}
	env.AWS_EC2_METADATA_DISABLED = "true";
	env.AWS_SHARED_CREDENTIALS_FILE = join(folder, "no-aws-credentials");
	env.AWS_CONFIG_FILE = join(folder, "no-aws-config");
}

/**
 * Runs `source` as a bridge extension (beside a copy of resources/gui-bridge, so `./settings` imports resolve) on
 * the installed omp in an empty private agent dir, and returns the JSON it prints to stderr as `<name>=…`.
 * `OPENAI_API_KEY` is the only credential unless `env` adds one: it gives the catalog models, nothing is prompted
 * and no user data is read.
 */
export function runBridgeProbe(
	source: string,
	name: string,
	env: Record<string, string> = {},
): Record<string, unknown> {
	const isolated = mkdtempSync(join(tmpdir(), "momo-roles-"));
	chmodSync(isolated, 0o700);
	try {
		cpSync(resolve("resources/gui-bridge"), join(isolated, "bridge"), { recursive: true });
		const extension = join(isolated, "bridge", "model-roles-probe.ts");
		writeFileSync(extension, source);
		const spawnEnv: Record<string, string | undefined> = {
			...process.env,
			PI_CODING_AGENT_DIR: isolated,
			PI_CONFIG_DIR: configDirName(isolated),
			OMP_PROFILE: "",
			PI_PROFILE: "",
			OPENAI_API_KEY: "probe-not-a-real-key",
			...env,
		};
		const credentials = ["ANTHROPIC_API_KEY", "ANTHROPIC_OAUTH_TOKEN", "CLAUDE_CODE_OAUTH_TOKEN"];
		for (const key of [...credentials, "OPENROUTER_API_KEY", "TYPESAFE_API_KEY"]) {
			if (!(key in env)) Reflect.deleteProperty(spawnEnv, key);
		}
		withoutAwsCredentials(spawnEnv, isolated);
		const result = spawnSync(
			OMP_COMMAND.file,
			[
				...OMP_COMMAND.args,
				"--mode",
				"rpc",
				"--no-session",
				"--no-extensions",
				"--no-skills",
				"--no-rules",
				"-e",
				extension,
			],
			{ env: spawnEnv, encoding: "utf8", timeout: 120_000, maxBuffer: 4 * 1024 * 1024, input: "" },
		);
		const line = result.stderr.split("\n").find(value => value.startsWith(name));
		assert.match(line ?? "", new RegExp(`^${name}=`), result.stderr.slice(-2500));
		return JSON.parse(line?.slice(name.length + 1) ?? "{}") as Record<string, unknown>;
	} finally {
		rmSync(isolated, { recursive: true, force: true });
	}
}
