import { spawnSync } from "node:child_process";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import { cargoEnv, cargoPath, cargoTargetDir, rustcPath, rustupToolchainOf } from "./cargo";
import { bunBin } from "./test-bun";

const oldPath = process.env.PATH;
const oldHome = process.env.HOME;
afterEach(() => {
	vi.unstubAllEnvs();
	process.env.PATH = oldPath;
	process.env.HOME = oldHome;
});

function exe(file: string, body: string) {
	fs.writeFileSync(file, `#!/bin/sh\n${body}\n`, { mode: 0o755 });
}

it("resolves Cargo output without creating folders or accepting an absent or stale mount", () => {
	const root = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), "cargo-target-")));
	const target = path.join(root, "disk", "build", "target");
	vi.stubEnv("CARGO_TARGET_DIR", undefined);
	expect(cargoTargetDir(root)).toBe(path.join(root, "target"));
	vi.stubEnv("CARGO_TARGET_DIR", "local target");
	expect(cargoTargetDir(root)).toBe(path.join(root, "local target"));
	vi.stubEnv("CARGO_TARGET_DIR", target);
	expect(() => cargoTargetDir(root, root)).toThrow(/CARGO_TARGET_DIR.*not mounted/);
	expect(fs.existsSync(path.join(root, "disk"))).toBe(false);
	fs.mkdirSync(path.join(root, "disk"));
	expect(() => cargoTargetDir(root, root)).toThrow(/CARGO_TARGET_DIR.*not mounted/);
	expect(cargoTargetDir(root)).toBe(target);
	expect(fs.existsSync(target)).toBe(false);
	vi.stubEnv("CARGO_TARGET_DIR", root);
	expect(() => cargoTargetDir(root, root)).toThrow(/CARGO_TARGET_DIR.*build directory/);
	vi.stubEnv("CARGO_TARGET_DIR", [root, "disk", "..", "target"].join(path.sep));
	expect(() => cargoTargetDir(root, root)).toThrow(/CARGO_TARGET_DIR.*absolute path/);
});

it.skipIf(process.platform !== "darwin").each(["native", "tauri", ...(process.arch === "arm64" ? ["memory"] : [])])(
	"stops build-%s before launching Cargo when the external target is offline",
	build => {
		const home = fs.mkdtempSync(path.join(os.tmpdir(), "cargo-offline-"));
		const result = spawnSync(bunBin(), [path.join(import.meta.dirname, `build-${build}.ts`)], {
			encoding: "utf8",
			env: { HOME: home, PATH: home, CARGO_TARGET_DIR: `/Volumes/${path.basename(home)}/target` },
		});
		expect(result.status).toBe(1);
		expect(result.stderr).toContain("CARGO_TARGET_DIR volume is not mounted");
	},
);

describe.skipIf(process.platform === "win32")("cargoPath", () => {
	it("asks rustup for the pinned toolchain, else uses PATH cargo", () => {
		const tmp = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), "cargo-")));
		const brew = path.join(tmp, "brew");
		const tool = path.join(tmp, "tool");
		const ru = path.join(tmp, "ru");
		for (const d of [brew, tool, ru]) fs.mkdirSync(d);
		exe(path.join(brew, "cargo"), "echo brew");
		exe(path.join(tool, "cargo"), "echo pinned");
		exe(path.join(ru, "rustup"), `[ "$1 $2" = "which cargo" ] && echo ${path.join(tool, "cargo")}`);
		process.env.HOME = tmp;
		process.env.PATH = `${brew}${path.delimiter}${ru}`;
		expect(cargoPath(tmp)).toBe(path.join(tool, "cargo"));
		process.env.PATH = brew;
		expect(cargoPath(tmp)).toBe(path.join(brew, "cargo"));
	});
});

it.skipIf(process.platform === "win32")("resolves pinnedRustfmt without Clippy or a compiler", () => {
	const cwd = fs.mkdtempSync(path.join(os.tmpdir(), "fmt-only-"));
	try {
		fs.writeFileSync(path.join(cwd, "rust-toolchain.toml"), '[toolchain]\nchannel = "1.2.3"\n');
		exe(path.join(cwd, "rustup"), '[ "$*" = "which --toolchain 1.2.3 cargo" ] && echo "$PWD/cargo"');
		for (const name of ["cargo", "cargo-fmt", "rustfmt"]) exe(path.join(cwd, name), "exit 42");
		const script = `import { pinnedRustfmt } from ${JSON.stringify(path.join(import.meta.dirname, "cargo.ts"))};
			const { channel, fmt, env } = pinnedRustfmt(process.cwd());
			console.log(JSON.stringify([channel, fmt, env.RUSTFMT]));`;
		const result = spawnSync(bunBin(), ["-e", script], {
			cwd,
			encoding: "utf8",
			env: { ...process.env, PATH: cwd, HOME: cwd },
		});
		expect(result.status, result.stderr).toBe(0);
		const root = fs.realpathSync(cwd);
		expect(JSON.parse(result.stdout)).toEqual(["1.2.3", path.join(root, "cargo-fmt"), path.join(root, "rustfmt")]);
	} finally {
		fs.rmSync(cwd, { recursive: true, force: true });
	}
});

it("budgets shared machines and respects Cargo parallelism on a dedicated runner", () => {
	vi.stubEnv("CARGO_BUILD_JOBS", undefined);
	vi.stubEnv("RUNNER_ENVIRONMENT", "self-hosted");
	expect(Number(cargoEnv("cargo").CARGO_BUILD_JOBS)).toBeGreaterThan(0);
	vi.stubEnv("RUNNER_ENVIRONMENT", "github-hosted");
	expect(cargoEnv("cargo").CARGO_BUILD_JOBS).toBeUndefined();
	vi.stubEnv("CARGO_BUILD_JOBS", "3");
	expect(cargoEnv("cargo").CARGO_BUILD_JOBS).toBe("3");
});

describe("cargoEnv pins the toolchain a rustup cargo belongs to", () => {
	function toolchainCargo(name: string): string {
		const home = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), "rustup-")));
		const bin = path.join(home, "toolchains", name, "bin");
		fs.mkdirSync(bin, { recursive: true });
		const exe = process.platform === "win32" ? ".exe" : "";
		const cargo = path.join(bin, `cargo${exe}`);
		fs.writeFileSync(cargo, "");
		fs.writeFileSync(path.join(bin, `rustc${exe}`), "");
		return cargo;
	}

	it("gives every rustc run, a registry crate's with its own rust-toolchain.toml included, this toolchain's rustc", () => {
		vi.stubEnv("RUSTC", undefined);
		vi.stubEnv("RUSTUP_TOOLCHAIN", undefined);
		const cargo = toolchainCargo("1.100.0-x86_64-pc-windows-msvc");
		expect(rustupToolchainOf(cargo)).toBe("1.100.0-x86_64-pc-windows-msvc");
		const env = cargoEnv(cargo);
		expect(env.RUSTUP_TOOLCHAIN).toBe("1.100.0-x86_64-pc-windows-msvc");
		expect(env.RUSTC).toBe(rustcPath(cargo));
		expect(env.PATH?.split(path.delimiter)[0]).toBe(path.dirname(cargo));
		// One PATH, whatever the platform calls it (Windows: `Path`), so a spawn cannot pick the copy without the toolchain.
		expect(Object.keys(env).filter(key => key.toUpperCase() === "PATH")).toEqual(["PATH"]);
	});

	it.skipIf(process.platform === "win32")("keeps a variable named Path apart from PATH off Windows", () => {
		vi.stubEnv("Path", "/not/the/search/path");
		const env = cargoEnv(toolchainCargo("1.100.0-aarch64-apple-darwin"));
		expect(env.Path).toBe("/not/the/search/path");
		expect(env.PATH?.split(path.delimiter)[0]).not.toBe("/not/the/search/path");
	});

	it("keeps a RUSTC or RUSTUP_TOOLCHAIN the person set", () => {
		const cargo = toolchainCargo("1.100.0-aarch64-apple-darwin");
		vi.stubEnv("RUSTC", "/opt/custom/rustc");
		vi.stubEnv("RUSTUP_TOOLCHAIN", "nightly");
		const env = cargoEnv(cargo);
		expect(env.RUSTC).toBe("/opt/custom/rustc");
		expect(env.RUSTUP_TOOLCHAIN).toBe("nightly");
	});

	it("sets neither for a cargo outside rustup's toolchains (Homebrew's, a bare name)", () => {
		vi.stubEnv("RUSTC", undefined);
		vi.stubEnv("RUSTUP_TOOLCHAIN", undefined);
		for (const cargo of ["cargo", path.join(path.sep, "opt", "homebrew", "bin", "cargo")]) {
			expect(rustupToolchainOf(cargo)).toBeUndefined();
			const env = cargoEnv(cargo);
			expect(env.RUSTC).toBeUndefined();
			expect(env.RUSTUP_TOOLCHAIN).toBeUndefined();
		}
	});
});
