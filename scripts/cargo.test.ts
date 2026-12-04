import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import { cargoEnv, cargoPath, rustcPath, rustupToolchainOf } from "./cargo";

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
