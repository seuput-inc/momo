/**
 * Real install check for this machine's automatic setup (the core's `tools` instance):
 * runs the actual Bun installer, (on Windows) Git for Windows' PortableGit
 * when no Git for Windows is found, and `bun install -g @oh-my-pi/pi-coding-agent`
 * through the core's setup and supervisor, inside a throwaway
 * HOME/USERPROFILE and BUN_INSTALL. It then checks that omp is detected at or
 * above MIN_OMP_VERSION, and on Windows that the core's spawn PATH picked up
 * Bun from the registry and that stock omp's shell resolves to Git Bash, not
 * cmd.exe. Only the required items run; the temp dir is deleted afterwards.
 *
 *   bun scripts/setup-install-check.ts                     # macOS or Windows
 *   bun scripts/setup-install-check.ts --hide-system-git   # Windows: ignore a preinstalled Git for Windows
 *
 * Bun reads the home directory once at startup, so the check itself runs in a
 * child started with the isolated environment; the core it starts inherits it
 * and computes setup's environment from it (`tools/env.rs`). `--hide-system-git`
 * points Program Files at an empty folder and names the real ones to the core
 * (`MOMO_TEST_HIDE_SYSTEM_GIT`): it drops their Git from the registry's PATH and
 * hands installers the real folders back. ci.yml's manual `install_check`
 * job runs it on windows-latest.
 */
import { spawnSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, realpathSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { stopCore } from "../src/main/core/process";
import {
	MIN_OMP_VERSION,
	refreshSystemOmp,
	resolveOmp,
	spawnEnvOver,
	systemOmp,
	TESTED_OMP_VERSION,
} from "../src/main/omp-runtime";
import { bunInstallDir, managedToolsDir, setupPlatform } from "../src/main/setup/paths";
import type { SetupState } from "../src/shared/setup";
import { isNewer } from "../src/shared/version";
import { electronOutside } from "./electron-outside";

const ROOT_ENV = "MOMO_INSTALL_CHECK_ROOT";
/** The core's switch (`tools/env.rs` `HIDE_SYSTEM_GIT`): the real Program Files folders, by variable name. */
const HIDE_SYSTEM_GIT_ENV = "MOMO_TEST_HIDE_SYSTEM_GIT";

const platform = setupPlatform();
if (platform === "other") throw new Error("setup runs on macOS and Windows only");
const windows = platform === "win32";
const hideSystemGit = process.argv.includes("--hide-system-git");

/** Parent: build the isolated environment, run the check in a child, delete everything. */
function orchestrate(): number {
	// The long form: Windows' %TEMP% can be an 8.3 name (C:\Users\RUNNER~1\…) while omp resolves to the long one.
	const root = realpathSync.native(mkdtempSync(join(tmpdir(), "momo-install-check-")));
	const home = join(root, "home");
	mkdirSync(home, { recursive: true });
	const env: NodeJS.ProcessEnv = {
		...process.env,
		[ROOT_ENV]: root,
		HOME: home,
		USERPROFILE: home,
		BUN_INSTALL: join(home, ".bun"),
	};
	Reflect.deleteProperty(env, "MOMO_OMP");
	if (windows) {
		env.LOCALAPPDATA = join(home, "AppData", "Local");
		env.APPDATA = join(home, "AppData", "Roaming");
		// Drop every Bun/omp the runner already has (setup-bun, npm globals). A copied env is a plain object: the
		// runner's `Path` is read and replaced case-insensitively, never left beside a second, filtered `PATH`.
		const pathKeys = Object.keys(env).filter(key => key.toUpperCase() === "PATH");
		const inherited = pathKeys.map(key => env[key] ?? "").find(Boolean) ?? "";
		for (const key of pathKeys) Reflect.deleteProperty(env, key);
		env.PATH = inherited
			.split(";")
			.filter(entry => !/[\\/]\.?bun([\\/]|$)|setup-bun|[\\/]npm$/i.test(entry))
			.filter(entry => !hideSystemGit || !/[\\/]Git[\\/]/i.test(entry))
			.join(";");
		if (hideSystemGit) {
			env[HIDE_SYSTEM_GIT_ENV] = JSON.stringify({
				ProgramFiles: process.env.ProgramFiles,
				"ProgramFiles(x86)": process.env["ProgramFiles(x86)"],
			});
			for (const key of ["ProgramFiles", "ProgramFiles(x86)", "ProgramW6432"]) env[key] = join(root, "no-git");
		}
	} else {
		env.PATH = "/usr/bin:/bin:/usr/sbin:/sbin";
	}
	try {
		const child = spawnSync(process.execPath, [import.meta.path, ...process.argv.slice(2)], {
			env,
			stdio: "inherit",
		});
		return child.status ?? 1;
	} finally {
		rmSync(root, { recursive: true, force: true, maxRetries: 20, retryDelay: 100 });
		console.log(`Removed ${root}`);
	}
}

function fail(message: string): never {
	throw new Error(message);
}

/** Child: HOME, USERPROFILE, BUN_INSTALL and PATH are already the isolated ones. */
async function check(root: string): Promise<void> {
	const home = process.env.HOME ?? fail("HOME is unset");
	// Installers need the system's own tools (Bun's install.ps1 runs curl.exe).
	if (windows && !/[\\/]system32[\\/]?(;|$)/i.test(process.env.PATH ?? ""))
		fail(`System32 is not on PATH: ${process.env.PATH}`);
	const toolsDir = managedToolsDir(platform, process.env, home, join(root, "userData"));
	const states: SetupState[] = [];
	const printed = new Map<string, number>();
	electronOutside(join(root, "userData"), "0.0.0-install-check");
	// Dynamic: the client links runtime-log's `electron` import, which only resolves once electronOutside ran.
	const { ToolsClient } = await import("../src/main/tools/client");
	const client = new ToolsClient({
		opts: {
			platform,
			arch: process.arch,
			toolsDir,
			userData: join(root, "userData"),
			appVersion: "0.0.0-install-check",
			testedOmp: TESTED_OMP_VERSION,
			automatic: false,
			scheduled: { omp: false, cli: false, ext: false },
			systemRoot: process.env.SystemRoot || "C:\\Windows",
			bunInstall: bunInstallDir(process.env, home),
			cwd: process.cwd(),
		},
		asks: {
			ompResolution: fresh => (fresh ? refreshSystemOmp() : systemOmp()),
			ompReady: () => console.log("\n→ omp ready"),
			firstTab: async () => {},
			releaseHelpers: async () => {},
			resume: async () => {},
			applyExtensionUpdate: () => {},
			notify: () => {},
			stock: async () => null,
			workspaceDirs: () => [],
		},
		onState: (part, state) => {
			if (part !== "setup") return;
			const setup = state as SetupState;
			states.push(setup);
			for (const item of setup.items) {
				const seen = printed.get(item.id) ?? 0;
				if (item.output.length > seen) process.stdout.write(item.output.slice(seen));
				printed.set(item.id, item.output.length);
			}
		},
	});
	const started = performance.now();
	await client.setupRetry("omp");
	const state = client.state().setup;
	console.log(`\nSetup finished in ${((performance.now() - started) / 1000).toFixed(1)} s`);
	for (const item of state.items.filter(entry => entry.required)) {
		const failure = item.failure ? ` ${JSON.stringify(item.failure)}` : "";
		console.log(`  ${item.id}: ${item.phase} ${JSON.stringify(item.presence)}${failure}`);
	}
	const ran = new Set(
		states.flatMap(entry => entry.items.filter(item => item.phase === "running").map(item => item.id)),
	);
	console.log(`  installed by the runner: ${[...ran].join(", ") || "nothing"}`);
	if (!ran.has("bun") || !ran.has("omp")) fail("the runner did not install both Bun and omp");
	if (!state.ompReady) fail("omp is not detected after setup");
	if (ran.has("git")) {
		// Main downloads PortableGit itself: the screen must have shown its bytes against the announced size.
		const seen = states.flatMap(entry => {
			const download = entry.items.find(item => item.id === "git")?.progress?.download;
			return download?.total ? [download] : [];
		});
		const received = new Set(seen.map(download => download.received));
		if (received.size < 2) fail("the PortableGit download reported no byte progress against its size");
		const total = seen[0]?.total ?? 0;
		console.log(
			`✓ PortableGit download progress: ${received.size} updates, up to ${Math.max(...received)} of ${total} bytes`,
		);
	}

	const omp = await resolveOmp();
	if (!omp.ok) fail(`omp resolution failed: ${omp.error}`);
	if (!omp.runtime.bin.startsWith(home)) fail(`omp resolved outside the temp profile: ${omp.runtime.bin}`);
	if (isNewer(MIN_OMP_VERSION, omp.runtime.version)) {
		fail(`omp ${omp.runtime.version} is below ${MIN_OMP_VERSION}`);
	}
	const version = await omp.runtime.run(["--version"]);
	console.log(`✓ ${omp.runtime.bin} --version → ${version.stdout.trim()} (minimum ${MIN_OMP_VERSION})`);

	if (windows) {
		const bunBin = join(bunInstallDir(process.env, home), "bin");
		const spawnPathNow = (await spawnEnvOver()).PATH ?? "";
		if (!spawnPathNow.toLowerCase().includes(bunBin.toLowerCase())) {
			fail(`the core's spawn PATH did not pick up ${bunBin} from the registry: ${spawnPathNow}`);
		}
		console.log(`✓ the core's spawn PATH has the registry's ${bunBin}`);
		const procmgr = join(
			bunInstallDir(process.env, home),
			"install",
			"global",
			"node_modules",
			"@oh-my-pi",
			"pi-utils",
			"src",
			"procmgr.ts",
		);
		if (!existsSync(procmgr)) fail(`stock procmgr not found at ${procmgr}`);
		const script = `import { resolveWindowsShell } from ${JSON.stringify(procmgr)};\nconsole.log(resolveWindowsShell(process.env));`;
		// As main spawns omp: the core's whole spawn environment (its PATH, the managed Git's GIT_INSTALL_ROOT) over
		// this process's own variables, Program Files still hidden (the core keeps main's, `keep_hidden`).
		const env = { ...process.env, ...(await spawnEnvOver(undefined, true)) };
		const shell = spawnSync(process.execPath, ["-e", script], { encoding: "utf8", env }).stdout.trim();
		console.log(`  stock omp's shell → ${shell}`);
		if (!/bash\.exe$/i.test(shell)) fail(`omp's shell resolves to ${shell}, not Git Bash`);
		if (hideSystemGit && !shell.toLowerCase().startsWith(toolsDir.toLowerCase())) {
			fail(`omp's shell is not the managed PortableGit: ${shell}`);
		}
		console.log("✓ omp's shell is Git Bash");
	}
	// Closed last: the spawn environment above is the open tools instance's (managed tools, the registry read after
	// the installs); a core started again would answer neither.
	client.close();
	await stopCore();
	console.log("\n✓ install check passed");
}

const childRoot = process.env[ROOT_ENV];
if (childRoot) {
	try {
		await check(childRoot);
		// The tools client leaves a handle open after stopCore (CI run 45516956238: "install check passed", then the
		// child ran on until the job's timeout), and the parent's spawnSync waits for this child.
		process.exit(0);
	} catch (error) {
		console.error(`\n✗ ${error instanceof Error ? error.message : String(error)}`);
		process.exit(1);
	}
} else {
	process.exit(orchestrate());
}
