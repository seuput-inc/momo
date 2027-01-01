import { createHash } from "node:crypto";
import * as fs from "node:fs";
import * as path from "node:path";
import { fileURLToPath } from "node:url";
import compatibility from "../src/shared/app-compatibility.json";
import { cargoEnv, cargoPath, cargoTargetDir, rustcPath } from "./cargo";
import { releaseLinkEnv, releaseStripEnv, stripMachO } from "./mac-strip";

export const REPO_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
export const TAURI_DIR = path.join(REPO_ROOT, "native/momo/crates/tauri-shell");
export const RECORD_NAME = "momo-tauri.build.json";
/** The cargo feature that compiles the embedded WebDriver server; only a test build has it, never a released binary. */
export const TEST_AUTOMATION = "test-automation";

export interface TauriBuildRecord {
	engine: "tauri";
	platform: string;
	arch: string;
	binary: string;
	launcher?: string;
	files: Record<string, string>;
	sourceSha256: string;
	rustc: string;
	features: string[];
}

function filesUnder(root: string, relative = "", files: string[] = []): string[] {
	for (const entry of fs.readdirSync(path.join(root, relative), { withFileTypes: true })) {
		if (["target", ".git"].includes(entry.name)) continue;
		// tauri-build writes the capability schemas into the crate's own `gen/` while it compiles: output, not source.
		if (relative === "" && entry.name === "gen") continue;
		const name = path.join(relative, entry.name);
		if (entry.isDirectory()) filesUnder(root, name, files);
		else if (entry.isFile()) files.push(name);
	}
	return files;
}

function sha256(file: string): string {
	return createHash("sha256").update(fs.readFileSync(file)).digest("hex");
}

/**
 * The icons tauri.conf.json names, by repository path. tauri-build puts the `.ico` into the Windows executable's
 * resources (its icon, and Tauri's default window icon there); on macOS `generate_context!` embeds the `.png` decoded to
 * raw RGBA as the default window icon, which macOS windows never show, and, since this crate builds without
 * `custom-protocol` (`dev`), the `.icns` as it is for the Dock. The `.png` is therefore the 64 px
 * `resources/brand/default-window-icon.png`: the 1024 px `icon.png` put 4 MiB of pixels into `momo-shell`.
 */
export function bundleIcons(): string[] {
	const config = JSON.parse(fs.readFileSync(path.join(TAURI_DIR, "tauri.conf.json"), "utf8")) as {
		bundle: { icon: string[] };
	};
	return config.bundle.icon.map(icon =>
		path.relative(REPO_ROOT, path.resolve(TAURI_DIR, icon)).replaceAll(path.sep, "/"),
	);
}

/** Every source file the host is built from, by repository path, with its hash. */
export function sourceFiles(): Map<string, string> {
	const files = new Map<string, string>();
	// Outside the crates: the toolchain, the core's owner (one file the host links from the core crate, `#[path]` in
	// tauri-shell src/cores.rs), the release link arguments build.rs shares with the core (`#[path]`), the core IPC
	// channel manifest (`include_str!` in ipc_router.rs), the core workspace's manifest (it gives `crates/shellenv`, one
	// of its members, its edition and lints), the tray's pictures that tauri-shell/src/tray.rs embeds, and the icons
	// tauri.conf.json names (`bundleIcons`).
	for (const file of [
		"native/momo/rust-toolchain.toml",
		"native/momo/crates/core/src/owner.rs",
		"native/momo/crates/core/release_link.rs",
		"native/momo/crates/base/src/fs/path.rs",
		"native/momo/crates/core/src/ipc/channels.json",
		"native/momo/crates/core/src/ipc/paired-shell.json",
		"native/momo/Cargo.toml",
		"native/momo/.cargo/config.toml",
		"scripts/mac-strip.ts",
		"resources/brand/tray.png",
		"resources/brand/tray@2x.png",
		"resources/brand/trayTemplate.png",
		"resources/brand/trayTemplate@2x.png",
		...bundleIcons(),
	])
		files.set(file, sha256(path.join(REPO_ROOT, file)));
	for (const root of [
		TAURI_DIR,
		...["../shell", "../shell-preview", "../shellenv"].map(dir => path.join(TAURI_DIR, dir)),
	]) {
		for (const name of filesUnder(root).sort()) {
			const file = path.join(root, name);
			files.set(path.relative(REPO_ROOT, file).replaceAll(path.sep, "/"), sha256(file));
		}
	}
	return files;
}

function appVersion(): string {
	return (JSON.parse(fs.readFileSync(path.join(REPO_ROOT, "package.json"), "utf8")) as { version: string }).version;
}

export function sourceSha256(files = sourceFiles()): string {
	const digest = createHash("sha256");
	for (const [name, hash] of files) digest.update(`${name}\0${hash}\0`);
	digest.update(fs.readFileSync(fileURLToPath(import.meta.url)));
	digest.update(JSON.stringify(compatibility));
	// tauri.conf.json takes the app's version from package.json into the host's Windows version resource.
	digest.update(appVersion());
	return digest.digest("hex");
}

function changedSources(before: Map<string, string>, after: Map<string, string>): string[] {
	const names = new Set([...before.keys(), ...after.keys()]);
	return [...names].filter(name => before.get(name) !== after.get(name)).sort();
}

/**
 * The release build's environment on `platform`. macOS: cargo links unstripped (Apple's strip runs on the staged copy,
 * `releaseStripEnv`), each executable exports `_main` alone (`releaseLinkEnv`, which build.rs hands the package's own
 * binaries through `crates/core/release_link.rs`: `momo-shell` and the `Momo` launcher) and the target is the app's
 * floor. Elsewhere nothing, so no `-Wl,` option reaches MSVC's `link.exe`.
 */
export function releaseEnv(platform: string = process.platform): Record<string, string> {
	return {
		...releaseStripEnv(platform),
		...releaseLinkEnv(platform),
		...(platform === "darwin" ? { MACOSX_DEPLOYMENT_TARGET: compatibility.minimumMacOS } : {}),
	};
}

export function stagedDir(): string {
	return path.join(REPO_ROOT, "resources/momo-tauri", `${process.platform}-${process.arch}`);
}

export function checkTauri(target = stagedDir(), testAutomation = false): TauriBuildRecord {
	const record = JSON.parse(fs.readFileSync(path.join(target, RECORD_NAME), "utf8")) as TauriBuildRecord;
	const features = testAutomation ? [TEST_AUTOMATION] : [];
	if (JSON.stringify(record.features) !== JSON.stringify(features)) {
		throw new Error(
			`The staged Tauri host was built with features [${record.features ?? "unrecorded"}], not [${features}]`,
		);
	}
	if (
		record.engine !== "tauri" ||
		record.platform !== process.platform ||
		record.arch !== process.arch ||
		record.sourceSha256 !== sourceSha256()
	) {
		throw new Error("The staged Tauri host does not match this checkout and platform");
	}
	const expected = [process.platform === "win32" ? "momo-shell.exe" : "momo-shell"];
	if (process.platform === "darwin") expected.push("momo-launcher");
	if (JSON.stringify(Object.keys(record.files).sort()) !== JSON.stringify(expected.sort())) {
		throw new Error("The Tauri build record contains unexpected runtime files");
	}
	const actual = fs
		.readdirSync(target)
		.filter(name => name !== RECORD_NAME)
		.sort();
	if (JSON.stringify(actual) !== JSON.stringify(expected)) {
		throw new Error("The Tauri staging folder contains unrecorded runtime files");
	}
	for (const name of expected) {
		if (!fs.lstatSync(path.join(target, name)).isFile()) throw new Error(`Not a regular staged runtime: ${name}`);
		if (sha256(path.join(target, name)) !== record.files[name]) {
			throw new Error(`The staged Tauri runtime changed: ${name}`);
		}
	}
	return record;
}

export async function buildTauri(testAutomation = false): Promise<string> {
	if (!["darwin", "win32"].includes(process.platform)) throw new Error("Momo ships on macOS and Windows only");
	// This entry point has always resolved explicit relative targets from the invoking shell.
	const targetDir = cargoTargetDir(process.env.CARGO_TARGET_DIR ? process.cwd() : TAURI_DIR);
	const cargo = cargoPath(TAURI_DIR);
	if (!cargo) throw new Error("Rust is required to build the Tauri host");
	const bins = ["momo-tauri-shell", ...(process.platform === "darwin" ? ["momo-launcher"] : [])];
	const sourcesBefore = sourceFiles();
	const sourceBefore = sourceSha256(sourcesBefore);
	const env = { ...cargoEnv(cargo), CARGO_TARGET_DIR: targetDir, ...releaseEnv() };
	const features = testAutomation ? [TEST_AUTOMATION] : [];
	const args = ["build", "--locked", "--release", ...features.flatMap(name => ["--features", name])];
	const child = Bun.spawn([cargo, ...args, ...bins.flatMap(name => ["--bin", name])], {
		cwd: TAURI_DIR,
		env,
		stdin: "inherit",
		stdout: "inherit",
		stderr: "inherit",
	});
	if ((await child.exited) !== 0) throw new Error("Tauri host compilation failed");
	const target = stagedDir();
	fs.mkdirSync(target, { recursive: true });
	const binary = process.platform === "win32" ? "momo-shell.exe" : "momo-shell";
	const files: Record<string, string> = {};
	const changed = changedSources(sourcesBefore, sourceFiles());
	if (changed.length > 0)
		throw new Error(`Tauri sources changed during compilation; no build was staged: ${changed.join(", ")}`);
	for (const name of bins) {
		const built = path.join(targetDir, "release", `${name}${process.platform === "win32" ? ".exe" : ""}`);
		const destination = name === "momo-tauri-shell" ? binary : name;
		const output = path.join(target, destination);
		fs.copyFileSync(built, output);
		fs.chmodSync(output, 0o755);
		// macOS: cargo links unstripped (releaseStripEnv); Apple's strip runs on the staged copy.
		stripMachO(output);
		files[destination] = sha256(output);
	}
	const version = Bun.spawnSync([rustcPath(cargo), "--version"], { env });
	if (version.exitCode !== 0) throw new Error("Could not identify the compiler used for the Tauri host");
	const record: TauriBuildRecord = {
		engine: "tauri",
		platform: process.platform,
		arch: process.arch,
		binary,
		...(process.platform === "darwin" ? { launcher: "momo-launcher" } : {}),
		files,
		sourceSha256: sourceBefore,
		rustc: new TextDecoder().decode(version.stdout).trim(),
		features,
	};
	fs.writeFileSync(path.join(target, RECORD_NAME), `${JSON.stringify(record, null, "\t")}\n`);
	return target;
}

if (import.meta.main) {
	const testAutomation = process.argv.includes("--test-automation");
	if (process.argv.includes("--source-sha256")) console.log(sourceSha256());
	else if (process.argv.includes("--check")) console.log(checkTauri(stagedDir(), testAutomation));
	else console.log(await buildTauri(testAutomation));
}
