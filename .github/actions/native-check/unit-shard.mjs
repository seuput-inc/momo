// Runs one shard of the workspace's unit tests (`cargo test --workspace --lib`) for .github/actions/native-check.
//
// The workspace's --lib test binaries are built once with `cargo test --workspace --lib --no-run` (the same command,
// features and cache key as the unsharded leg) and then executed DIRECTLY, never through another `cargo test`.
// The first sharded version ran `cargo test --manifest-path <crate> --lib -- --exact ...` per crate; selecting one
// package changes Cargo's feature unification, so each crate's dependencies and test binary were rebuilt with another
// feature set: 2m19s (momo-agent), 2m37s (momo-agentctl), 2m50s (momo-core) ... about 10.5 min of rebuilds per shard
// on top of the 4m27s workspace build, for about 2 min of tests (Windows unit 1/2 and 2/2, 17m52s and 18m04s, in run
// 48234635067).
//
// Coverage guard: every workspace member with a testable lib target (from `cargo metadata`) must have produced a test
// binary, and every listed test is dealt to exactly one shard (sorted round-robin per binary), so a new crate or test
// can never be skipped silently.
//
// Usage (in native/momo): node unit-shard.mjs <index>/<total>

import { spawn, spawnSync } from "node:child_process";
import * as path from "node:path";
import { createInterface } from "node:readline";
import { fileURLToPath } from "node:url";

/** Stay well under Windows CreateProcessW's 32,767-char command-line limit while keeping batch count small. */
export const MAX_BATCH_CHARS = 18_000;

/** How many test binaries run at once. Each binary already runs its tests on all cores; two at a time overlaps one
 * binary's slow, mostly-waiting tests (process spawns, timers) with another's. */
export const DEFAULT_PARALLEL_BINARIES = 2;

/** Slowest workspace lib crates launched first (LPT scheduling) so they overlap with every other crate instead of
 * starting after smaller crates finish (e.g. `momo_base` starting 4th alphabetically behind `momo_agent` + `momo_autopilot`). */
export const HEAVY_FIRST_CRATES = ["momo_agentctl", "momo_base"];

export function parseShardSpec(spec) {
	const match = /^([1-9]\d*)\/([1-9]\d*)$/.exec(spec ?? "");
	if (!match) throw new Error(`Invalid native-check shard specifier: ${JSON.stringify(spec)}`);
	const shard = Number(match[1]);
	const total = Number(match[2]);
	if (shard > total) throw new Error(`Invalid native-check shard ${shard}/${total}`);
	return { shard, total };
}

/** Test executables from `cargo test --no-run --message-format=json*` stdout, sorted by manifest path then name. */
export function discoverTestBinaries(cargoJsonStdout, seen = new Set()) {
	const targets = [];
	for (const line of cargoJsonStdout.split(/\r?\n/)) {
		if (!line.trim().startsWith("{")) continue;
		const msg = JSON.parse(line);
		if (
			msg.reason === "compiler-artifact" &&
			msg.profile?.test === true &&
			typeof msg.executable === "string" &&
			typeof msg.manifest_path === "string" &&
			!seen.has(msg.executable)
		) {
			seen.add(msg.executable);
			targets.push({
				name: String(msg.target?.name ?? msg.manifest_path),
				manifestPath: msg.manifest_path,
				executable: msg.executable,
			});
		}
	}
	targets.sort((a, b) => a.manifestPath.localeCompare(b.manifestPath) || a.name.localeCompare(b.name));
	return targets;
}

/** Manifest paths of workspace members whose lib target has unit tests, from `cargo metadata --no-deps` JSON. */
export function workspaceLibManifests(metadataJson) {
	const metadata = JSON.parse(metadataJson);
	const members = new Set(metadata.workspace_members ?? []);
	return metadata.packages
		.filter(pkg => members.has(pkg.id))
		.filter(pkg =>
			pkg.targets.some(
				target => target.kind.some(kind => kind === "lib" || kind.endsWith("lib")) && target.test !== false,
			),
		)
		.map(pkg => pkg.manifest_path)
		.sort();
}

/** Workspace lib manifests that produced no test binary (must be empty). */
export function missingLibBinaries(libManifests, targets) {
	const built = new Set(targets.map(target => path.normalize(target.manifestPath)));
	return libManifests.filter(manifest => !built.has(path.normalize(manifest)));
}

/** Test names from a libtest `--list --format terse` stdout, sorted. */
export function parseTestList(stdout) {
	return stdout
		.split(/\r?\n/)
		.filter(line => line.endsWith(": test"))
		.map(line => line.slice(0, -": test".length))
		.sort();
}

/** Deterministic round-robin: the sorted tests whose index ≡ shard-1 (mod total). */
export function selectShard(tests, shard, total) {
	return tests.filter((_, idx) => idx % total === shard - 1);
}

/** Split names into argument batches of at most `maxChars` characters (each name costs its length plus 3). */
export function batchNames(names, maxChars = MAX_BATCH_CHARS) {
	const batches = [];
	let current = [];
	let chars = 0;
	for (const name of names) {
		const cost = name.length + 3;
		if (current.length > 0 && chars + cost > maxChars) {
			batches.push(current);
			current = [];
			chars = 0;
		}
		current.push(name);
		chars += cost;
	}
	if (current.length > 0) batches.push(current);
	return batches;
}

/** Build CLI argument lists for one binary: full-suite runs (`total === 1`) execute the binary directly with no filter
 * arguments (100% identical to `cargo test --lib`, zero `--exact` batching overhead), while sharded runs batch `--exact`
 * names under `maxChars`. */
export function invocationBatches(names, total, maxChars = MAX_BATCH_CHARS) {
	if (names.length === 0) return [];
	if (total === 1) return [[]];
	return batchNames(names, maxChars).map(batch => ["--exact", ...batch]);
}

/** Order test-binary plans heaviest-first (LPT) so `HEAVY_FIRST_CRATES` start at t=0, followed by remaining crates
 * ordered by test count descending with deterministic manifest/name tie-breaking. Does not mutate the input array. */
export function orderPlans(plans) {
	const rank = name => {
		const idx = HEAVY_FIRST_CRATES.indexOf(name);
		return idx === -1 ? Number.POSITIVE_INFINITY : idx;
	};
	return [...plans].sort(
		(a, b) =>
			rank(a.target.name) - rank(b.target.name) ||
			b.tests.length - a.tests.length ||
			a.target.manifestPath.localeCompare(b.target.manifestPath) ||
			a.target.name.localeCompare(b.target.name),
	);
}

/** Pull tasks from a shared iterator so a completed binary can run while Cargo links the rest. */
export async function runPool(tasks, limit) {
	const results = [];
	const queue = tasks[Symbol.asyncIterator]?.() ?? tasks[Symbol.iterator]();
	const worker = async () => {
		for (;;) {
			const { done, value: task } = await queue.next();
			if (done) return;
			const index = results.length;
			results.push(undefined);
			results[index] = await task();
		}
	};
	// A late compiler error must fail the job without abandoning already running binaries.
	const workers = await Promise.allSettled(Array.from({ length: Math.max(1, limit) }, worker));
	for (const outcome of workers) if (outcome.status === "rejected") throw outcome.reason;
	return results;
}

/** One test binary run the way `cargo test` runs it: from its package root, with its manifest env. */
function runBinary(target, args) {
	const packageRoot = path.dirname(target.manifestPath);
	return new Promise(resolve => {
		const child = spawn(target.executable, args, {
			cwd: packageRoot,
			env: { ...process.env, CARGO_MANIFEST_DIR: packageRoot, CARGO_MANIFEST_PATH: target.manifestPath },
			stdio: ["ignore", "pipe", "pipe"],
		});
		const chunks = [];
		child.stdout.on("data", chunk => chunks.push(chunk));
		child.stderr.on("data", chunk => chunks.push(chunk));
		child.on("error", error => resolve({ status: 1, output: `${Buffer.concat(chunks)}${error.stack ?? error}\n` }));
		child.on("close", code => resolve({ status: code ?? 1, output: Buffer.concat(chunks).toString("utf8") }));
	});
}

function cargo(args) {
	const result = spawnSync("cargo", args, {
		encoding: "utf8",
		maxBuffer: 256 << 20,
		stdio: ["ignore", "pipe", "inherit"],
	});
	if (result.error) throw result.error;
	if (result.status !== 0) process.exit(result.status ?? 1);
	return result.stdout;
}

// Cargo emits compiler-artifact only once a test executable is ready. Keep the full
// workspace feature graph and one compile, without making earlier crates wait for momo-core.
async function* buildBinaries() {
	const args = ["test", "--locked", "--workspace", "--lib", "--no-run", "--message-format=json-render-diagnostics"];
	const child = spawn("cargo", args, { stdio: ["ignore", "pipe", "inherit"] });
	const finished = new Promise(resolve => {
		child.on("error", resolve);
		child.on("close", resolve);
	});
	const seen = new Set();
	try {
		for await (const line of createInterface({ input: child.stdout, crlfDelay: Infinity })) {
			yield* discoverTestBinaries(line, seen);
		}
		const code = await finished;
		if (code !== 0) throw new Error(`cargo test --no-run failed: ${code}`);
	} finally {
		if (child.exitCode === null) child.kill();
	}
}

// On Windows in 49117227187 the first shard waited 305s for the build, then spent
// 59s on base and 69s on agentctl. Start those two as they link on Windows and
// Linux. Hold lighter crates for the existing longest-first queue so they cannot
// occupy both workers when a heavy crate arrives. macOS streams every crate.
export async function* schedulePlans(plans, platform) {
	const deferred = [];
	for await (const plan of plans) {
		if (platform === "darwin" || HEAVY_FIRST_CRATES.includes(plan.target.name)) yield plan;
		else deferred.push(plan);
	}
	yield* orderPlans(deferred);
}

async function execute(plan, tag) {
	const runStarted = Date.now();
	let output = "";
	let failed = false;
	for (const batch of plan.batches) {
		const run = await runBinary(plan.target, batch);
		output += run.output;
		if (run.status !== 0) failed = true;
	}
	const seconds = Math.round((Date.now() - runStarted) / 1000);
	const header = `${tag}: ${plan.target.name} ran ${plan.mine.length}/${plan.tests.length} unit tests in ${plan.batches.length} batch(es), ${seconds}s${failed ? " — FAILED" : ""}`;
	console.log(`::group::${header}\n${output}::endgroup::`);
	if (failed) console.log(`${header}\n${output}`);
	return failed;
}

async function main() {
	const { shard, total } = parseShardSpec(process.argv[2] ?? process.env.SHARD_SPEC);
	const parallel = Number(process.env.NATIVE_UNIT_PARALLEL_BINARIES) || DEFAULT_PARALLEL_BINARIES;
	const tag = `[native-check] shard ${shard}/${total}`;

	const started = Date.now();
	const libManifests = workspaceLibManifests(cargo(["metadata", "--locked", "--format-version", "1", "--no-deps"]));
	const targets = [];
	let discoveredTotal = 0;
	let shardTotal = 0;
	async function* plans() {
		for await (const target of buildBinaries()) {
			targets.push(target);
			const listed = spawnSync(target.executable, ["--list", "--format", "terse"], {
				cwd: path.dirname(target.manifestPath),
				encoding: "utf8",
				maxBuffer: 64 << 20,
			});
			if (listed.error) throw listed.error;
			if (listed.status !== 0) {
				if (listed.stderr) process.stderr.write(listed.stderr);
				throw new Error(`Listing ${target.name} failed: ${listed.status}`);
			}
			const tests = parseTestList(listed.stdout);
			const mine = selectShard(tests, shard, total);
			discoveredTotal += tests.length;
			shardTotal += mine.length;
			if (mine.length === 0) continue;
			yield { target, tests, mine, batches: invocationBatches(mine, total) };
		}
		console.log(
			`${tag}: built ${targets.length} workspace --lib test binaries in ${Math.round((Date.now() - started) / 1000)}s`,
		);
		const missing = missingLibBinaries(libManifests, targets);
		if (targets.length === 0 || missing.length > 0)
			throw new Error(`${tag}: workspace lib crates without a unit-test binary: ${missing.join(", ") || "(all)"}`);
		if (discoveredTotal === 0) throw new Error("Zero unit tests discovered across workspace --lib binaries");
	}
	async function* tasks() {
		for await (const plan of schedulePlans(plans(), process.platform)) {
			if (HEAVY_FIRST_CRATES.includes(plan.target.name))
				console.log(`${tag}: starting ${plan.target.name} at ${Math.round((Date.now() - started) / 1000)}s`);
			yield () => execute(plan, tag);
		}
	}
	const results = await runPool(tasks(), parallel);

	console.log(
		`${tag}: completed ${shardTotal}/${discoveredTotal} workspace unit tests in ${Math.round((Date.now() - started) / 1000)}s`,
	);
	if (results.some(Boolean)) process.exit(1);
}

const isEntry =
	process.argv[1] !== undefined &&
	path.resolve(fileURLToPath(import.meta.url)).toLowerCase() === path.resolve(process.argv[1]).toLowerCase();
if (isEntry) {
	await main();
}
