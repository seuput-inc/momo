import { describe, expect, it } from "vitest";
import { bunBin, ensureBunOnPath, resolveBunBin } from "./test-bun";

describe("resolveBunBin", () => {
	it("prefers an existing BUN_BIN override over PATH and default locations", () => {
		const files = new Set(["/custom/bun", "/usr/local/bin/bun", "/home/u/.bun/bin/bun"]);
		expect(
			resolveBunBin({
				platform: "linux",
				home: "/home/u",
				execPath: "/usr/bin/node",
				env: { BUN_BIN: "/custom/bun", PATH: "/usr/local/bin" },
				exists: file => files.has(file),
			}),
		).toBe("/custom/bun");
	});

	it("uses execPath when already running under Bun", () => {
		const files = new Set(["/opt/bun/bin/bun"]);
		expect(
			resolveBunBin({
				platform: "darwin",
				home: "/Users/u",
				execPath: "/opt/bun/bin/bun",
				env: { PATH: "/usr/bin" },
				exists: file => files.has(file),
			}),
		).toBe("/opt/bun/bin/bun");
	});

	it("finds bun on PATH before falling back to ~/.bun/bin", () => {
		const files = new Set(["/opt/tools/bun", "/home/u/.bun/bin/bun"]);
		expect(
			resolveBunBin({
				platform: "linux",
				home: "/home/u",
				execPath: "/usr/bin/node",
				env: { PATH: "/usr/bin:/opt/tools" },
				exists: file => files.has(file),
			}),
		).toBe("/opt/tools/bun");
	});

	it("falls back to BUN_INSTALL/bin and ~/.bun/bin when bun is absent from PATH", () => {
		const files = new Set(["/home/u/.bun/bin/bun"]);
		expect(
			resolveBunBin({
				platform: "darwin",
				home: "/Users/u",
				execPath: "/usr/local/bin/node",
				env: { PATH: "/usr/bin:/bin", BUN_INSTALL: "/home/u/.bun" },
				exists: file => files.has(file),
			}),
		).toBe("/home/u/.bun/bin/bun");

		const homeFiles = new Set(["/Users/u/.bun/bin/bun"]);
		expect(
			resolveBunBin({
				platform: "darwin",
				home: "/Users/u",
				execPath: "/usr/local/bin/node",
				env: { PATH: "/usr/bin:/bin" },
				exists: file => homeFiles.has(file),
			}),
		).toBe("/Users/u/.bun/bin/bun");
	});

	it("resolves bun from a bunx symlink on PATH when ~/.bun/bin is unavailable", () => {
		const files = new Set(["/Users/u/.local/bin/bunx", "/opt/custom-bun/bin/bun"]);
		expect(
			resolveBunBin({
				platform: "darwin",
				home: "/Users/u",
				execPath: "/usr/local/bin/node",
				env: { PATH: "/usr/bin:/Users/u/.local/bin" },
				exists: file => files.has(file),
				realpath: file => (file === "/Users/u/.local/bin/bunx" ? "/opt/custom-bun/bin/bun" : file),
			}),
		).toBe("/opt/custom-bun/bin/bun");
	});

	it("resolves bun.exe on Windows with case-insensitive Path and USERPROFILE", () => {
		const files = new Set(["C:\\Users\\dev\\.bun\\bin\\bun.exe"]);
		expect(
			resolveBunBin({
				platform: "win32",
				execPath: "C:\\Program Files\\nodejs\\node.exe",
				env: { Path: "C:\\Windows\\System32", USERPROFILE: "C:\\Users\\dev" },
				exists: file => files.has(file),
			}),
		).toBe("C:\\Users\\dev\\.bun\\bin\\bun.exe");
	});

	it("returns null from resolveBunBin and bare 'bun' from bunBin when nothing matches", () => {
		const options = {
			platform: "linux" as const,
			home: "/home/u",
			execPath: "/usr/bin/node",
			env: { PATH: "/usr/bin" },
			exists: () => false,
		};
		expect(resolveBunBin(options)).toBeNull();
		expect(bunBin(options)).toBe("bun");
	});
});

describe("ensureBunOnPath", () => {
	it("appends bun's directory to PATH only when bun is missing from PATH", () => {
		const files = new Set(["/Users/u/.bun/bin/bun"]);
		const env: NodeJS.ProcessEnv = { PATH: "/usr/bin:/bin" };
		expect(
			ensureBunOnPath(env, {
				platform: "darwin",
				home: "/Users/u",
				execPath: "/usr/local/bin/node",
				exists: file => files.has(file),
			}),
		).toBe("/Users/u/.bun/bin/bun");
		expect(env.PATH).toBe("/usr/bin:/bin:/Users/u/.bun/bin");

		// Calling again is a no-op once bun is on PATH.
		expect(
			ensureBunOnPath(env, {
				platform: "darwin",
				home: "/Users/u",
				execPath: "/usr/local/bin/node",
				exists: file => files.has(file),
			}),
		).toBe("/Users/u/.bun/bin/bun");
		expect(env.PATH).toBe("/usr/bin:/bin:/Users/u/.bun/bin");
	});

	it("leaves PATH untouched when bun is already on PATH", () => {
		const files = new Set(["/opt/bin/bun"]);
		const env: NodeJS.ProcessEnv = { PATH: "/opt/bin:/usr/bin" };
		expect(
			ensureBunOnPath(env, {
				platform: "linux",
				home: "/home/u",
				execPath: "/usr/bin/node",
				exists: file => files.has(file),
			}),
		).toBe("/opt/bin/bun");
		expect(env.PATH).toBe("/opt/bin:/usr/bin");
	});
});
