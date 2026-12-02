import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import { cargoEnv, cargoPath } from "./cargo";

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
