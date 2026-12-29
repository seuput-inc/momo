import { execFileSync } from "node:child_process";
import { mkdtemp } from "node:fs/promises";
import { cpus, loadavg, tmpdir } from "node:os";
import { resolve } from "node:path";
import { createServer, type Plugin, type ViteDevServer } from "vite";
import { withoutGitSelectors } from "../src/shared/git-env";
import { freePort } from "./fixture/test-ports";

function git(...args: string[]) {
	return execFileSync("git", args, { encoding: "utf8", env: withoutGitSelectors(process.env) });
}

// Compare renderer-only changes without another checkout. Serve the earlier TS modules from the
// local commit, with the same Vite config, dependencies, CSS and harness in both subjects.
function priorModules(base: string, loaded: Set<string>): Plugin {
	const files = new Map<string, string>();
	for (const file of git(
		"diff",
		"--diff-filter=a",
		"--name-only",
		"-z",
		base,
		"--",
		"src",
		"resources",
		"vite.harness.config.ts",
		"bun.lock",
	).split("\0")) {
		if (!file || file.includes(".test.")) continue;
		if (!/^src\/renderer\/.+\.tsx?$/.test(file)) throw new Error(`Not a renderer-only comparison: ${file}`);
		files.set(resolve(file), git("show", `${base}:${file}`));
	}
	if (!files.size) throw new Error("No renderer changes to compare");
	return {
		name: "typing-base",
		enforce: "pre",
		load(id) {
			const file = resolve(id.split("?")[0]);
			const code = files.get(file);
			if (code !== undefined) loaded.add(file);
			return code;
		},
	};
}

export async function withSubjects(run: (origin: string, subject: string, round: number) => Promise<void>) {
	const baseline = process.env.MOMO_TYPING_BASE;
	const rounds = Number(process.env.MOMO_TYPING_ROUNDS ?? 1);
	if (!Number.isSafeInteger(rounds) || rounds < 1) throw new Error("Invalid MOMO_TYPING_ROUNDS");
	const refs = baseline
		? [git("rev-parse", "--verify", "--end-of-options", `${baseline}^{commit}`).trim(), "working"]
		: ["working"];
	const servers: ViteDevServer[] = [];
	const loaded = new Set<string>();
	try {
		for (const ref of refs) {
			const server = await createServer({
				configFile: "vite.harness.config.ts",
				mode: "production",
				cacheDir: await mkdtemp(resolve(tmpdir(), "momo-typing-")),
				plugins: ref === "working" ? [] : [priorModules(ref, loaded)],
				server: { host: "127.0.0.1", port: await freePort(), strictPort: true, hmr: false, watch: null },
				logLevel: "error",
			});
			servers.push(server);
			await server.listen();
		}
		for (let round = 0; round < rounds; round++) {
			for (const i of round % 2 ? [...refs.keys()].reverse() : refs.keys()) {
				const origin = servers[i].resolvedUrls?.local[0];
				if (!origin) throw new Error("Missing harness URL");
				await run(origin, refs[i], round);
				if (refs[i] !== "working" && !loaded.size) throw new Error("No baseline modules loaded");
			}
		}
		if (baseline)
			console.log(
				"Loaded baseline modules",
				[...loaded].map(file => file.slice(process.cwd().length + 1)),
			);
	} finally {
		for (const server of servers) await server.close();
	}
}

function cpuTime() {
	let idle = 0;
	let total = 0;
	for (const { times } of cpus()) {
		idle += times.idle;
		total += times.idle + times.nice + times.irq + times.sys + times.user;
	}
	return { idle, total };
}

/** System-wide busy time over this sample, including the benchmark, and the one-minute load. */
export function observeMachine() {
	const start = cpuTime();
	return () => {
		const end = cpuTime();
		const busy = 1 - (end.idle - start.idle) / (end.total - start.total);
		return { busyPct: Number((100 * busy).toFixed(1)), load1: Number(loadavg()[0].toFixed(2)) };
	};
}
