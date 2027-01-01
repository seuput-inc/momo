/** Where the scripts that build the repository's Rust (native/memory, native/momo) find cargo. */
import { execFileSync } from "node:child_process";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";

import { workerBudget } from "./worker-budget";

const win = process.platform === "win32";

/** Resolve the build and staging path together, before Cargo can create a missing external mount on the system disk. */
export function cargoTargetDir(
	workspace: string,
	volumes = process.platform === "darwin" ? "/Volumes" : undefined,
): string {
	const configured = process.env.CARGO_TARGET_DIR || "target";
	const target = path.resolve(workspace, configured);
	let parent = path.parse(target).root;
	const components = target.slice(parent.length).split(path.sep);
	if (target === parent || target.toLowerCase() === volumes?.toLowerCase())
		throw new Error(`CARGO_TARGET_DIR must name a build directory under a volume: ${target}`);
	if (path.isAbsolute(configured) && configured.split(win ? /[\\/]/ : "/").includes(".."))
		throw new Error(`CARGO_TARGET_DIR absolute path must not contain '..': ${configured}`);
	if (volumes && target.toLowerCase().startsWith(`${volumes.toLowerCase()}${path.sep}`)) {
		const mount = target.slice(0, volumes.length + 1) + target.slice(volumes.length + 1).split(path.sep)[0];
		const disk = fs.lstatSync(mount, { throwIfNoEntry: false });
		if (!disk?.isDirectory() || disk.dev === fs.statSync(volumes).dev)
			throw new Error(`CARGO_TARGET_DIR volume is not mounted at ${mount}`);
	}
	// Reject links (including Windows junctions) before reading dependencies or writing release binaries.
	for (const part of [...components, "release"]) {
		parent = path.join(parent, part);
		const info = fs.lstatSync(parent, { throwIfNoEntry: false });
		if (!info) break;
		if (info.isSymbolicLink()) {
			if (
				process.platform === "darwin" &&
				["/tmp", "/var"].includes(parent) &&
				fs.realpathSync(parent) === `/private${parent}`
			)
				continue;
			throw new Error(`CARGO_TARGET_DIR contains a symbolic link at ${parent}`);
		}
		if (!info.isDirectory()) throw new Error(`CARGO_TARGET_DIR expected a directory at ${parent}`);
	}
	return target;
}

function findExe(name: string, extra: string[] = []): string | null {
	const exe = win ? `${name}.exe` : name;
	const candidates = [
		...(process.env.PATH ?? "").split(path.delimiter).map(dir => (dir ? path.join(dir, exe) : "")),
		...extra.map(dir => path.join(dir, exe)),
		path.join(os.homedir(), ".cargo", "bin", exe),
	];
	return candidates.find(file => file && fs.existsSync(file)) ?? null;
}

/**
 * `cargo` for the build folder `cwd` (the folder holding rust-toolchain.toml). When rustup is reachable the
 * toolchain file is honoured by asking rustup for the real binary (a non-rustup cargo first on PATH, such as
 * Homebrew's, ignores the file). Without rustup: `cargo` on PATH, else `~/.cargo/bin`.
 */
export function cargoPath(cwd?: string): string | null {
	const plain = findExe("cargo");
	const rustup = findExe("rustup", plain ? [path.dirname(plain)] : []);
	if (!rustup) return plain;
	try {
		const out = execFileSync(rustup, ["which", "cargo"], {
			cwd,
			encoding: "utf8",
			stdio: ["ignore", "pipe", "pipe"],
		}).trim();
		const found = out.split(/\r?\n/).pop() ?? "";
		if (found && fs.existsSync(found)) return found;
	} catch (error) {
		const stderr = String((error as { stderr?: unknown }).stderr ?? "").trim();
		throw new Error(
			`rustup could not resolve cargo for ${cwd ?? process.cwd()} (the toolchain pinned in its rust-toolchain.toml is probably not installed). ` +
				`Install it yourself with \`rustup toolchain install\` there; this script does not install toolchains.${stderr ? `\n${stderr}` : ""}`,
		);
	}
	return plain;
}

/** The `rustc` beside `cargo`. */
export function rustcPath(cargo: string): string {
	return path.join(path.dirname(cargo), win ? "rustc.exe" : "rustc");
}

/** The rustup toolchain a toolchain's own `cargo` belongs to (`<rustup home>/toolchains/<name>/bin/cargo`); undefined for any other cargo. */
export function rustupToolchainOf(cargo: string): string | undefined {
	const bin = path.dirname(cargo);
	const toolchain = path.dirname(bin);
	if (path.basename(bin) !== "bin" || path.basename(path.dirname(toolchain)) !== "toolchains") return undefined;
	return path.basename(toolchain) || undefined;
}

/**
 * The environment to run `cargo` with: its own folder first on PATH, so a toolchain binary found through rustup reaches
 * its rustc. A toolchain's own cargo (what `cargoPath` finds through rustup) also gets that toolchain's `rustc` as
 * `RUSTC` and its name as `RUSTUP_TOOLCHAIN`: cargo runs rustc in a registry crate's own folder, and a crate that ships
 * a rust-toolchain.toml (urlpattern 0.6.0 pins 1.87.0) otherwise gets rustup's proxy choosing that toolchain for it, so
 * the build mixes two rustc versions and fails with E0514. A `RUSTC` or `RUSTUP_TOOLCHAIN` the person set stays.
 *
 * Windows names the variable `Path`: a copy of the environment that kept it beside a new `PATH` handed `Bun.spawn`
 * (build-tauri.ts) the old one, so the toolchain's folder never reached cargo and its `rustc` was rustup's proxy, which
 * is how the E0514 above happened there. The copy keeps one PATH. Only Windows folds the case: on macOS and Linux a
 * `Path` is a variable of its own, and stays.
 */
export function cargoEnv(cargo: string): NodeJS.ProcessEnv {
	const toolchain = rustupToolchainOf(cargo);
	const rustc = rustcPath(cargo);
	const pathKey = (key: string) => (process.platform === "win32" ? key.toUpperCase() : key) === "PATH";
	const inherited = Object.fromEntries(Object.entries(process.env).filter(([key]) => !pathKey(key)));
	return {
		...inherited,
		// A hosted runner owns this job. Cargo can use its native parallelism there.
		...(process.env.RUNNER_ENVIRONMENT !== "github-hosted" && !process.env.CARGO_BUILD_JOBS
			? { CARGO_BUILD_JOBS: String(workerBudget()) }
			: {}),
		...(toolchain && !process.env.RUSTUP_TOOLCHAIN ? { RUSTUP_TOOLCHAIN: toolchain } : {}),
		...(toolchain && !process.env.RUSTC && fs.existsSync(rustc) ? { RUSTC: rustc } : {}),
		PATH: `${path.dirname(cargo)}${path.delimiter}${process.env.PATH ?? ""}`,
	};
}

/** A gate verdict needs the pushed workspace's exact toolchain, not the build scripts' PATH fallback. */
export function pinnedRustfmt(workspace: string) {
	const doc = Bun.TOML.parse(fs.readFileSync(path.join(workspace, "rust-toolchain.toml"), "utf8"));
	const toolchain = "toolchain" in doc ? doc.toolchain : undefined;
	const channel = toolchain && typeof toolchain === "object" && "channel" in toolchain ? toolchain.channel : undefined;
	if (typeof channel !== "string" || !/^\d+\.\d+\.\d+$/.test(channel))
		throw new Error("rust-toolchain.toml does not pin an exact Rust release");
	const rustup = findExe("rustup");
	if (!rustup) throw new Error(`cannot verify Rust ${channel} without rustup; not using PATH cargo`);
	const pin = { RUSTUP_AUTO_INSTALL: "0", RUSTUP_TOOLCHAIN: channel };
	let cargo: string;
	try {
		cargo = execFileSync(rustup, ["which", "--toolchain", channel, "cargo"], {
			cwd: workspace,
			env: { ...process.env, ...pin },
			encoding: "utf8",
			stdio: ["ignore", "pipe", "pipe"],
		}).trim();
	} catch (error) {
		throw new Error(`no installed cargo for Rust ${channel}: ${String(error)}`);
	}
	if (!path.isAbsolute(cargo)) throw new Error(`rustup did not return a cargo path for Rust ${channel}`);
	const sibling = (name: string) => path.join(path.dirname(cargo), win ? `${name}.exe` : name);
	const fmt = sibling("cargo-fmt");
	const rustfmt = sibling("rustfmt");
	for (const binary of [cargo, fmt, rustfmt])
		if (!Bun.which(binary)) throw new Error(`Rust ${channel} cannot run ${binary}`);
	const env = { ...cargoEnv(cargo), ...pin, CARGO: cargo, RUSTFMT: rustfmt, CARGO_NET_OFFLINE: "true" };
	return { channel, fmt, env };
}
