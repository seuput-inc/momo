/** Serve the renderer with HMR and restart Tauri when the preload changes. */
import { type ChildProcess, spawn } from "node:child_process";
import { once } from "node:events";
import * as os from "node:os";
import * as path from "node:path";
import { resolveConfig } from "electron-vite";
import { build, createServer, type InlineConfig, mergeConfig, type Plugin } from "vite";
import { ensureNative } from "./build-native";
import { buildTauri, checkTauri, REPO_ROOT, stagedDir } from "./build-tauri";

/** How long a restart waits for the old host and its Node to let go of the profile. */
const STOP_GRACE_MS = 10_000;

function log(message: string): void {
	console.log(`[dev] ${message}`);
}

async function stagedHost(): Promise<string> {
	try {
		checkTauri();
	} catch (error) {
		log(`building the Tauri host: ${error instanceof Error ? error.message : String(error)}`);
		await buildTauri();
	}
	return path.join(stagedDir(), process.platform === "win32" ? "momo-shell.exe" : "momo-shell");
}

function devProfile(): string {
	const appData =
		process.platform === "win32"
			? (process.env.APPDATA ?? path.join(os.homedir(), "AppData", "Roaming"))
			: path.join(os.homedir(), "Library", "Application Support");
	return path.join(appData, "momo-dev");
}

/**
 * Builds `config` in watch mode; resolves after the first successful build, then calls `rebuilt` after each later one.
 * Rollup also calls `closeBundle` after a failed build, with the error, which leaves the app running on the last good
 * output. It runs after `writeBundle`, where the preload config writes `tauri.js`.
 */
function watchBuild(config: InlineConfig, rebuilt: () => void): Promise<void> {
	const { promise, resolve, reject } = Promise.withResolvers<void>();
	let first = true;
	const built: Plugin = {
		name: "momo:dev-built",
		closeBundle(error) {
			if (error) return;
			if (first) {
				first = false;
				resolve();
			} else rebuilt();
		},
	};
	build(mergeConfig(config, { plugins: [built] })).catch(reject);
	return promise;
}

ensureNative();
const hostExe = await stagedHost();

process.env.NODE_ENV_ELECTRON_VITE = "development";
const { config } = await resolveConfig({ build: { watch: {} } }, "serve", "development");
if (!config?.preload || !config.renderer) throw new Error("electron.vite.config.ts needs preload and renderer");

const server = await createServer(config.renderer);
await server.listen();
const rendererUrl = server.resolvedUrls?.local[0];
if (!rendererUrl) throw new Error("Vite's dev server reported no local URL");
server.printUrls();

const args = process.argv.slice(2);
if (!args.some(arg => arg === "--user-data-dir" || arg.startsWith("--user-data-dir="))) {
	args.unshift(`--user-data-dir=${devProfile()}`);
}
const env: NodeJS.ProcessEnv = {
	...process.env,
	ELECTRON_RENDERER_URL: rendererUrl,
	MOMO_APP_DIR: REPO_ROOT,
};
let host: ChildProcess | undefined;
let restarts = Promise.resolve();

function startHost(): void {
	// Piped, not inherited: Node inherits the host's stdout and stderr, so their end means both have exited.
	const child = spawn(hostExe, args, { env, stdio: ["ignore", "pipe", "pipe"] });
	child.stdout?.pipe(process.stdout);
	child.stderr?.pipe(process.stderr);
	child.once("exit", code => {
		if (host !== child) return;
		log(`the app exited (${code ?? "signal"})`);
		process.exit(code ?? 0);
	});
	host = child;
}

function restartHost(why: string): void {
	restarts = restarts.then(async () => {
		log(`${why}: restarting the app`);
		const old = host;
		host = undefined;
		if (old && old.exitCode === null && old.signalCode === null) {
			const closed = once(old, "close");
			old.kill();
			await Promise.race([closed, Bun.sleep(STOP_GRACE_MS)]);
		}
		startHost();
	});
}

await watchBuild(config.preload, () => restartHost("preload rebuilt"));
log(`starting ${path.relative(REPO_ROOT, hostExe)} ${args.join(" ")}`);
startHost();
