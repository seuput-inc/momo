/**
 * The pre-push gate (`.githooks/pre-push` runs it for every `git push` of this repository, whoever pushes: a person,
 * `scripts/agent-commit.sh --push`, a session's own `git push`): the static checks CI's `static` job runs, on exactly
 * the commits being pushed, before they leave the computer. A push that CI's biome, typecheck, surface policy or
 * fix-commit rule would refuse is refused here in about a minute instead of in a red run twenty minutes later.
 *
 *   fix-tests  scripts/lint-fix-tests.mjs on the pushed range (always; well under a second)
 *   biome      biome check on the range's changed files
 *   surfaces   scripts/lint-surfaces.mjs
 *   types      tsc --noEmit --incremental, on the cache `check:types` keeps in place (see `tscCommand`)
 *   budget     the phone's first-screen JavaScript budget (scripts/check-main-bundle.ts), only for a renderer change and
 *              only when this checkout's `out/` was built from exactly the pushed inputs, which means the build's own
 *              check already passed; a fresh build takes minutes, so otherwise the output says it was skipped
 *   tables     scripts/check-captured-tables.ts on the pushed commit, when it touched `momo_app`'s Rust tables or
 *              their captured TypeScript copy (a second; otherwise only CI's `cargo test` finds a mismatch)
 *   peers      the paired request contract on changes to either side, and on every release bump
 *
 *   rustfmt    check formatting across the pushed Rust workspace without writing to the checkout.
 *   clippy     changed Rust workspace crates, including tests, on the commit copy with its locally installed pinned
 *              toolchain. Reuse workspace builds only across identical trees with the same tools and a continuous copy.
 *              Windows-only cfg paths still need Windows CI.
 *
 * The checks read exactly the pushed commit. The static checks can run in a working tree that holds those files
 * unchanged. In place, they use the warm typecheck cache `bun run check:types` keeps and the `out/`
 * `bun run build` left. Otherwise (the shared checkout holds other sessions' unfinished edits, which would refuse a
 * push that is fine) they run on a copy in `<git dir>/momo-gate/tree` that moves from one pushed commit to the next
 * by the files that differ, so its own typecheck cache stays warm too; a mutex keeps two pushes of one checkout from
 * moving it at once. A gate that cannot run its checks (no node_modules, a failed extract) says SKIPPED and lets the
 * push through: a broken gate must never make every push impossible.
 *
 * A `probe/*` branch skips the fix-commit rule alone (a test that shows a bug before its fix, an old commit rerun on a
 * runner) and its commits never reach `main` (`probesInPush`); an archive ref (`refs/archive/*`) is not checked at all,
 * so neither ever needs `--no-verify`. `git push
 * --no-verify` skips the gate, a person's call; an agent's is refused before it runs (`resources/gui-bridge/waste-guards`).
 */
import { execFileSync, spawn } from "node:child_process";
import { createHash } from "node:crypto";
import * as fs from "node:fs";
import * as path from "node:path";
import { setTimeout as sleep } from "node:timers/promises";
import { fileURLToPath } from "node:url";
import { withoutGitSelectors } from "../src/shared/git-env";
import { pinnedClippy } from "./cargo";
import { biomeFiles, changedScope } from "./changed-scope";
import { CAPTURED_TABLE_INPUT } from "./check-captured-tables";
import { bundleSkipReason, PEER_CHECK, PEER_CONTRACT } from "./check-contracts";
import { processAlive } from "./process-alive";

const ZERO_SHA = /^0+$/;
const SHA = /[0-9a-f]{40}/g;
const MS_PER_SECOND = 1000;

export interface PushRef {
	localRef: string;
	localSha: string;
	remoteRef: string;
	remoteSha: string;
}

/** The lines git feeds a pre-push hook: `<local ref> <local sha> <remote ref> <remote sha>`. */
export function parsePushRefs(stdin: string): PushRef[] {
	return stdin
		.split("\n")
		.map(line => line.trim().split(/\s+/))
		.filter(parts => parts.length === 4)
		.map(([localRef = "", localSha = "", remoteRef = "", remoteSha = ""]) => ({
			localRef,
			localSha,
			remoteRef,
			remoteSha,
		}));
}

/**
 * A ref the gate has nothing to check on: a deleted branch, a tag, an archive ref (`refs/archive/*`, an old tip kept
 * off the branch list: no new code, and its old commits predate today's rules).
 */
export function isGated(ref: PushRef): boolean {
	return (
		!ZERO_SHA.test(ref.localSha) &&
		!ref.localRef.startsWith("refs/tags/") &&
		!ref.remoteRef.startsWith("refs/archive/")
	);
}

/**
 * Whether the fix-commit rule applies. A `probe/*` branch is the lawful way to push what that rule would refuse: a
 * test alone that shows a bug before its fix, an old release's commit to rerun a check on. Every other check still
 * runs on it, and the rule still holds wherever its commits land (a push to `main` checks its own range).
 */
export function needsFixTests(ref: PushRef): boolean {
	return !ref.remoteRef.startsWith("refs/heads/probe/");
}

export interface Plan {
	biome: string[];
	/** The surface policy: `only` names the files its per-file rules read (null: the whole tree); null when it has nothing to read. */
	surfaces: { only: string[] | null } | null;
	types: boolean;
	/** A renderer change: the first-screen budget applies. */
	budget: boolean;
	/** The Rust tables `momo_app` keeps or their captured TypeScript copy changed (scripts/check-captured-tables.ts). */
	tables: boolean;
	peers: boolean;
}

/** A change to a lint itself or to the duplicate rules' allow list: the per-file rules run on the whole tree. */
const LINT_SOURCE = /^scripts\/lint-[^/]+\.(?:mjs|json)$/;
/** What the surface policy reads: renderer styles, app and bridge TypeScript, and browser fixtures. */
const SURFACE_INPUT =
	/^(?:src\/.*\.tsx?|src\/renderer\/.*\.css|e2e\/.*\.(?:[cm]?[jt]sx?|css|html|json)|resources\/gui-bridge\/.*\.ts)$/;
/** What the typechecker reads: TypeScript, the JSON it imports and the configuration that decides how. */
const TYPE_INPUT = /\.[cm]?tsx?$|^tsconfig[^/]*\.json$|^package\.json$|^bun\.lock$|^(?:src|e2e|scripts)\/.*\.json$/;

/** Which checks a change needs, from its changed files (repository-relative, forward slashes). */
export function planGate(files: readonly string[], deleted: readonly string[] = []): Plan {
	const scope = changedScope(files);
	const inputs = [...files, ...deleted];
	const lintChanged = scope.files.some(file => LINT_SOURCE.test(file));
	const surfaceFiles = scope.files.filter(file => SURFACE_INPUT.test(file));
	return {
		biome: biomeFiles(scope.files),
		surfaces: lintChanged || surfaceFiles.length > 0 ? { only: lintChanged ? null : surfaceFiles } : null,
		types: scope.files.some(file => TYPE_INPUT.test(file)),
		budget: scope.files.some(file => /^src\/(?:renderer|shared)\//.test(file)),
		tables: inputs.some(file => CAPTURED_TABLE_INPUT.test(file)),
		// The contract scans every crate for callers, including callers removed by this push.
		peers: inputs.some(
			file =>
				file === "package.json" ||
				file === PEER_CONTRACT ||
				file === "scripts/check-contracts.ts" ||
				/^native\/momo\/crates\/[^/]+\/src\/.*\.rs$|^src\/shared\/.*\.tsx?$/.test(file),
		),
	};
}

/** What the checks read: the top-level files, these folders and the JSON the code imports from `native/`. */
const COPIED_DIRS = ["src", "e2e", "scripts", "resources"];
const WORKSPACE = "native/momo";
const INPUT_PATHS = [...COPIED_DIRS, WORKSPACE, ":(glob)native/**/*.json", ":(glob)*"];
/** What a move of the copy leaves alone. */
const KEPT_IN_COPY = ["node_modules", ".gate-sha", ".gate.tsbuildinfo"];

/** Whether the copy holds `file` (repository-relative, forward slashes). */
export function isCopied(file: string): boolean {
	if (file.startsWith("native/")) return file.startsWith(`${WORKSPACE}/`) || file.endsWith(".json");
	return !file.includes("/") || COPIED_DIRS.some(dir => file.startsWith(`${dir}/`));
}

const git = (cwd: string, args: string[]): Buffer =>
	execFileSync("git", args, {
		cwd,
		env: withoutGitSelectors(process.env),
		maxBuffer: 1 << 30,
		stdio: ["ignore", "pipe", "pipe"],
	});
const gitText = (cwd: string, args: string[]): string => git(cwd, args).toString("utf8").trim();
const gitInput = (cwd: string, args: string[], input: string): string =>
	execFileSync("git", args, {
		cwd,
		env: withoutGitSelectors(process.env),
		input,
		encoding: "utf8",
		maxBuffer: 1 << 30,
	}).trim();
const hasCommit = (cwd: string, sha: string): boolean => {
	try {
		git(cwd, ["cat-file", "-e", `${sha}^{commit}`]);
		return true;
	} catch {
		return false;
	}
};

/** Git's universal empty tree SHA, used as the diff base for an initial root commit (no `~1` parent). */
const EMPTY_TREE = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";

/** The base a pushed ref is measured from: what the remote already has, else where it left origin/main, else parent or empty tree for a root commit. */
export function rangeBase(cwd: string, ref: PushRef): string {
	if (!ZERO_SHA.test(ref.remoteSha) && hasCommit(cwd, ref.remoteSha)) return ref.remoteSha;
	try {
		return gitText(cwd, ["merge-base", ref.localSha, "origin/main"]);
	} catch {
		return hasCommit(cwd, `${ref.localSha}~1`) ? `${ref.localSha}~1` : EMPTY_TREE;
	}
}

/**
 * The probe branches (`probe/*`, here or as origin's) whose own commits a push to `main` would carry: a probe holds what
 * main must not (a test alone that fails before its fix, an old commit rerun), so its commits never reach main by a
 * merge or a fast-forward. Its fix carries the test again in a commit of its own.
 *
 * A probe's own commits are those of it in the push that no other ref reaches (`refs/heads`, origin's branches, tags;
 * not the probes and not the pushed branch itself), apart from the pushed branch's own first-parent line: a probe
 * that sits on a branch or a release candidate shares their commits, and those land as theirs. Pushing a probe (or a
 * detached HEAD at a probe's tip) to main carries all of its commits. Limit: a probe merged into a branch that is
 * already on origin reads as that branch's.
 */
export function probesInPush(cwd: string, ref: PushRef, base: string): string[] {
	if (ref.remoteRef !== "refs/heads/main" || base === EMPTY_TREE) return [];
	const isProbe = (name: string) => /^refs\/(?:heads|remotes\/origin)\/probe\//.test(name);
	const refs = gitText(cwd, [
		"for-each-ref",
		"--format=%(objectname) %(refname)",
		"refs/heads/",
		"refs/remotes/",
		"refs/tags/",
	])
		.split("\n")
		.filter(Boolean)
		.map(line => line.split(" ") as [string, string]);
	const probes = refs.filter(([, name]) => isProbe(name));
	if (probes.length === 0) return [];
	let source: string | null = ref.localRef;
	if (source === "HEAD") {
		try {
			source = gitText(cwd, ["symbolic-ref", "-q", "HEAD"]);
		} catch {
			source = null;
		}
	}
	const pushesProbe = source ? isProbe(source) : probes.some(([sha]) => sha === ref.localSha);
	const ownLine = new Set(
		pushesProbe ? [] : gitText(cwd, ["rev-list", "--first-parent", `${base}..${ref.localSha}`]).split("\n"),
	);
	const others = refs.filter(([, name]) => !isProbe(name) && name !== source).map(([sha]) => `^${sha}`);
	return probes
		.filter(([, probe]) => {
			let shared: string;
			try {
				shared = gitText(cwd, ["merge-base", probe, ref.localSha]);
			} catch {
				return false;
			}
			// --stdin: a checkout's refs run past Windows' command-line length.
			const alone = gitInput(cwd, ["rev-list", "--stdin"], [shared, `^${base}`, ...others].join("\n"));
			return alone.split("\n").some(sha => sha && !ownLine.has(sha));
		})
		.map(([, probe]) => probe);
}

function extract(cwd: string, tree: string, sha: string, paths: string[]): void {
	const chunk = 400;
	for (let at = 0; at < paths.length; at += chunk) {
		const tar = git(cwd, ["archive", "--format=tar", sha, "--", ...paths.slice(at, at + chunk)]);
		// cwd, not `-C <path>`: Git for Windows' GNU tar (first on a hook's PATH) reads `C:\…` as a remote host.
		execFileSync("tar", ["-x"], { cwd: tree, input: tar, maxBuffer: 1 << 30 });
	}
}

/** The copy's paths of `sha`: the folders above, the files at its top level and `native/`'s JSON. */
function copiedPaths(cwd: string, sha: string): string[] {
	const paths: string[] = [];
	for (const line of gitText(cwd, ["ls-tree", sha]).split("\n")) {
		const [meta = "", name = ""] = line.split("\t");
		if (COPIED_DIRS.includes(name) || meta.split(" ")[1] === "blob") paths.push(name);
	}
	for (const file of gitText(cwd, ["ls-tree", "-r", "--name-only", sha, "--", "native"]).split("\n")) {
		if (file && !file.startsWith(`${WORKSPACE}/`) && isCopied(file)) paths.push(file);
	}
	if (gitText(cwd, ["ls-tree", "-d", "--name-only", sha, "--", WORKSPACE])) paths.push(WORKSPACE);
	return paths;
}

/** A rename removes one input and adds another. Keep deleted paths out of file-by-file lints. */
function changedPaths(root: string, from: string, to: string) {
	const entries = git(root, ["diff", "--no-renames", "--name-status", "-z", from, to]).toString("utf8").split("\0");
	const files: string[] = [];
	const deleted: string[] = [];
	for (let at = 0; at + 1 < entries.length; at += 2) {
		const file = entries[at + 1];
		if (file) (entries[at] === "D" ? deleted : files).push(file);
	}
	return { files, deleted };
}

/**
 * Make `tree` hold `sha`'s files: all of them the first time (or after a move that failed half way), afterwards only
 * the files that differ from the commit it held, so the typecheck's cache and the node_modules link survive.
 */
export function syncTree(cwd: string, tree: string, sha: string): void {
	fs.mkdirSync(tree, { recursive: true });
	const marker = path.join(tree, ".gate-sha");
	const stamp = fs.existsSync(marker) ? fs.readFileSync(marker, "utf8").trim() : "";
	const held = stamp.startsWith("workspace:") ? stamp.slice("workspace:".length) : "";
	if (held === sha) return;
	fs.rmSync(marker, { force: true });
	if (held && hasCommit(cwd, held)) {
		const { files, deleted } = changedPaths(cwd, held, sha);
		for (const file of deleted.filter(isCopied)) fs.rmSync(path.join(tree, file), { force: true });
		extract(cwd, tree, sha, files.filter(isCopied));
	} else {
		for (const entry of fs.readdirSync(tree)) {
			if (!KEPT_IN_COPY.includes(entry)) fs.rmSync(path.join(tree, entry), { recursive: true, force: true });
		}
		extract(cwd, tree, sha, copiedPaths(cwd, sha));
	}
	fs.writeFileSync(marker, `workspace:${sha}\n`);
}

/** Run `work` while holding the directory `lock`: wait for a live holder, take over a dead one's. */
export async function withMutex<T>(lock: string, work: () => Promise<T>, onWait: () => void): Promise<T> {
	for (let told = false; ; told = true) {
		try {
			fs.mkdirSync(lock);
			fs.writeFileSync(path.join(lock, "pid"), String(process.pid));
			break;
		} catch (error) {
			if ((error as NodeJS.ErrnoException).code !== "EEXIST") throw error;
			const pid = Number(fs.readFileSync(path.join(lock, "pid"), "utf8").trim() || 0);
			if (!pid || !processAlive(pid)) {
				fs.rmSync(lock, { recursive: true, force: true });
				continue;
			}
			if (!told) onWait();
			await sleep(MS_PER_SECOND);
		}
	}
	try {
		return await work();
	} finally {
		fs.rmSync(lock, { recursive: true, force: true });
	}
}

interface StepResult {
	label: string;
	code: number;
	ms: number;
	output: string;
}

function runStep(label: string, command: string[], cwd: string, env = process.env): Promise<StepResult> {
	const started = performance.now();
	const { promise, resolve } = Promise.withResolvers<StepResult>();
	const [file = "", ...args] = command;
	const child = spawn(file, args, { cwd, env: withoutGitSelectors(env), stdio: ["ignore", "pipe", "pipe"] });
	let output = "";
	const collect = (chunk: Buffer) => {
		output += chunk;
	};
	child.stdout.on("data", collect);
	child.stderr.on("data", collect);
	const done = (code: number, extra = "") =>
		resolve({ label, code, ms: performance.now() - started, output: output + extra });
	child.on("error", error => done(1, `${error.message}\n`));
	child.on("close", code => done(code ?? 1));
	return promise;
}

const seconds = (ms: number) => `${(ms / MS_PER_SECOND).toFixed(1)}s`;
const say = (line: string) => console.log(`[pre-push] ${line}`);

/**
 * Whether this working tree holds exactly the files the checks read of the pushed commit: then they run in it (a build's
 * `out/` and the typecheck's cache are warm here), else on a copy of the commit.
 */
export function worktreeHolds(root: string, sha: string): boolean {
	try {
		git(root, ["diff", "--quiet", sha, "--", ...INPUT_PATHS]);
		return gitText(root, ["ls-files", "--others", "--exclude-standard", "--", ...COPIED_DIRS, WORKSPACE]) === "";
	} catch {
		return false;
	}
}

/** The static checks, run in `dir`; `types` is the typecheck's command. */
function staticChecks(plan: Plan, dir: string, modules: string, types: string[]): Array<Promise<StepResult>> {
	const steps: Array<Promise<StepResult>> = [];
	if (plan.peers) steps.push(runStep("paired request contract", PEER_CHECK, dir));
	if (plan.biome.length > 0) {
		const biome = path.join(modules, "@biomejs", "biome", "bin", "biome");
		const command = [process.execPath, biome, "check", "--no-errors-on-unmatched", ...plan.biome];
		steps.push(runStep(`biome check on ${plan.biome.length} file(s)`, command, dir));
	}
	if (plan.surfaces) {
		const files = plan.surfaces.only ? ["--only", ...plan.surfaces.only] : [];
		const label = plan.surfaces.only
			? `surface policy (${plan.surfaces.only.length} file(s) and the duplicate rules)`
			: "surface policy (whole tree)";
		steps.push(runStep(label, ["node", "scripts/lint-surfaces.mjs", ...files], dir));
	}
	if (plan.types) steps.push(runStep("typecheck (incremental)", types, dir));
	return steps;
}

/** The pushed tree has its own incremental typecheck cache. */
function tscCommand(modules: string, buildInfo: string): string[] {
	return [
		"node",
		path.join(modules, "typescript", "bin", "tsc"),
		"--noEmit",
		"--incremental",
		"--tsBuildInfoFile",
		buildInfo,
	];
}

/** The checks on a copy of `sha` (see the header); throws when the copy cannot be made. */
async function copyChecks(root: string, tree: string, sha: string, plan: Plan): Promise<StepResult[]> {
	const modules = path.join(root, "node_modules");
	const synced = performance.now();
	syncTree(root, tree, sha);
	const link = path.join(tree, "node_modules");
	if (!fs.existsSync(link)) fs.symlinkSync(modules, link, "junction");
	say(`copy of ${sha.slice(0, 9)} ready in ${seconds(performance.now() - synced)}`);
	return Promise.all(staticChecks(plan, tree, link, tscCommand(link, ".gate.tsbuildinfo")));
}

// Only gatePush owns a verdict. The on-disk stamp permits retaining Cargo outputs, never skipping a check.
interface PushRust {
	passed?: string;
}

function timed<T>(label: string, work: () => T): T {
	const start = performance.now();
	try {
		return work();
	} finally {
		say(`Rust ${label} (${seconds(performance.now() - start)})`);
	}
}

// A static check can recreate the copy before Rust acquires the lock, even at the same SHA.
function copyIdentity(marker: string) {
	const stat = fs.statSync(marker, { bigint: true });
	return `${fs.readFileSync(marker, "utf8").trim()}:${stat.ino}:${stat.ctimeNs}`;
}

function rustIdentity(tree: string, packages: RustPackage[], tool: ReturnType<typeof pinnedClippy>) {
	const settings = Object.entries(tool.env)
		.filter(([name]) => /^(CARGO_|RUST|CLIPPY_|PATH$|CC$|CXX$|SDKROOT$|MACOSX_DEPLOYMENT_TARGET$)/i.test(name))
		.sort();
	const hash = createHash("sha256").update(JSON.stringify([tree, packages, settings]));
	for (const file of [
		tool.cargo,
		tool.env.RUSTC,
		tool.fmt,
		tool.env.RUSTFMT,
		tool.clippy,
		tool.env.CLIPPY_DRIVER_PATH,
	]) {
		hash.update(createHash("sha256").update(fs.readFileSync(file)).digest());
	}
	return hash.digest("hex");
}

interface RustPackage {
	manifest_path: string;
	name: string;
}

async function checkRust(
	root: string,
	gateDir: string,
	sha: string,
	changed: string[],
	skipped: string[],
	base: string,
	push: PushRust,
): Promise<StepResult[]> {
	const previous = push.passed;
	push.passed = undefined;
	const dir = path.join(gateDir, "tree");
	const target = path.join(gateDir, "clippy-target");
	const stamp = path.join(target, ".gate-sha");
	const marker = path.join(dir, ".gate-sha");
	const held = fs.existsSync(marker) ? copyIdentity(marker) : "";
	const prior = fs.existsSync(stamp) ? fs.readFileSync(stamp, "utf8") : "";
	// A failed sync, interrupted clean or failed check must leave no reusable stamp.
	fs.rmSync(stamp, { force: true });
	timed("sync", () => syncTree(root, dir, sha));
	const workspace = path.join(dir, WORKSPACE);
	const tool = timed("toolchain", () => pinnedClippy(workspace));
	const env = { ...tool.env, CARGO_TARGET_DIR: target, CARGO_BUILD_BUILD_DIR: target, CARGO_BUILD_DIR: target };
	const missing = [tool.fmt, tool.env.RUSTFMT].find(binary => !Bun.which(binary));
	const started = performance.now();
	let packages: RustPackage[];
	try {
		({ packages } = JSON.parse(
			timed("metadata", () =>
				execFileSync(tool.cargo, ["metadata", "--no-deps", "--locked", "--format-version", "1"], {
					cwd: workspace,
					env,
					encoding: "utf8",
					stdio: ["ignore", "pipe", "pipe"],
				}),
			),
		));
	} catch (error) {
		return [{ label: "cargo metadata", code: 1, ms: performance.now() - started, output: String(error) }];
	}
	const canonical = fs.realpathSync(dir);
	const selected = packages.filter(pkg => {
		const prefix = `${path.relative(canonical, path.dirname(pkg.manifest_path)).split(path.sep).join("/")}/`;
		return changed.some(file => file.startsWith(prefix));
	});
	const names = selected.map(pkg => pkg.name);
	// git archive restores commit times. A changed source can predate Cargo's fingerprint.
	// Match the *whole* Git tree, even for a merge with identical parents' contents.
	let key: string | undefined;
	if (!missing) {
		try {
			key = timed("identity", () => rustIdentity(gitText(root, ["rev-parse", `${sha}^{tree}`]), packages, tool));
		} catch {
			say("Rust identity unavailable, cleaning workspace packages");
		}
	}
	const heldSha = /^workspace:([0-9a-f]{40}):/.exec(held)?.[1];
	const warm = key && heldSha && prior === `${held} ${key}\n` && hasCommit(root, heldSha);
	const verdict = JSON.stringify([sha, base, changed, names, key]);
	const results: StepResult[] = [];
	if (warm && heldSha === sha && verdict === previous) {
		results.push({ label: `reused Rust checks from this push (${names.join(", ")})`, code: 0, ms: 0, output: "" });
	} else {
		if (missing) {
			skipped.push(`rustfmt: Rust ${tool.channel} cannot run ${missing}`);
		} else {
			const fmt = await runStep(
				`rustfmt (Rust ${tool.channel})`,
				[tool.fmt, "fmt", "--all", "--check"],
				workspace,
				tool.env,
			);
			results.push(fmt);
			if (fmt.code !== 0) return results;
		}
		if (!selected.length) throw new Error("no changed Rust files belong to a package in the pushed workspace");
		if (!warm) {
			fs.mkdirSync(target, { recursive: true });
			const clean = await runStep(
				"Rust clean",
				[tool.cargo, "clean", "--locked", ...packages.flatMap(pkg => ["-p", pkg.name])],
				workspace,
				env,
			);
			results.push(clean);
			if (clean.code !== 0) return results;
		} else say("Rust clean unnecessary: identical tree, toolchain and synchronized copy");
		const command = [
			tool.clippy,
			"clippy",
			"--locked",
			...names.flatMap(name => ["-p", name]),
			"--all-targets",
			"--",
			"-D",
			"warnings",
		];
		say(`running clippy (${names.join(", ")})`);
		const clippy = await runStep(`clippy (${names.join(", ")}; Rust ${tool.channel})`, command, workspace, env);
		results.push(clippy);
		if (clippy.code !== 0) return results;
	}
	if (key) {
		fs.writeFileSync(stamp, `${copyIdentity(marker)} ${key}\n`, { flag: "wx" });
		push.passed = verdict;
	}
	return results;
}

type Verdict = "passed" | "SKIPPED" | "FAILED";

async function gate(root: string, gitDir: string, ref: PushRef, push: PushRust): Promise<Verdict> {
	const started = performance.now();
	const base = rangeBase(root, ref);
	const { files, deleted } = changedPaths(root, base, ref.localSha);
	const plan = planGate(files, deleted);
	const range = base === EMPTY_TREE ? ref.localSha : `${base}..${ref.localSha}`;
	say(
		`${ref.localRef} -> ${ref.remoteRef}: ${files.length + deleted.length} changed file(s), ${range.replaceAll(SHA, sha => sha.slice(0, 9))}`,
	);
	const probes = probesInPush(root, ref, base);
	if (probes.length > 0) {
		console.error(
			`[pre-push] refused: this push to main carries commits of ${probes.join(", ")}. A probe branch never lands; commit the fix with its test on a branch of its own.`,
		);
		return "FAILED";
	}

	const skipped: string[] = [];
	const results: StepResult[] = needsFixTests(ref)
		? [await runStep("fix commits carry a test", [process.execPath, "scripts/lint-fix-tests.mjs", range], root)]
		: [];
	if (!needsFixTests(ref)) say("probe branch: the fix-commit rule applies where it lands");
	if (plan.tables)
		results.push(
			await runStep(
				"momo_app's Rust tables match captured/meta.json",
				[process.execPath, "scripts/check-captured-tables.ts", ref.localSha],
				root,
			),
		);
	const gateDir = path.join(gitDir, "momo-gate");
	fs.mkdirSync(gateDir, { recursive: true });
	// Include deleted modules: removing one can introduce a warning in a crate that otherwise did not change.
	const rust = [...files, ...deleted].filter(file => file.startsWith(`${WORKSPACE}/crates/`) && file.endsWith(".rs"));
	const staticPlanned = plan.biome.length > 0 || plan.surfaces !== null || plan.types || plan.peers;
	const inPlace = (staticPlanned || plan.budget) && worktreeHolds(root, ref.localSha);
	if (staticPlanned) {
		const modules = path.join(root, "node_modules");
		const wait = () => say("another push of this checkout is running its gate; waiting for it");
		try {
			if (!fs.existsSync(modules)) throw new Error(`no node_modules in ${root}; run .momo/worktree-setup`);
			if (inPlace) {
				say("this working tree is the pushed commit: checking it in place");
				results.push(
					...(await Promise.all(
						staticChecks(
							plan,
							root,
							modules,
							tscCommand(modules, path.join("node_modules", ".cache", "tsc", "check.tsbuildinfo")),
						),
					)),
				);
			} else {
				say("this working tree differs from the pushed commit: checking a copy of the commit");
				const tree = path.join(gateDir, "static-tree");
				results.push(
					...(await withMutex(
						path.join(gateDir, "static-lock"),
						() => copyChecks(root, tree, ref.localSha, plan),
						wait,
					)),
				);
			}
		} catch (error) {
			skipped.push(`static checks: ${(error as Error).message}`);
		}
	}
	if (rust.length) {
		const queued = performance.now();
		try {
			results.push(
				...(await withMutex(
					path.join(gateDir, "lock"),
					() => {
						say(`Rust lock wait (${seconds(performance.now() - queued)})`);
						return checkRust(root, gateDir, ref.localSha, rust, skipped, base, push);
					},
					() => say("waiting for the pushed-tree copy"),
				)),
			);
		} catch (error) {
			skipped.push(`clippy: ${(error as Error).message}`);
		}
	}
	if (plan.budget) {
		const reason = bundleSkipReason(root, inPlace);
		if (reason) skipped.push(`first-screen budget: ${reason}`);
		else say("ok     first-screen budget: out/ was built from the pushed inputs");
	}

	for (const result of results)
		say(`${result.code === 0 ? "ok     " : "FAILED "}${result.label} (${seconds(result.ms)})`);
	for (const reason of skipped) say(`SKIPPED ${reason}`);
	const failed = results.filter(result => result.code !== 0);
	for (const result of failed) console.error(`\n[pre-push] ${result.label}:\n${result.output.trimEnd()}`);
	if (failed.length === 0) {
		const incomplete = skipped.length > 0 || results.length === 0;
		say(
			incomplete
				? `SKIPPED: local verification incomplete; ${results.length} local check(s) passed. Check CI for ${ref.localSha}`
				: `passed in ${seconds(performance.now() - started)}`,
		);
		return incomplete ? "SKIPPED" : "passed";
	}
	say(`FAILED: refused in ${seconds(performance.now() - started)}`);
	fs.writeFileSync(path.join(gateDir, "refused"), `${ref.localSha}\n`);
	console.error(
		"[pre-push] Fix it, commit, push again. A test that shows a bug before its fix, or an old commit to rerun, goes to a `probe/<name>` branch (no fix-commit rule there). `git push --no-verify` is a person's call, never an agent's.",
	);
	return "FAILED";
}

export async function gatePush(root: string, gitDir: string, stdin: string): Promise<number> {
	const refs = parsePushRefs(stdin).filter(isGated);
	const push: PushRust = {};
	let verdict: Verdict = "passed";
	for (const ref of refs) {
		const result = await gate(root, gitDir, ref, push);
		if (result !== "passed") verdict = result;
		if (result === "FAILED") break;
	}
	if (refs.length > 1) say(`push: ${verdict}`);
	return verdict === "FAILED" ? 1 : 0;
}

if (import.meta.main) {
	const root = path.resolve(fileURLToPath(new URL("..", import.meta.url)));
	const gitDir = path.resolve(root, gitText(root, ["rev-parse", "--absolute-git-dir"]));
	process.exit(await gatePush(root, gitDir, fs.readFileSync(0, "utf8")));
}
