/**
 * Build Momo's own Rust (the cargo workspace in `native/momo/`) for this machine and put it where the app, the
 * tests and packaging read it:
 *
 *   bun run build:native
 *
 * `cargo build --locked --release` over the workspace, then each of `BINARIES` as
 * `.cache/momo-bin/<platform>-<arch>/<name>[.exe]` and next to them `momo.build.json`, the record of THIS
 * build (each binary's SHA-256, the SHA-256 of the sources it was built from, rustc, when). Both are gitignored. The
 * packaging check (`scripts/after-pack.cjs`) holds the shipped bytes to the record.
 *
 * Every binary is built on its own host (release.yml's `mac` and `win` jobs; Linux only for the tests CI runs
 * there). Rust is required: without `cargo` this says how to get it and exits 1.
 *
 *   bun run build:native -- --check
 *
 * builds nothing: it holds the staged binaries to the record and the record to the current sources; any mismatch
 * exits 1.
 *
 *   bun scripts/build-native.ts --ensure
 *
 * (`ensureNative()`: the tests, `bun run dev`, the scripts that run the core) keeps a staged build that passes that
 * check. Otherwise it takes another checkout's staged release build of exactly these sources (`git worktree list`,
 * `stageFromOtherCheckout`): every byte held to that build's record, all binaries or none. Only then does it compile.
 */
import { execFileSync, spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import * as fs from "node:fs";
import * as path from "node:path";
import { fileURLToPath } from "node:url";
import { isRenameBlocked, RENAME_RETRY_MS } from "../resources/gui-bridge/rename-retry";
import compatibility from "../src/shared/app-compatibility.json";
import { withoutGitSelectors } from "../src/shared/git-env";
import { cargoEnv, cargoPath, rustcPath } from "./cargo";
import { releaseLinkEnv, releaseStripEnv, stripMachO } from "./mac-strip";

export const REPO_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
export const NATIVE_DIR = path.join(REPO_ROOT, "native", "momo");
export const BIN_ROOT = path.join(REPO_ROOT, ".cache", "momo-bin");
export const BUILD_MANIFEST = "momo.build.json";
/** The executables the workspace ships, by cargo binary name. */
export const BINARIES = ["momo", "momo-core"] as const;
export type NativeBinary = (typeof BINARIES)[number];

export interface NativeBuildRecord {
	/** File name → SHA-256 of the staged bytes. */
	binaries: Record<string, string>;
	/** SHA-256 of the native release build's source files and recipe. */
	sourceSha256: string;
	platform: string;
	arch: string;
	rustc: string;
	builtAt: string;
	buildSeconds: number;
}

export const binaryFile = (name: NativeBinary, platform: string = process.platform): string =>
	platform === "win32" ? `${name}.exe` : name;

/** Where this machine's build is staged. */
export const stagedDir = (): string => path.join(BIN_ROOT, `${process.platform}-${process.arch}`);

class BuildError extends Error {}

// The shell workspaces build separately. Individual sources shared with core are listed below.
const SEPARATE_CRATES = ["shell", "shell-preview", "tauri-shell"];

export function sourceFiles(root = REPO_ROOT): string[] {
	const files = [
		"scripts/build-native.ts",
		"scripts/cargo.ts",
		"scripts/mac-strip.ts",
		"scripts/mac-signing.json",
		"native/memory/momo.json",
		"scripts/worker-budget.ts",
		"resources/gui-bridge/rename-retry.ts",
		"resources/gui-bridge/wsl/probe-tools.sh",
		"resources/gui-bridge/modes/a2ui-catalog.json",
		"resources/gui-bridge/modes/a2ui-schema.json",
		"resources/gui-bridge/modes/bot-section.json",
		"resources/gui-bridge/modes/bot-write-policy.json",
		"resources/gui-bridge/modes/context-compiler.json",
		"resources/gui-bridge/modes/default-browser-section.json",
		"resources/gui-bridge/modes/person-sections.json",
		"resources/gui-bridge/shell-delete-policy.json",
		"resources/gui-bridge/turn-scope-policy.json",
		"resources/gui-bridge/worker-contract.json",
		"src/shared/native-agent-templates.json",
		"src/shared/app-compatibility.json",
		"src/shared/omp-minimum.json",
		"src/shared/ipc-error-codes.ts",
		"src/shared/ipc-types.ts",
		"native/momo/crates/shell/src/idle_time.rs",
		"native/momo/crates/shell/src/preview_id.rs",
		"native/momo/crates/tauri-shell/src/native_labels.json",
	];
	// `confined`: every entry must be a real file or folder inside that folder, as crates/cli/build.rs requires of the
	// skills it embeds, so neither reads a file elsewhere through a link.
	function walk(dir: string, confined?: string): void {
		for (const entry of fs.readdirSync(path.join(root, dir), { withFileTypes: true })) {
			if (entry.name === ".DS_Store" || entry.name === "target") continue;
			const file = `${dir}/${entry.name}`;
			if (confined !== undefined) {
				if (entry.isSymbolicLink()) {
					throw new BuildError(`${file} is a symbolic link; the built-in skills hold only real files.`);
				}
				const inside = path.relative(
					fs.realpathSync(path.join(root, confined)),
					fs.realpathSync(path.join(root, file)),
				);
				if (inside === "" || inside.startsWith("..") || path.isAbsolute(inside)) {
					throw new BuildError(`${file} resolves outside ${confined}.`);
				}
			}
			if (dir === "native/momo/crates" && SEPARATE_CRATES.includes(entry.name)) continue;
			if (entry.name === "tests" && /^native\/momo\/crates\/[^/]+$/.test(dir)) continue;
			if (entry.isDirectory()) walk(file, confined);
			else files.push(file);
		}
	}
	walk("native/momo");
	// The `momo` CLI embeds the built-in skills (`momo skills get`, crates/cli/build.rs): the checkout's own folder (no
	// link from the checkout down to it, and inside it), then only real files in it.
	const skills = "resources/momo-builtin/skills";
	let prefix = "";
	for (const part of skills.split("/")) {
		prefix = prefix ? `${prefix}/${part}` : part;
		if (fs.lstatSync(path.join(root, prefix)).isSymbolicLink()) {
			throw new BuildError(`${prefix} is a symbolic link; the built-in skills must be the checkout's own folder.`);
		}
	}
	const fromCheckout = path.relative(fs.realpathSync(root), fs.realpathSync(path.join(root, skills)));
	if (fromCheckout === "" || fromCheckout.startsWith("..") || path.isAbsolute(fromCheckout)) {
		throw new BuildError(`${skills} resolves outside the checkout.`);
	}
	walk(skills, skills);
	for (const dir of [".cargo", "native/.cargo"]) {
		if (fs.existsSync(path.join(root, dir))) walk(dir);
	}
	return files.sort();
}

/** The cache lookup and the staged record use the same paths, bytes and build settings. */
export function sourceSha256(root = REPO_ROOT): string {
	const hash = createHash("sha256");
	for (const file of sourceFiles(root)) {
		hash.update(`${file}\0`);
		hash.update(fs.readFileSync(path.join(root, file)));
		hash.update("\0");
	}
	for (const [name, value] of fingerprintEnv()) hash.update(`${name}\0${value}\0`);
	return hash.digest("hex");
}

/** The variables the fingerprint hashes, by name in order: the ones that can change a release build's bytes. */
export function fingerprintEnv(
	env: NodeJS.ProcessEnv = process.env,
	platform: string = process.platform,
): [string, string | undefined][] {
	// Windows names variables without regard to case, and Git Bash hands them on upper-cased (`IMAGEOS`), so there a
	// key is matched and hashed by its upper-cased name; elsewhere `imageos` is a different variable and is left out.
	const windows = platform === "win32";
	const flags = windows ? "i" : "";
	// Only what can change the release build's bytes. A Momo agent session sets `CARGO_BUILD_JOBS` and the dev and test
	// profiles' codegen units from the host's load when it starts (`limit_build_jobs`, agentctl/resources.rs): keying on
	// them made a staged build stale for the next session with another budget, and a worktree whose `target/` was
	// cleaned compiled the same sources again.
	const cargoEnvKey = new RegExp(/^CARGO_(BUILD_(?!JOBS$)|PROFILE_RELEASE_|TARGET_|ENCODED_RUSTFLAGS$)/.source, flags);
	// GitHub's `ImageOS` (macos15, ubuntu24, win25) names the OS a binary is built for; `ImageVersion` (the weekly image
	// build) does not: the toolchain is pinned by rust-toolchain.toml, the macOS floor by app-compatibility.json (the
	// `MACOSX_DEPLOYMENT_TARGET` `buildNative` sets).
	// Keying on it split the `momo-bin` cache while a new image rolled out, `bins-mac` and `mac`/`mac-native` landing
	// on different builds of the same image and each building its own copy.
	const compilerEnvKey = new RegExp(
		/^(RUSTFLAGS|RUSTC|RUSTC_WRAPPER|RUSTC_WORKSPACE_WRAPPER|RUSTUP_TOOLCHAIN|SDKROOT|MACOSX_DEPLOYMENT_TARGET|CC|CFLAGS|LDFLAGS|ImageOS)$/
			.source,
		flags,
	);
	return Object.keys(env)
		.filter(key => cargoEnvKey.test(key) || compilerEnvKey.test(key))
		.map((key): [string, string | undefined] => [windows ? key.toUpperCase() : key, env[key]])
		.sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0));
}

// Cargo resolves a relative CARGO_TARGET_DIR against the build command's working directory.
function releaseDir(workspace: string): string {
	return path.resolve(workspace, process.env.CARGO_TARGET_DIR || "target", "release");
}

/** Refuse to cache a binary if a path dependency or include! starts reading outside our fingerprint. */
export function checkCompilerInputs(root = REPO_ROOT): void {
	const workspace = path.join(root, "native/momo");
	const files = new Set(sourceFiles(root));
	for (const name of BINARIES) {
		const depInfo = fs.readFileSync(path.join(releaseDir(workspace), `${name}.d`), "utf8").trimEnd();
		const split = depInfo.indexOf(": ");
		if (split < 0) throw new BuildError(`missing Cargo dependencies for ${name}`);
		for (const escaped of depInfo.slice(split + 2).split(/(?<!\\) /)) {
			const input = escaped.replaceAll("\\ ", " ");
			const absolute = path.resolve(workspace, input);
			const file = path.relative(root, absolute).split(path.sep).join("/");
			// A build script's `rerun-if-changed` folder (crates/cli/build.rs watches the skills folder for new topics)
			// is covered when the fingerprint walks its files.
			const folder = fs.statSync(absolute, { throwIfNoEntry: false })?.isDirectory() === true;
			if (folder && [...files].some(each => each.startsWith(`${file}/`))) continue;
			// A build script's generated file (`OUT_DIR`), made from that script and the inputs it names, which are
			// fingerprinted and listed here too.
			const generated = path.relative(releaseDir(workspace), absolute).split(path.sep).join("/");
			if (/^build\/[^/]+(\/[^/]+)?\/out\//.test(generated)) continue;
			if (!files.has(file))
				throw new BuildError(`${name} compiled ${file}, missing from the native build fingerprint`);
		}
	}
}

const sha256 = (file: string): string => createHash("sha256").update(fs.readFileSync(file)).digest("hex");

/** A truncated record from an interrupted older build must be regenerated. */
export function readBuildRecord(file: string): NativeBuildRecord | null {
	try {
		return JSON.parse(fs.readFileSync(file, "utf8")) as NativeBuildRecord;
	} catch (error) {
		if (error instanceof SyntaxError || (error as NodeJS.ErrnoException).code === "ENOENT") return null;
		throw error;
	}
}

/** Holds the staged binaries to their record and the record to this checkout's sources. */
export function checkNative(target: string = stagedDir()): NativeBuildRecord {
	const manifest = path.join(target, BUILD_MANIFEST);
	const record = readBuildRecord(manifest);
	if (!record) throw new BuildError(`${path.relative(REPO_ROOT, manifest)} is missing or incomplete.`);
	if (record.platform !== process.platform || record.arch !== process.arch)
		throw new BuildError(
			`the build record is for ${record.platform}-${record.arch}, not ${process.platform}-${process.arch}.`,
		);
	if (record.sourceSha256 !== sourceSha256())
		throw new BuildError("the binaries were built from other sources than this checkout's native/momo.");
	for (const name of BINARIES) {
		const file = path.join(target, binaryFile(name));
		if (!fs.existsSync(file)) throw new BuildError(`${path.relative(REPO_ROOT, file)} is missing.`);
		const actual = sha256(file);
		if (actual !== record.binaries[binaryFile(name)])
			throw new BuildError(`${binaryFile(name)} hashes to ${actual}; its build record expects another.`);
	}
	return record;
}

/** Publish build outputs before the app can start its core. Held Windows files can be replaced once released. */
function stageFile(dest: string, prepare: (temp: string) => boolean): void {
	const temp = `${dest}.tmp-${process.pid}`;
	try {
		if (prepare(temp)) publish(temp, dest);
	} finally {
		fs.rmSync(temp, { force: true });
	}
}

function publish(temp: string, dest: string): void {
	for (let attempt = 0; ; attempt++) {
		try {
			fs.renameSync(temp, dest);
			return;
		} catch (error) {
			const wait = RENAME_RETRY_MS[attempt];
			if (wait === undefined || !isRenameBlocked(error)) throw error;
			Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, wait);
		}
	}
}

/** A folder or a regular file itself: `lstat` sees a symbolic link (on Windows, a junction too) as neither. */
function isReal(file: string, kind: "folder" | "file"): boolean {
	const stat = fs.lstatSync(file, { throwIfNoEntry: false });
	return kind === "folder" ? stat?.isDirectory() === true : stat?.isFile() === true;
}

/** Parses `git worktree list --porcelain -z`: each checkout's folder, without bare repositories and prunable worktrees. */
export function parseWorktreeList(porcelain: string): string[] {
	const checkouts: string[] = [];
	for (const entry of porcelain.split("\0\0")) {
		const [first, ...attributes] = entry.split("\0").filter(Boolean);
		if (!first?.startsWith("worktree ")) continue;
		if (attributes.some(attribute => attribute === "bare" || attribute.startsWith("prunable"))) continue;
		checkouts.push(first.slice("worktree ".length));
	}
	return checkouts;
}

/** Every checkout of this repository git knows (the main one and its linked worktrees); none when git fails. */
export function repositoryCheckouts(root = REPO_ROOT): string[] {
	const run = spawnSync("git", ["worktree", "list", "--porcelain", "-z"], {
		cwd: root,
		env: withoutGitSelectors(process.env),
		encoding: "utf8",
		stdio: ["ignore", "pipe", "ignore"],
	});
	return run.status === 0 && typeof run.stdout === "string" ? parseWorktreeList(run.stdout) : [];
}

/**
 * Stages in `target` the release build another of `checkouts` staged from exactly `source` (this checkout's
 * `sourceSha256`), so a fresh worktree does not compile what a sibling already did. Only a real folder
 * `<checkout>/.cache/momo-bin/<platform>-<arch>` counts, with real files in it (no link from the checkout down, so
 * nothing outside it is read), and only when every binary copied hashes to what its record names: all of them, or none
 * and the next checkout. Returns the checkout used, or undefined (the caller builds).
 */
export function stageFromOtherCheckout(
	checkouts: string[],
	target: string = stagedDir(),
	source: string = sourceSha256(),
	self: string = REPO_ROOT,
): string | undefined {
	const key = `${process.platform}-${process.arch}`;
	const own = fs.realpathSync(self);
	for (const checkout of checkouts) {
		const temps: string[] = [];
		try {
			if (!path.isAbsolute(checkout) || !isReal(checkout, "folder") || fs.realpathSync(checkout) === own) continue;
			const parts = [".cache", "momo-bin", key];
			if (!parts.every((_, end) => isReal(path.join(checkout, ...parts.slice(0, end + 1)), "folder"))) continue;
			const dir = path.join(checkout, ...parts);
			if (!isReal(path.join(dir, BUILD_MANIFEST), "file")) continue;
			const record = readBuildRecord(path.join(dir, BUILD_MANIFEST));
			if (record?.sourceSha256 !== source || record.platform !== process.platform || record.arch !== process.arch)
				continue;
			const files = BINARIES.map(name => binaryFile(name));
			if (!files.every(file => record.binaries?.[file] && isReal(path.join(dir, file), "file"))) continue;
			fs.mkdirSync(target, { recursive: true });
			const copies: [temp: string, dest: string, sha: string][] = [];
			for (const file of files) {
				const from = path.join(dir, file);
				const sha = record.binaries[file];
				const dest = path.join(target, file);
				const temp = `${dest}.from-${process.pid}`;
				temps.push(temp);
				fs.copyFileSync(from, temp);
				fs.chmodSync(temp, 0o755);
				if (sha256(temp) !== sha) throw new BuildError(`${from} does not hash to its build record`);
				copies.push([temp, dest, sha]);
			}
			// Every byte is the record's: the old record goes before any binary it names is replaced.
			fs.rmSync(path.join(target, BUILD_MANIFEST), { force: true });
			for (const [temp, dest, sha] of copies) {
				// Same bytes already staged: leave the file alone, so a run in another process keeps executing it.
				if (!fs.existsSync(dest) || sha256(dest) !== sha) publish(temp, dest);
			}
			stageFile(path.join(target, BUILD_MANIFEST), temp => {
				fs.writeFileSync(temp, `${JSON.stringify(record, null, "\t")}\n`);
				return true;
			});
			return checkout;
		} catch {
			// A copy that fails, or a sibling replacing its build meanwhile: never this one's.
		} finally {
			for (const temp of temps) fs.rmSync(temp, { force: true });
		}
	}
	return undefined;
}

/** Windows has room to optimize the shared JSON and hub code. A workspace-wide override would also
 * raise the macOS build cost and invalidate the Rust dependency caches (native-rust, Build and staging). */
export function nativeBuildArgs(platform: string = process.platform): string[] {
	const args = ["build", "--locked", "--release", "--workspace"];
	if (platform === "win32") args.push("--config", "profile.release.package.momo-base.opt-level=1");
	return args;
}

/**
 * Builds the workspace and stages its binaries; returns the folder that holds them. cargo decides what is stale, so
 * a second call costs a fraction of a second. `quiet` keeps cargo's progress out of a test run's output.
 */
export function buildNative(options: { quiet?: boolean } = {}): string {
	const cargo = cargoPath(NATIVE_DIR);
	if (!cargo)
		throw new BuildError(
			"Rust is not installed (no `cargo` on PATH or in ~/.cargo/bin). Momo's own native code needs it: install it " +
				"from https://rustup.rs (the toolchain in native/momo/rust-toolchain.toml is picked up automatically) and " +
				"run `bun run build:native` again.",
		);
	const source = sourceSha256();
	const started = Date.now();
	const run = spawnSync(cargo, nativeBuildArgs(), {
		cwd: NATIVE_DIR,
		env: {
			...cargoEnv(cargo),
			...releaseStripEnv(),
			...releaseLinkEnv(),
			// The app's macOS floor (the bundle's `LSMinimumSystemVersion`), as build-tauri.ts builds the shell for.
			...(process.platform === "darwin" ? { MACOSX_DEPLOYMENT_TARGET: compatibility.minimumMacOS } : {}),
			CARGO_BUILD_DEP_INFO_BASEDIR: NATIVE_DIR,
		},
		stdio: options.quiet ? ["ignore", "ignore", "pipe"] : "inherit",
		encoding: "utf8",
	});
	if (run.status !== 0)
		throw new BuildError(`cargo build failed (${run.status ?? run.signal}).${run.stderr ? `\n${run.stderr}` : ""}`);
	checkCompilerInputs();
	if (source !== sourceSha256())
		throw new BuildError("native build inputs changed during compilation; rerun the build.");
	const target = stagedDir();
	fs.mkdirSync(target, { recursive: true });
	const binaries: Record<string, string> = {};
	for (const name of BINARIES) {
		const file = binaryFile(name);
		const built = path.join(releaseDir(NATIVE_DIR), file);
		if (!fs.existsSync(built)) throw new BuildError(`${built} was not produced.`);
		const staged = path.join(target, file);
		stageFile(staged, temp => {
			fs.copyFileSync(built, temp);
			fs.chmodSync(temp, 0o755);
			// macOS: cargo links unstripped (releaseStripEnv); Apple's strip runs on this copy, never on cargo's output.
			stripMachO(temp);
			binaries[file] = sha256(temp);
			// Same bytes already staged: leave the file alone, so a run in another process keeps executing it.
			return !fs.existsSync(staged) || sha256(staged) !== binaries[file];
		});
	}
	const record: NativeBuildRecord = {
		binaries,
		sourceSha256: source,
		platform: process.platform,
		arch: process.arch,
		rustc: execFileSync(rustcPath(cargo), ["--version"], { cwd: NATIVE_DIR, encoding: "utf8" }).trim(),
		builtAt: new Date().toISOString(),
		buildSeconds: Math.round((Date.now() - started) / 1000),
	};
	const manifest = path.join(target, BUILD_MANIFEST);
	const previous = readBuildRecord(manifest);
	const same =
		previous !== null &&
		previous.sourceSha256 === record.sourceSha256 &&
		JSON.stringify(previous.binaries) === JSON.stringify(record.binaries);
	if (!same) {
		stageFile(manifest, temp => {
			fs.writeFileSync(temp, `${JSON.stringify(record, null, "\t")}\n`);
			return true;
		});
	}
	return target;
}

/**
 * The staged binaries for a test or a spec that runs them: what is staged when it is this checkout's build
 * (`checkNative`, no cargo), else another checkout's build of the same sources (`stageFromOtherCheckout`) once it
 * passes the same check here, else a build. Returns the folder that holds them.
 */
export function ensureNative(): string {
	try {
		checkNative();
		return stagedDir();
	} catch (error) {
		if (!(error instanceof BuildError)) throw error;
	}
	const from = stageFromOtherCheckout(repositoryCheckouts());
	if (from !== undefined) {
		try {
			checkNative();
			console.error(`build:native: staged the release build of ${from}, made from the same sources`);
			return stagedDir();
		} catch (error) {
			if (!(error instanceof BuildError)) throw error;
		}
	}
	return buildNative({ quiet: true });
}

if (import.meta.main) {
	try {
		if (process.argv.includes("--source-sha256")) {
			console.log(sourceSha256());
		} else if (process.argv.includes("--check")) {
			const record = checkNative();
			console.log(
				`checked ${path.relative(REPO_ROOT, stagedDir())} (${Object.keys(record.binaries).join(", ")}; built ${record.builtAt})`,
			);
		} else if (process.argv.includes("--ensure")) {
			console.log(path.relative(REPO_ROOT, ensureNative()));
		} else {
			const target = buildNative();
			const sizes = BINARIES.map(name => {
				const file = binaryFile(name);
				return `${file} ${fs.statSync(path.join(target, file)).size} bytes`;
			});
			console.log(`built ${path.relative(REPO_ROOT, target)} (${sizes.join(", ")})`);
		}
	} catch (error) {
		if (!(error instanceof BuildError)) throw error;
		console.error(`build:native: ${error.message}`);
		process.exit(1);
	}
}
