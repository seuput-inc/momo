/** The Preview specs own an isolated stock omp. Their fake exchanges only relay calls with its GUI bridge. */
import { spawn } from "node:child_process";
import { mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import { homedir, tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { createInterface } from "node:readline";
import { processesBelow, waitForProcessesToExit } from "../process-tree";
import { newBridgeAddress, removeBridgeAddress } from "./bridge";

export const stockModules = join(homedir(), ".bun", "install", "global", "node_modules");
// Start the package itself so the process the fixture stops on Windows is omp, not the omp.exe launcher.
export const stockCli = join(stockModules, "@oh-my-pi", "pi-coding-agent", "dist", "cli.js");

export async function startStockBrowserSession() {
	const home = await mkdtemp(join(tmpdir(), "omp-relay-"));
	const agent = join(home, "agent");
	await mkdir(agent, { mode: 0o700 });
	await writeFile(
		join(agent, "models.yml"),
		"providers:\n  fixture:\n    baseUrl: http://127.0.0.1:9/v1\n    api: openai-completions\n    apiKey: unused\n    models:\n      - id: idle\n",
	);
	const address = newBridgeAddress();
	const child = spawn(
		"bun",
		[
			stockCli,
			"--mode",
			"rpc-ui",
			"--no-session",
			"--no-extensions",
			"--no-skills",
			"--no-rules",
			"--model",
			"fixture/idle",
			"-e",
			resolve("resources/gui-bridge/index.ts"),
		],
		{
			cwd: home,
			env: {
				PATH: process.env.PATH,
				SystemRoot: process.env.SystemRoot,
				ComSpec: process.env.ComSpec,
				PATHEXT: process.env.PATHEXT,
				TMP: tmpdir(),
				TEMP: tmpdir(),
				TMPDIR: tmpdir(),
				HOME: home,
				USERPROFILE: home,
				APPDATA: join(home, "AppData", "Roaming"),
				LOCALAPPDATA: join(home, "AppData", "Local"),
				PI_CONFIG_DIR: ".",
				PI_CODING_AGENT_DIR: agent,
				PI_BROWSER_RELAY_KEEP_FRONT: "0",
				OMP_DAEMON_DIR: join(home, "run", "daemon"),
				// Stock treats zero as its default grace period. Retire this private daemon promptly after stdin ends.
				OMP_DAEMON_IDLE_EXIT_GRACE_MS: "1000",
				AWS_EC2_METADATA_DISABLED: "true",
				OTEL_SDK_DISABLED: "true",
				MOMO_BRIDGE: address,
			},
		},
	);
	const ready = Promise.withResolvers<void>();
	const exited = Promise.withResolvers<void>();
	let errors = "";
	child.stderr.on("data", chunk => {
		errors = (errors + String(chunk)).slice(-4000);
	});
	child.once("error", ready.reject);
	child.once("close", code => {
		exited.resolve();
		ready.reject(new Error(`omp exited ${code}: ${errors}`));
	});
	createInterface({ input: child.stdout }).on("line", line => {
		if (/"type"\s*:\s*"ready"/.test(line)) ready.resolve();
	});

	const close = async () => {
		const owned = child.pid === undefined ? [] : processesBelow(child.pid);
		child.stdin.end();
		const guard = setTimeout(() => child.kill("SIGKILL"), 10_000);
		await exited.promise.finally(() => clearTimeout(guard));
		await waitForProcessesToExit(owned, 10_000);
		removeBridgeAddress(address);
		await rm(home, { recursive: true, force: true, maxRetries: 20, retryDelay: 50 });
	};
	try {
		const timer = setTimeout(() => ready.reject(new Error(`omp did not become ready: ${errors}`)), 40_000);
		await ready.promise.finally(() => clearTimeout(timer));
		return { address, close };
	} catch (error) {
		await close();
		throw error;
	}
}
