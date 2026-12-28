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
// Crate split (NATIVE_UNIT_CRATES, native-check's `unit-crates`): a leg may run only some lib crates' unit tests, the
// other legs of the same OS running the rest ("momo_core" on one, "momo_agentctl" on another, "!momo_core,momo_agentctl"
// on a third). It still builds with the one `cargo test --workspace` command, so every unit it compiles has the
// workspace's features; rustc-stub.rs compiles an empty stand-in for the lib-test units it leaves out, and in a `--lib`
// build for the libs only those units link. On macOS arm64 one leg compiling all ten crates' tests beside their libs
// took 192-811 s (median ~590 s) while the integration leg built the same lib chain in 85-208 s (release runs
// 49245146629, 49294402528 and 24 more): momo-core's tests and the momo-agentctl lib only they link move to the
// integration leg, which builds every lib anyway, and momo-agentctl's tests (the largest lib-test unit, which links
// last) to a leg of their own; the remaining crates' leg then stands in for the momo-agent lib too.
// NATIVE_UNIT_WITH_INTEGRATION=1 builds `--lib --bins --test '*'` in that one graph, so the integration step after it
// finds its bins and integration tests built.
//
// The Windows release exports its one agentctl binary and test groups to dependent runners.
// Usage (in native/momo): node unit-shard.mjs <index>/<total> | --run-agentctl <group>

import { execFile, execFileSync, spawn, spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { createInterface } from "node:readline";
import { fileURLToPath } from "node:url";
import { promisify } from "node:util";

/** Stay well under Windows CreateProcessW's 32,767-char command-line limit while keeping batch count small. */
export const MAX_BATCH_CHARS = 18_000;

/** How many test binaries run at once. Each binary already runs its tests on all cores; two at a time overlaps one
 * binary's slow, mostly-waiting tests (process spawns, timers) with another's. */
export const DEFAULT_PARALLEL_BINARIES = 2;

/** Slowest workspace lib crates launched first (LPT scheduling) so they overlap with every other crate instead of
 * starting after smaller crates finish (e.g. `momo_base` starting third alphabetically behind `momo_agent` and `momo_agentctl`). */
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
				kinds: Array.isArray(msg.target?.kind) ? msg.target.kind.map(String) : [],
			});
		}
	}
	targets.sort((a, b) => a.manifestPath.localeCompare(b.manifestPath) || a.name.localeCompare(b.name));
	return targets;
}

/** A lib target kind (`lib`, `rlib`, `cdylib`, ...), as opposed to a bin's or an integration test's. */
export function isLibKind(kind) {
	return kind === "lib" || kind.endsWith("lib");
}

/** Workspace members' testable lib targets from `cargo metadata` JSON (`--no-deps` or full), sorted by manifest. */
export function workspaceLibTargets(metadataJson) {
	const metadata = JSON.parse(metadataJson);
	const members = new Set(metadata.workspace_members ?? []);
	const libs = [];
	for (const pkg of metadata.packages) {
		if (!members.has(pkg.id)) continue;
		const target = pkg.targets.find(item => item.kind.some(isLibKind) && item.test !== false);
		if (target)
			libs.push({ id: pkg.id, name: target.name, manifestPath: pkg.manifest_path, srcPath: target.src_path });
	}
	return libs.sort((a, b) => a.manifestPath.localeCompare(b.manifestPath));
}

/** Manifest paths of workspace members whose lib target has unit tests, from `cargo metadata --no-deps` JSON. */
export function workspaceLibManifests(metadataJson) {
	return workspaceLibTargets(metadataJson)
		.map(lib => lib.manifestPath)
		.sort();
}

/** The one test of the stand-in rustc-stub.rs compiles in place of a unit another leg runs. */
export const STAND_IN_TEST = "native_check_stand_in";

export const STAND_IN_SOURCE = `// A workspace unit another native-check leg runs (.github/actions/native-check/rustc-stub.rs).
#[test]
fn ${STAND_IN_TEST}() {}
`;

/** `unit-crates`: "" runs every lib crate's unit tests (null), "a,b" only those, "!a,b" every other. Lib target names. */
export function parseCrateFilter(spec) {
	const text = (spec ?? "").trim();
	if (text === "") return null;
	const exclude = text.startsWith("!");
	const names = text
		.slice(exclude ? 1 : 0)
		.split(",")
		.map(name => name.trim());
	if (names.some(name => !/^[A-Za-z0-9_]+$/.test(name)))
		throw new Error(`Invalid native-check unit-crates: ${JSON.stringify(spec)}`);
	return { exclude, names: [...new Set(names)].sort() };
}

/** Whether a leg with `filter` (from parseCrateFilter) runs lib crate `name`'s unit tests. */
export function includesCrate(filter, name) {
	return filter === null || filter.names.includes(name) !== filter.exclude;
}

/** The legs of one OS (their filters) that would not run every lib crate's unit tests exactly once: each crate the
 * filters name, and "(any other crate)", with how many legs run it. Empty when the legs partition the crates. */
export function crateFilterCoverage(filters) {
	const other = "(any other crate)";
	const names = [...new Set(filters.flatMap(filter => filter?.names ?? []))].sort();
	return [...names, other]
		.map(name => ({ name, legs: filters.filter(filter => includesCrate(filter, name === other ? "" : name)).length }))
		.filter(({ legs }) => legs !== 1);
}

/**
 * The unit-test runs of one OS's native-check legs (their `checks`, `shard` and `unit-crates` inputs), as filters for
 * crateFilterCoverage: null for a leg running every lib crate's, a shard set 1/n..n/n of one `unit-crates` counted once.
 * Throws on an incomplete or repeated shard set.
 */
export function unitTestLegs(legs) {
	const filters = [];
	const shardSets = new Map();
	for (const leg of legs) {
		const crates = leg.unitCrates ?? "";
		if (leg.checks === "all") filters.push(null);
		else if (leg.checks === "integration" && crates !== "") filters.push(parseCrateFilter(crates));
		else if (leg.checks === "unit" && !leg.shard) filters.push(parseCrateFilter(crates));
		else if (leg.checks === "unit") {
			const { shard, total } = parseShardSpec(leg.shard);
			const key = `${crates}\n${total}`;
			if (!shardSets.has(key)) shardSets.set(key, { crates, total, shards: [] });
			shardSets.get(key).shards.push(shard);
		}
	}
	for (const { crates, total, shards } of shardSets.values()) {
		const sorted = [...shards].sort((a, b) => a - b);
		if (sorted.length !== total || sorted.some((shard, index) => shard !== index + 1))
			throw new Error(`native-check unit shards of ${JSON.stringify(crates)} are ${sorted.join(", ")} of ${total}`);
		filters.push(parseCrateFilter(crates));
	}
	return filters;
}

/**
 * The workspace units a leg running `filter`'s crates compiles as stand-ins (rustc-stub.rs): the lib-test units of the
 * other lib crates and, when `libs` (a `--lib` build, where only lib tests link libs), the libs the build compiles that
 * none of the remaining lib tests links. A build with bins and integration tests keeps every lib. `metadataJson` is a
 * full `cargo metadata` (its `resolve` graph). Throws when the filter names no workspace lib crate or leaves none.
 */
export function standInPlan(metadataJson, filter, { libs }) {
	const targets = workspaceLibTargets(metadataJson);
	const unknown = filter.names.filter(name => !targets.some(lib => lib.name === name));
	if (unknown.length > 0)
		throw new Error(`native-check unit-crates names no workspace lib crate: ${unknown.join(", ")}`);
	const run = targets.filter(lib => includesCrate(filter, lib.name));
	if (run.length === 0) throw new Error("native-check unit-crates leaves no lib crate to test");
	const stubTests = targets.filter(lib => !includesCrate(filter, lib.name));
	if (!libs) return { run, stubTests, stubLibs: [] };

	const nodes = new Map(JSON.parse(metadataJson).resolve.nodes.map(node => [node.id, node]));
	const members = new Set(targets.map(lib => lib.id));
	// A lib test links its package's normal, dev and build dependencies; a lib, its normal and build ones.
	const linked = tests => {
		const seen = new Set();
		const stack = tests.flatMap(lib => depsOf(nodes, lib.id, ["normal", "dev", "build"]));
		while (stack.length > 0) {
			const id = stack.pop();
			if (!members.has(id) || seen.has(id)) continue;
			seen.add(id);
			stack.push(...depsOf(nodes, id, ["normal", "build"]));
		}
		return seen;
	};
	const built = linked(targets);
	const needed = linked(run);
	return { run, stubTests, stubLibs: targets.filter(lib => built.has(lib.id) && !needed.has(lib.id)) };
}

function depsOf(nodes, id, kinds) {
	return (nodes.get(id)?.deps ?? [])
		.filter(dep => dep.dep_kinds.some(kind => kinds.includes(kind.kind ?? "normal")))
		.map(dep => dep.pkg);
}

/** Rust's env::split_paths uses semicolons on Windows, leaving drive letters intact. */
export function standInList(libs) {
	return libs.map(lib => lib.srcPath).join(path.delimiter);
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

function listTests(target) {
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
	return { tests, complete: listed.stdout.trimEnd().split(/\r?\n/).length === tests.length };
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
	return exactBatches(names, maxChars);
}

function exactBatches(names, maxChars) {
	return batchNames(names, maxChars).map(batch => ["--exact", ...batch]);
}

// In 52148040859 Windows spent 338 s building one test binary, then 259 s running it.
// Only the dedicated jobs share one executable across the pool.
export function canSplitAgentctl(platform, unitCrates, withIntegration, total) {
	return (
		(platform === "darwin" || platform === "win32") &&
		unitCrates === "momo_agentctl" &&
		!withIntegration &&
		total === 1
	);
}

function homeReceipt(name) {
	return (
		name.startsWith("agentctl::service::work::tests::home_repo::") ||
		/^agentctl::service::ptc::tests::(?:private_home_|home_skill_reads_)/.test(name)
	);
}

// 52245702154: 93 s of isolated receipts, then four libtest processes reached the same
// Git-heavy Home cases at once (11 took over a minute). Give each group its own runner.
// Keep the sidecar process locks together and distribute future tests by the same rules.
export const WINDOWS_AGENTCTL_PARTS = { receipts: 3, home: 3, other: 3, sidecar: 1 };

export function windowsAgentctlGroups({ tests, complete }) {
	if (!complete || !tests.length || tests.includes(STAND_IN_TEST) || new Set(tests).size !== tests.length)
		throw new Error("Expected a complete, unique agentctl unit test list");
	const buckets = { receipts: [], home: [], other: [], sidecar: [] };
	for (const name of tests) {
		if (homeReceipt(name)) buckets.receipts.push(name);
		else if (name.startsWith("agentctl::service::home_repo::")) buckets.home.push(name);
		else if (name.startsWith("sidecar::")) buckets.sidecar.push(name);
		else buckets.other.push(name);
	}
	const groups = new Map();
	for (const [kind, names] of Object.entries(buckets)) {
		const count = WINDOWS_AGENTCTL_PARTS[kind];
		for (let i = 1; i <= count; i++) {
			const mine = selectShard(names, i, count);
			if (mine.length) groups.set(`${kind}-${i}`, mine);
		}
	}
	if ([...groups.values()].flat().length !== tests.length) throw new Error("Incomplete agentctl partition");
	return groups;
}

export function executionPlans(target, tests, mine, total, lanes, platform = process.platform) {
	if (lanes === 1) return [{ target, tests, mine, batches: invocationBatches(mine, total) }];
	// Home receipts and private tool reads resolve the project through Git.
	// Other libtest processes can exhaust that lookup's 500 ms budget on
	// Windows (52171004818, 52239500095).
	const home = [];
	// Windows stand-in processes take turns via process-local locks (sidecar/tests.rs and stop.rs).
	// Keep their batches sequential on the first worker to finish its other tests.
	const sidecar = [];
	const other = [];
	for (const name of mine) {
		if (platform === "win32" && homeReceipt(name)) home.push(name);
		else if (platform === "win32" && name.startsWith("sidecar::")) sidecar.push(name);
		else other.push(name);
	}
	const parts = Array.from({ length: Math.min(lanes, other.length) }, (_, i) => selectShard(other, i + 1, lanes));
	if (home.length) parts.unshift(home);
	if (sidecar.length) parts.push(sidecar);
	return parts.map(part => ({
		target,
		tests,
		mine: part,
		batches: invocationBatches(part, lanes),
		beforePool: part === home,
	}));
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

// libtest normally names long-running tests after 60s. Also report the names still missing a result
// if libtest itself goes quiet. These can include queued tests. Only the process decides test outcomes.
export function watchBatch(child, crate, names, log = console.log, exact = false) {
	const pending = new Set(names);
	let completed;
	const write = line => log(`[${crate}] ${line}`);
	const stalled = setTimeout(() => {
		write(`No progress for 60s. Tests without a result (${pending.size})`);
		for (const name of pending) write(name);
	}, 60_000);
	createInterface({ input: child.stdout, crlfDelay: Infinity }).on("line", line => {
		write(line);
		const result = /^test (.+?)(?: - should panic)? \.\.\. (?:ok|FAILED|ignored)\b/.exec(line);
		if (result && pending.delete(result[1])) stalled.refresh();
		// Child tests can inherit stdout and interrupt a test's result line. The final
		// libtest summary counts the parent suite, including intentionally ignored tests.
		const summary = /^test result: ok\. (\d+) passed; 0 failed; (\d+) ignored;/.exec(line);
		if (summary) completed = Number(summary[1]) + Number(summary[2]);
	});
	createInterface({ input: child.stderr, crlfDelay: Infinity }).on("line", write);
	return new Promise(resolve => {
		child.once("error", error => {
			write(error.stack ?? error);
			resolve(1);
		});
		child.once("close", code => {
			// libtest exits successfully even when an --exact filter matched nothing.
			if (exact && code === 0 && completed !== names.length) {
				write(`Expected ${names.length} --exact results, got ${completed ?? "no summary"}`);
				resolve(1);
			} else resolve(code ?? 1);
		});
	}).finally(() => clearTimeout(stalled));
}

/** One test binary run the way `cargo test` runs it: from its package root, with its manifest env. */
function runBinary(target, args, names) {
	const packageRoot = path.dirname(target.manifestPath);
	const child = spawn(target.executable, args, {
		cwd: packageRoot,
		env: { ...process.env, CARGO_MANIFEST_DIR: packageRoot, CARGO_MANIFEST_PATH: target.manifestPath },
		stdio: ["ignore", "pipe", "pipe"],
	});
	return watchBatch(child, target.name, names, console.log, args[0] === "--exact");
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

export function unitBuildCommand(selection, env) {
	const args = ["test", "--locked", "--workspace", ...selection, "--no-run", "--message-format=json-render-diagnostics"];
	// Cargo 1.100 defaults build.incremental to false under CI, overriding package profiles
	// even without CARGO_INCREMENTAL (52258325593). Keep CI for build scripts and rustc
	// via Cargo's [env]. Only the --no-run driver needs profile defaults.
	if (env.NATIVE_AGENTCTL_INCREMENTAL === "true") {
		env = { ...env };
		delete env.CARGO_INCREMENTAL;
		delete env.CARGO_BUILD_INCREMENTAL;
		if (env.CI !== undefined) {
			args.push("--config", `env.CI=${JSON.stringify(env.CI)}`);
			delete env.CI;
		}
		args.push("--config", "profile.test.incremental=false", "--config", "profile.test.package.momo-agentctl.incremental=true");
	}
	return { args, env };
}

// Cargo emits compiler-artifact only once a test executable is ready. Keep the full
// workspace feature graph and one compile, without making earlier crates wait for momo-core.
async function* buildBinaries(selection, environment, onExit) {
	const { args, env } = unitBuildCommand(selection, environment);
	const child = spawn("cargo", args, { env, stdio: ["ignore", "pipe", "inherit"] });
	child.once("exit", onExit);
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
function startOnLink(name, platform, releaseUnits) {
	// Services took 280 s in 52258325593. Its dedicated Windows pair never has
	// base or agentctl competing for the two workers. Integration can also
	// run core (140 s in 52408962346) while Cargo finishes the remaining targets.
	return (
		HEAVY_FIRST_CRATES.includes(name) ||
		(platform === "win32" && releaseUnits === "momo_core" && name === "momo_core") ||
		(platform === "win32" && releaseUnits === "momo_agent,momo_services" && name === "momo_services")
	);
}

export async function* schedulePlans(plans, platform, releaseUnits) {
	const deferred = [];
	for await (const plan of plans) {
		if (platform === "darwin" || startOnLink(plan.target.name, platform, releaseUnits)) yield plan;
		else deferred.push(plan);
	}
	yield* orderPlans(deferred);
}

export async function runPlans(plans, limit, run) {
	const first = [];
	async function* tasks() {
		for await (const plan of plans) {
			// All pool workers pull from this one generator. Await the initial
			// batch here so none can start another binary before it finishes.
			if (plan.beforePool) first.push(await run(plan));
			else yield () => run(plan);
		}
	}
	const rest = await runPool(tasks(), limit);
	return first.concat(rest);
}

async function execute(plan, tag) {
	const runStarted = Date.now();
	let failed = false;
	for (const batch of plan.batches) {
		// An unfiltered run has no arguments. A shard passes --exact followed by just this batch's names.
		const status = await runBinary(plan.target, batch, batch.length ? batch.slice(1) : plan.mine);
		if (status !== 0) failed = true;
	}
	const seconds = Math.round((Date.now() - runStarted) / 1000);
	const header = `${tag}: ${plan.target.name} ran ${plan.mine.length}/${plan.tests.length} unit tests in ${plan.batches.length} batch(es), ${seconds}s${failed ? " — FAILED" : ""}`;
	console.log(header);
	return failed;
}

function agentctlPath(dir) {
	return path.join(dir, "momo_agentctl.exe");
}

async function binaryDigest(executable) {
	const hash = createHash("sha256");
	for await (const chunk of fs.createReadStream(executable)) hash.update(chunk);
	return hash.digest("hex");
}

export async function stageAgentctl(source, listed, dir, output) {
	const groups = windowsAgentctlGroups(listed);
	const executable = agentctlPath(dir);
	fs.copyFileSync(source, executable);
	const digest = await binaryDigest(executable);
	fs.appendFileSync(output, `sha256=${digest}\ngroups=${JSON.stringify([...groups.keys()])}\n`);
	console.log(`[native-check] exported ${listed.tests.length} agentctl tests in ${groups.size} groups (${digest})`);
}

async function runAgentctlGroup(executable, digest, group) {
	if ((await binaryDigest(executable)) !== digest) throw new Error("Windows agentctl test binary digest mismatch");
	const target = {
		name: "momo_agentctl",
		manifestPath: path.resolve("crates/agentctl/Cargo.toml"),
		executable,
	};
	const listed = listTests(target);
	const mine = windowsAgentctlGroups(listed).get(group);
	if (!mine) throw new Error(`Unknown agentctl group: ${group}`);
	// One libtest process at a time for Home and sidecar, each using its normal test
	// threads. Only the remaining tests benefit from the extra process pool.
	const lanes = os.availableParallelism();
	const plans = group.startsWith("other-") && lanes > 1
		? executionPlans(target, listed.tests, mine, 1, lanes)
		: [{ target, tests: listed.tests, mine, batches: exactBatches(mine) }];
	const failed = await runPlans(plans, lanes, plan => execute(plan, `[native-check] ${group}`));
	if (failed.some(Boolean)) throw new Error(`agentctl group failed: ${group}`);
}

/** What macOS `vm_stat` says of its memory compressor: the bytes it holds now and its compressions and decompressions
 * since boot (the job's, on a hosted runner), or null when the output lacks them. */
export function compressorUsage(vmStat) {
	const pageSize = Number(/page size of (\d+) bytes/.exec(vmStat)?.[1]);
	const count = label => Number(new RegExp(`^${label}:\\s+(\\d+)\\.?\\s*$`, "m").exec(vmStat)?.[1]);
	const usage = {
		bytes: pageSize * count("Pages occupied by compressor"),
		compressions: count("Compressions"),
		decompressions: count("Decompressions"),
	};
	return Object.values(usage).every(Number.isFinite) ? usage : null;
}

const gib = bytes => (bytes / 2 ** 30).toFixed(1);

/** The runner's memory pressure at the end, so a slow build shows whether it ran short (7 GB on the macOS arm64
 * runner). Hosted macOS runners have no swap (`vm.swapusage` read 0 in every macOS leg of v0.18.2-v0.18.6, whose unit
 * builds took 367-587 s), so there the compressor is the measure. */
function memoryPressure() {
	try {
		if (process.platform === "darwin") {
			const usage = compressorUsage(spawnSync("vm_stat", { encoding: "utf8" }).stdout ?? "");
			return usage
				? `compressor holds ${gib(usage.bytes)} GiB after ${usage.compressions} compressions and ${usage.decompressions} decompressions`
				: "";
		}
		if (process.platform === "linux") {
			const info = fs.readFileSync("/proc/meminfo", "utf8");
			const mib = key => Math.round(Number(new RegExp(`^${key}:\\s+(\\d+)`, "m").exec(info)?.[1] ?? 0) / 1024);
			return `swap used = ${mib("SwapTotal") - mib("SwapFree")}M of ${mib("SwapTotal")}M`;
		}
	} catch {
		return "";
	}
	return "";
}

/** Build outside the workspace so the wrapper never lands in the Cargo cache. */
export function buildWrapper(dir, compiler = "rustc") {
	const wrapper = path.join(dir, process.platform === "win32" ? "rustc-stub.exe" : "rustc-stub");
	const source = fileURLToPath(new URL("./rustc-stub.rs", import.meta.url));
	execFileSync(compiler, ["--edition=2024", source, "-o", wrapper], { stdio: "inherit" });
	return wrapper;
}

/** The stand-ins and rustc-stub.rs environment of a crate-split leg (see the header), or the plain environment. */
function splitEnvironment(filter, withIntegration, metadataJson, tag) {
	if (filter === null) {
		if (withIntegration) throw new Error(`${tag}: NATIVE_UNIT_WITH_INTEGRATION needs NATIVE_UNIT_CRATES`);
		return { env: process.env, dir: null };
	}
	if (process.env.RUSTC_WRAPPER)
		throw new Error(`${tag}: NATIVE_UNIT_CRATES sets RUSTC_WRAPPER, already ${JSON.stringify(process.env.RUSTC_WRAPPER)}`);
	const plan = standInPlan(metadataJson, filter, { libs: !withIntegration });
	const dir = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), "native-check-stand-in-")));
	const source = path.join(dir, "stand_in.rs");
	fs.writeFileSync(source, STAND_IN_SOURCE);
	const names = libs => libs.map(lib => lib.name).join(", ") || "none";
	console.log(
		`${tag}: unit tests of ${names(plan.run)}; stand-ins for the unit tests of ${names(plan.stubTests)} (another leg runs them) and for the libs ${names(plan.stubLibs)}`,
	);
	const env = {
		...process.env,
		RUSTC_WRAPPER: buildWrapper(dir),
		NATIVE_UNIT_STUB_TESTS: standInList(plan.stubTests),
		NATIVE_UNIT_STUB_LIBS: standInList(plan.stubLibs),
		NATIVE_UNIT_STUB_SOURCE: source,
	};
	return { env, dir };
}

// Cargo no longer writes incremental state after exit. In 52408962346 the
// dedicated Mac job then ran tests for another 116 s before a 12 s pack.
// Use background CPU and disk scheduling, leaving libtest the foreground.
async function packDuringTests() {
	const started = Date.now();
	try {
		const script = fileURLToPath(new URL("../save-compiler-state/pack.sh", import.meta.url));
		const args = ["bash", script, "debug", "--single-thread"];
		if (process.platform === "darwin") args.unshift("/usr/sbin/taskpolicy", "-b");
		await promisify(execFile)(args[0], args.slice(1));
		console.log(`[native-check] packed compiler state in ${Date.now() - started}ms`);
	} catch (error) {
		console.warn(`[native-check] background packing failed, retrying after tests: ${error.message}`);
	}
}

async function main() {
	if (process.argv[2] === "--run-agentctl") {
		await runAgentctlGroup(agentctlPath(process.env.RUNNER_TEMP), process.env.AGENTCTL_SHA256, process.argv[3]);
		return;
	}
	const { shard, total } = parseShardSpec(process.argv[2] ?? process.env.SHARD_SPEC);
	const tag = `[native-check] shard ${shard}/${total}`;
	const filter = parseCrateFilter(process.env.NATIVE_UNIT_CRATES);
	const withIntegration = process.env.NATIVE_UNIT_WITH_INTEGRATION === "1";
	const splitAgentctl = canSplitAgentctl(process.platform, process.env.NATIVE_UNIT_CRATES, withIntegration, total);
	const exporting = process.env.NATIVE_EXPORT_AGENTCTL === "true";
	if (exporting && (!splitAgentctl || process.platform !== "win32"))
		throw new Error(`${tag}: only the dedicated Windows agentctl job can export its test binary`);
	const parallel =
		Number(process.env.NATIVE_UNIT_PARALLEL_BINARIES) || (splitAgentctl ? os.availableParallelism() : DEFAULT_PARALLEL_BINARIES);
	if (!Number.isSafeInteger(parallel) || parallel < 1) throw new Error(`${tag}: invalid parallelism ${parallel}`);

	const started = Date.now();
	// The same image built all ten crates' unit tests in 192 s (v0.18.0) and 587 s (v0.18.2): name each leg's machine.
	console.log(`${tag}: runner has ${os.cpus().length} CPUs and ${gib(os.totalmem())} GiB of memory`);
	// The split needs dependency edges, but fetching other platforms' registry crates on each runner is wasted work.
	// Integration keeps all libraries, so it never consults dependency edges.
	const resolve = filter && !withIntegration
		? ["--filter-platform", execFileSync("rustc", ["--print", "host-tuple"], { encoding: "utf8" }).trim()]
		: ["--no-deps"];
	const metadataJson = cargo(["metadata", "--locked", "--format-version", "1", ...resolve]);
	const libManifests = workspaceLibManifests(metadataJson);
	const { env, dir } = splitEnvironment(filter, withIntegration, metadataJson, tag);
	const selection = withIntegration ? ["--lib", "--bins", "--test", "*"] : ["--lib"];
	const targets = [];
	let staged;
	let packing;
	let standIns = 0;
	let discoveredTotal = 0;
	let shardTotal = 0;
	async function* plans() {
		// All workers can be running tests while this generator is suspended at yield.
		// Stop the build clock when Cargo exits, before waiting for a free worker.
		let buildSeconds;
		const binaries = buildBinaries(selection, env, code => {
			// Cargo and libtest overlap. A failing test still leaves usable compiler state.
			if (code === 0 && env.CARGO_INCREMENTAL === "1" && env.GITHUB_OUTPUT) {
				if (env.NATIVE_MAC_PREPACK === "true") packing = packDuringTests();
				try {
					fs.appendFileSync(env.GITHUB_OUTPUT, "compiled=true\n");
				} catch (error) {
					console.warn(`${tag}: cannot report successful compilation for snapshot: ${error.message}`);
				}
			}
			buildSeconds = Math.round((Date.now() - started) / 1000);
		});
		for await (const target of binaries) {
			// The bins' and integration tests' harnesses of a NATIVE_UNIT_WITH_INTEGRATION build: the next step runs them.
			if (withIntegration && !target.kinds.some(isLibKind)) continue;
			targets.push(target);
			const listed = listTests(target);
			const { tests, complete } = listed;
			const standIn = tests.includes(STAND_IN_TEST);
			if (!includesCrate(filter, target.name)) {
				if (standIn) standIns++;
				else console.log(`${tag}: ${target.name} was compiled for real; another leg runs its unit tests`);
				continue;
			}
			// A stand-in stays fresh for cargo while its source exists, so a target dir reused across legs could hand one over.
			if (standIn) throw new Error(`${tag}: ${target.name}'s unit-test binary is a rustc-stub.rs stand-in`);
			discoveredTotal += tests.length;
			if (exporting) {
				if (staged || target.name !== "momo_agentctl") throw new Error("Expected exactly one agentctl unit binary");
				staged = { target, listed };
				continue;
			}
			const mine = selectShard(tests, shard, total);
			shardTotal += mine.length;
			if (mine.length === 0) continue;
			// Keep the unfiltered invocation if libtest lists anything we cannot pass to --exact.
			yield* executionPlans(target, tests, mine, total, splitAgentctl && complete ? parallel : 1);
		}
		console.log(
			`${tag}: built ${targets.length - standIns} workspace --lib test binaries and ${standIns} stand-ins in ${buildSeconds}s`,
		);
		const missing = missingLibBinaries(libManifests, targets);
		if (targets.length === 0 || missing.length > 0)
			throw new Error(`${tag}: workspace lib crates without a unit-test binary: ${missing.join(", ") || "(all)"}`);
		if (discoveredTotal === 0) throw new Error("Zero unit tests discovered across workspace --lib binaries");
	}
	const releaseUnits = process.env.GITHUB_WORKFLOW === "release" && total === 1 ? process.env.NATIVE_UNIT_CRATES : undefined;
	let results;
	try {
		results = await runPlans(schedulePlans(plans(), process.platform, releaseUnits), parallel, plan => {
			if (startOnLink(plan.target.name, process.platform, releaseUnits))
				console.log(`${tag}: starting ${plan.target.name} at ${Math.round((Date.now() - started) / 1000)}s`);
			return execute(plan, tag);
		});
	} finally {
		if (packing) {
			const wait = Date.now();
			await packing;
			console.log(`[native-check] waited ${Date.now() - wait}ms for compiler state after libtest`);
		}
		// Gone, the stand-in source makes cargo rebuild every stand-in from the crate's own source on its next build.
		if (dir) fs.rmSync(dir, { recursive: true, force: true });
	}

	if (exporting) {
		await stageAgentctl(staged.target.executable, staged.listed, process.env.RUNNER_TEMP, process.env.GITHUB_OUTPUT);
		return;
	}
	console.log(
		`${tag}: completed ${shardTotal}/${discoveredTotal} workspace unit tests in ${Math.round((Date.now() - started) / 1000)}s`,
	);
	const pressure = memoryPressure();
	if (pressure) console.log(`${tag}: memory at the end: ${pressure}`);
	if (results.some(Boolean)) process.exitCode = 1;
}

const isEntry =
	process.argv[1] !== undefined &&
	path.resolve(fileURLToPath(import.meta.url)).toLowerCase() === path.resolve(process.argv[1]).toLowerCase();
if (isEntry) {
	await main();
}
