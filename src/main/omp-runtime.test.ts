import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import { core } from "./core/process";
import {
	firstPackageCandidate,
	installedOmpPresence,
	MIN_OMP_VERSION,
	ompBunDefaults,
	ompBunMinimum,
	ompCandidates,
	ompPackageRoot,
	ompPathEnv,
	ompUpdateEnv,
	parseOmpVersion,
	parseUpdateCheck,
	resolveOmp,
	resolveOmpAmong,
	setOmpAccountCheck,
	systemOmp,
	TESTED_OMP_VERSION,
} from "./omp-runtime";
import { RM_TEMP, writeFakeOmp } from "./test-fake-omp";
import { itWithFileSymlinks } from "./test-symlinks";

const originalOverride = process.env.MOMO_OMP;

afterEach(() => {
	if (originalOverride === undefined) delete process.env.MOMO_OMP;
	else process.env.MOMO_OMP = originalOverride;
});

async function fakeOmp(versionLine: string): Promise<{ bin: string; dir: string }> {
	const dir = await fs.mkdtemp(path.join(os.tmpdir(), "momo-runtime-"));
	const bin = await writeFakeOmp(dir, `console.log(${JSON.stringify(versionLine)});\n`);
	return { bin, dir };
}

/** The PATH a fake omp's `env bun` shebang resolves on. */
const LOOKUP_PATH = process.env.PATH ?? "";

/** The first bytes of a Mach-O 64-bit executable (`MH_MAGIC_64`, little-endian on disk). */
const MACHO = Buffer.from([0xcf, 0xfa, 0xed, 0xfe, 0x0c, 0x00, 0x00, 0x01]);

/** A minimal PE: DOS stub, `PE\0\0`, a COFF header with no optional header and the named sections, in order. */
function peWithSection(...sections: string[]): Buffer {
	const file = Buffer.alloc(0x58 + sections.length * 40 + 0x40);
	file.write("MZ", 0, "latin1");
	file.writeUInt32LE(0x40, 0x3c);
	file.write("PE\0\0", 0x40, "latin1");
	file.writeUInt16LE(0x8664, 0x44);
	file.writeUInt16LE(sections.length, 0x46);
	file.writeUInt16LE(0, 0x54);
	for (const [index, section] of sections.entries()) file.write(section, 0x58 + index * 40, "latin1");
	return file;
}

/**
 * Section tables read from the real files (29 Oct 2026): `omp-windows-x64.exe` of omp v18.13.3 (stock's release asset,
 * what its launcher repair writes over `omp.exe`) ends in `.bun`; the `bun_shim_impl.exe` that bun 1.4.3 and 1.4.4
 * embed and write as every global `omp.exe` has none, and neither has `bun.exe` itself.
 */
const REAL_COMPILED_OMP = [
	".text",
	".rdata",
	".data",
	".pdata",
	".bunblt",
	".fptable",
	".tls",
	"_RDATA",
	"__DATA,_",
	"__DATA,_",
	".rsrc",
	".reloc",
	".bun",
];
const REAL_BUN_SHIM = [".text", ".rdata", ".data", ".pdata", ".reloc"];

/** A `bun build --compile` omp for this platform: a Mach-O on macOS (ELF elsewhere), a PE with Bun's `.bun` section on Windows. */
function compiledOmpBytes(): Buffer {
	if (process.platform === "win32") return peWithSection(".bun");
	if (process.platform === "darwin") return MACHO;
	return Buffer.from([0x7f, 0x45, 0x4c, 0x46, 0x02, 0x01]);
}

describe("omp version parsing", () => {
	it("reads the semver out of `omp --version`", () => {
		expect(parseOmpVersion("omp/18.6.1\n")).toBe("18.6.1");
		expect(parseOmpVersion("no version here")).toBeNull();
	});
});

describe("parseUpdateCheck", () => {
	it("reads the installed version when already up to date", async () => {
		await expect(parseUpdateCheck("Current version: 18.6.1\n✔ Already up to date\n")).resolves.toEqual({
			currentVersion: "18.6.1",
			latestVersion: "18.6.1",
		});
	});

	it("reads the newer release on a pending update", async () => {
		await expect(
			parseUpdateCheck(
				"Current version: 18.6.1\r\nCurrent channel: canary\r\nNew version available: 18.7.0-canary.3\r\n",
			),
		).resolves.toEqual({ currentVersion: "18.6.1", latestVersion: "18.7.0-canary.3" });
	});

	it("rejects output it cannot account for", async () => {
		await expect(parseUpdateCheck("Failed to check for updates: offline")).resolves.toBeNull();
		await expect(parseUpdateCheck("Current version: 18.6.1\n")).resolves.toBeNull();
	});
});

describe("omp lookup", () => {
	it("searches PATH before the well-known install locations", () => {
		const candidates = ompCandidates(["/a", "/b"].join(path.delimiter), "/home/u", "darwin");
		expect(candidates).toEqual([
			path.join("/a", "omp"),
			path.join("/b", "omp"),
			path.join("/home/u", ".bun", "bin", "omp"),
			"/opt/homebrew/bin/omp",
			"/usr/local/bin/omp",
		]);
	});

	it("puts the omp directory and ~/.bun/bin on the spawn PATH (the CLI is a bun script)", () => {
		const entries = ompPathEnv("/opt/tools/omp", "/usr/bin").split(path.delimiter);
		expect(entries[0]).toBe("/usr/bin");
		expect(entries).toContain("/opt/tools");
		expect(entries).toContain(path.join(os.homedir(), ".bun", "bin"));
	});

	it("turns bun's transpiler cache off for a session's omp on Windows, where filling it dominates a cold start", () => {
		// Measured on Windows: an empty cache made omp's start 4 s slower than none (thousands of small files behind
		// Defender), and a warm one was still ~0.4 s slower. Elsewhere the default stands.
		expect(ompBunDefaults("win32")).toEqual({ BUN_RUNTIME_TRANSPILER_CACHE_PATH: "0" });
		expect(ompBunDefaults("darwin")).toEqual({});
		expect(ompBunDefaults("linux")).toEqual({});
	});

	it("points stock `omp update` at this omp: its folder first on PATH, and its own Bun root as BUN_INSTALL", async () => {
		const root = await fs.mkdtemp(path.join(os.tmpdir(), "momo-update-env-"));
		try {
			const bunRoot = path.join(root, "custom-bun");
			const bin = path.join(bunRoot, "bin", "omp");
			const other = path.join(root, "elsewhere", "bin");
			const base = [other, "/usr/bin", path.dirname(bin)].join(path.delimiter);
			// Not a `bun install -g` launcher (no package beside it): PATH only, BUN_INSTALL left to the caller.
			expect(ompUpdateEnv(bin, base)).toEqual({
				PATH: ompPathEnv(bin, [path.dirname(bin), other, "/usr/bin"].join(path.delimiter)),
			});
			const pkg = path.join(bunRoot, "install", "global", "node_modules", "@oh-my-pi", "pi-coding-agent");
			await fs.mkdir(pkg, { recursive: true });
			await fs.writeFile(path.join(pkg, "package.json"), '{"name":"@oh-my-pi/pi-coding-agent"}');
			const env = ompUpdateEnv(bin, base);
			expect(env.BUN_INSTALL).toBe(bunRoot);
			expect(env.PATH.split(path.delimiter).slice(0, 3)).toEqual([path.dirname(bin), other, "/usr/bin"]);
		} finally {
			await fs.rm(root, RM_TEMP);
		}
	});

	// Creating the symlink needs Developer Mode or admin rights on Windows.
	it.skipIf(process.platform === "win32")(
		"finds the omp package behind a symlinked bin and a bun shim dir",
		async () => {
			const home = await fs.mkdtemp(path.join(os.tmpdir(), "momo-pkgroot-"));
			try {
				const pkg = path.join(home, ".bun", "install", "global", "node_modules", "@oh-my-pi", "pi-coding-agent");
				await fs.mkdir(path.join(pkg, "dist"), { recursive: true });
				await fs.writeFile(path.join(pkg, "package.json"), JSON.stringify({ name: "@oh-my-pi/pi-coding-agent" }));
				await fs.writeFile(path.join(pkg, "dist", "cli.js"), "");
				const binDir = path.join(home, ".bun", "bin");
				await fs.mkdir(binDir, { recursive: true });
				await fs.symlink(path.join(pkg, "dist", "cli.js"), path.join(binDir, "omp"));
				await fs.writeFile(path.join(binDir, "omp.exe"), "");

				expect(ompPackageRoot(path.join(binDir, "omp"))).toBe(await fs.realpath(pkg));
				// Windows-style shim: not a symlink, found through ~/.bun/install/global.
				expect(ompPackageRoot(path.join(binDir, "omp.exe"))).toBe(
					path.join(binDir, "..", "install", "global", "node_modules", "@oh-my-pi", "pi-coding-agent"),
				);
				expect(ompPackageRoot(path.join(home, "nowhere", "omp"))).toBeNull();
			} finally {
				await fs.rm(home, { recursive: true, force: true });
			}
		},
	);

	it("tells a compiled omp (Bun's standalone build) from the package's launcher", async () => {
		const dir = await fs.mkdtemp(path.join(os.tmpdir(), "momo-compiled-"));
		try {
			const file = (name: string, bytes: Buffer | string) => {
				const target = path.join(dir, name);
				return fs.writeFile(target, bytes).then(() => target);
			};
			const script = await file("cli.js", "#!/usr/bin/env bun\nconsole.log('omp');\n");
			const macho = await file("omp-macho", MACHO);
			const elf = await file("omp-elf", Buffer.from([0x7f, 0x45, 0x4c, 0x46, 0x02, 0x01]));
			const standalone = await file("omp.exe", peWithSection(".bun"));
			// Bun's Windows launcher (`bun_shim_impl.exe`, beside `omp.bunx`) is a PE without the `.bun` section.
			const shim = await file("shim.exe", peWithSection(".text"));
			const npmShim = await file(
				"omp.cmd",
				'@"%dp0%\\node_modules\\@oh-my-pi\\pi-coding-agent\\dist\\cli.js" %*\r\n',
			);

			expect(await firstPackageCandidate([macho, elf, script], "darwin")).toBe(2);
			expect(await firstPackageCandidate([elf], "linux")).toBe(1);
			expect(await firstPackageCandidate([standalone, shim], "win32")).toBe(1);
			expect(await firstPackageCandidate([npmShim], "win32")).toBe(0);
			expect(await firstPackageCandidate([path.join(dir, "missing")], "darwin")).toBe(0);
			const compiled = await file("compiled-real.exe", peWithSection(...REAL_COMPILED_OMP));
			expect(await firstPackageCandidate([compiled], "win32")).toBe(1);
			const bunShim = await file("shim-real.exe", peWithSection(...REAL_BUN_SHIM));
			expect(await firstPackageCandidate([bunShim], "win32")).toBe(0);
			const bun = await file("bun-real.exe", peWithSection(...REAL_COMPILED_OMP.slice(0, -1)));
			expect(await firstPackageCandidate([bun], "win32")).toBe(0);
		} finally {
			await fs.rm(dir, RM_TEMP);
		}
	});

	it("runs the first omp that runs from its package, past a compiled one earlier in the lookup", async () => {
		const dir = await fs.mkdtemp(path.join(os.tmpdir(), "momo-pick-"));
		const usable = await fakeOmp(`omp/${MIN_OMP_VERSION}`);
		const calls = vi.spyOn(core(), "call");
		try {
			const compiled = path.join(dir, "compiled-omp");
			await fs.writeFile(compiled, compiledOmpBytes());
			const second = path.join(dir, "second-compiled-omp");
			await fs.writeFile(second, compiledOmpBytes());
			expect(await resolveOmpAmong([compiled, second, usable.bin], LOOKUP_PATH)).toMatchObject({
				ok: true,
				runtime: { bin: usable.bin, version: MIN_OMP_VERSION },
			});
			expect(calls.mock.calls.filter(([method]) => method === "setup.firstPackageCandidate")).toHaveLength(1);
			expect(await resolveOmpAmong([compiled], LOOKUP_PATH)).toMatchObject({
				ok: false,
				reason: { kind: "compiled", bin: compiled },
			});
			expect(await resolveOmpAmong([], LOOKUP_PATH)).toBeNull();
		} finally {
			calls.mockRestore();
			await fs.rm(dir, RM_TEMP);
			await fs.rm(usable.dir, RM_TEMP);
		}
	});

	it("runs the omp Bun installed past an omp below the minimum earlier in the lookup (one neither Bun nor npm owns, which setup leaves alone)", async () => {
		const old = await fakeOmp("omp/18.0.0");
		const older = await fakeOmp("omp/17.9.0");
		const tested = await fakeOmp(`omp/${TESTED_OMP_VERSION}`);
		const broken = await fakeOmp("no version here");
		try {
			expect(await resolveOmpAmong([old.bin, older.bin, old.bin, tested.bin], LOOKUP_PATH)).toMatchObject({
				ok: true,
				runtime: { bin: tested.bin, version: TESTED_OMP_VERSION },
			});
			// With no usable omp behind it, the refusal is the first one's: that is the omp setup calls outdated.
			expect(await resolveOmpAmong([old.bin, older.bin], LOOKUP_PATH)).toMatchObject({
				ok: false,
				reason: { kind: "too-old", version: "18.0.0", minimum: MIN_OMP_VERSION, bin: old.bin },
			});
			// Only a too-old omp is passed over: one that does not run ends the lookup, as before.
			expect(await resolveOmpAmong([broken.bin, tested.bin], LOOKUP_PATH)).toMatchObject({
				ok: false,
				reason: { kind: "cannot-run", bin: broken.bin },
			});
			expect(await resolveOmpAmong([old.bin, broken.bin, tested.bin], LOOKUP_PATH)).toMatchObject({
				ok: false,
				reason: { kind: "too-old", version: "18.0.0", bin: old.bin },
			});
		} finally {
			for (const fake of [old, older, tested, broken]) await fs.rm(fake.dir, RM_TEMP);
		}
	});

	it("reads the oldest Bun an omp package runs on from its `engines.bun`", async () => {
		const dir = await fs.mkdtemp(path.join(os.tmpdir(), "momo-engines-"));
		try {
			const manifest = (engines: unknown) =>
				fs.writeFile(
					path.join(dir, "package.json"),
					JSON.stringify({ name: "@oh-my-pi/pi-coding-agent", engines }),
				);
			await manifest({ bun: ">=1.4.4" });
			expect(ompBunMinimum(dir)).toBe("1.4.4");
			await manifest({ bun: ">= v1.3.14" });
			expect(ompBunMinimum(dir)).toBe("1.3.14");
			// Only the `>=` form stock publishes is read; anything else names no minimum.
			await manifest({ bun: "^1.4.0" });
			expect(ompBunMinimum(dir)).toBeNull();
			await manifest(undefined);
			expect(ompBunMinimum(dir)).toBeNull();
			expect(ompBunMinimum(null)).toBeNull();
		} finally {
			await fs.rm(dir, RM_TEMP);
		}
	});
});

describe("resolveOmp", () => {
	it("accepts a supported omp and runs subcommands through it", async () => {
		const { bin, dir } = await fakeOmp(`omp/${MIN_OMP_VERSION}`);
		process.env.MOMO_OMP = bin;
		try {
			const resolution = await resolveOmp();
			if (!resolution.ok) throw new Error(resolution.error);
			expect(resolution.runtime).toMatchObject({ bin, version: MIN_OMP_VERSION });
			await expect(resolution.runtime.run(["anything"])).resolves.toMatchObject({
				code: 0,
				stdout: `omp/${MIN_OMP_VERSION}\n`,
			});
		} finally {
			await fs.rm(dir, RM_TEMP);
		}
	});

	// A subcommand that ends without reading its stdin (`omp --version`, a crash on launch) closes the read end
	// while `run` is still writing: the write fails on the stream, not the call.
	it.skipIf(process.platform === "win32")("survives a subcommand that exits without reading its stdin", async () => {
		const dir = await fs.mkdtemp(path.join(os.tmpdir(), "momo-runtime-epipe-"));
		const bin = await writeFakeOmp(
			dir,
			[
				`import * as fs from "node:fs";`,
				`if (process.argv[2] === "--version") console.log("omp/${MIN_OMP_VERSION}");`,
				`else { fs.closeSync(0); console.log("ran"); }`,
			].join("\n"),
		);
		process.env.MOMO_OMP = bin;
		const uncaught: unknown[] = [];
		const onUncaught = (error: unknown) => uncaught.push(error);
		process.on("uncaughtException", onUncaught);
		try {
			const resolution = await resolveOmp();
			if (!resolution.ok) throw new Error(resolution.error);
			// More than a pipe holds, so the write is still going when the child closes its end.
			await expect(
				resolution.runtime.run(["update"], { input: "x".repeat(4 * 1024 * 1024) }),
			).resolves.toMatchObject({
				code: 0,
				stdout: "ran\n",
			});
			expect(uncaught).toEqual([]);
		} finally {
			process.off("uncaughtException", onUncaught);
			await fs.rm(dir, RM_TEMP);
		}
	});

	it("refuses an omp older than the minimum with an update hint", async () => {
		// 18.6.3: the last omp without `AgentSession.disarmPrewalk`.
		const { bin, dir } = await fakeOmp("omp/18.6.3");
		process.env.MOMO_OMP = bin;
		try {
			const resolution = await resolveOmp();
			expect(resolution).toMatchObject({
				ok: false,
				error: expect.stringContaining("updates it on its own"),
				reason: { kind: "too-old", version: "18.6.3", minimum: MIN_OMP_VERSION, bin },
			});
		} finally {
			await fs.rm(dir, RM_TEMP);
		}
	});

	itWithFileSymlinks("reads a bun or npm install's version from its package, never starting omp for it", async () => {
		// A global bun or npm install links `bin/omp` to `<package>/dist/cli.js`; `omp --version` cost 0.3 s per launch.
		const dir = await fs.mkdtemp(path.join(os.tmpdir(), "momo-runtime-"));
		try {
			const pkg = path.join(dir, "node_modules", "@oh-my-pi", "pi-coding-agent");
			await fs.mkdir(path.join(pkg, "dist"), { recursive: true });
			await fs.writeFile(
				path.join(pkg, "package.json"),
				JSON.stringify({ name: "@oh-my-pi/pi-coding-agent", version: MIN_OMP_VERSION }),
			);
			// Never run: it would print another version and fail.
			await fs.writeFile(path.join(pkg, "dist", "cli.js"), "#!/bin/sh\necho omp/1.0.0; exit 1\n", { mode: 0o755 });
			const bin = path.join(dir, "omp");
			await fs.symlink(path.join(pkg, "dist", "cli.js"), bin);
			process.env.MOMO_OMP = bin;
			const resolution = await resolveOmp();
			if (!resolution.ok) throw new Error(resolution.error);
			expect(resolution.runtime).toMatchObject({ bin, version: MIN_OMP_VERSION });
		} finally {
			await fs.rm(dir, RM_TEMP);
		}
	});

	it("probes with --version on the session's PATH and with telemetry off", async () => {
		const dir = await fs.mkdtemp(path.join(os.tmpdir(), "momo-probe-"));
		try {
			const record = path.join(dir, "probe.json");
			const bin = await writeFakeOmp(
				dir,
				[
					`import { writeFileSync } from "node:fs";`,
					`writeFileSync(${JSON.stringify(record)}, JSON.stringify([process.argv.slice(2), process.env.PATH, process.env.OTEL_SDK_DISABLED]));`,
					`console.log("omp/${MIN_OMP_VERSION}");`,
				].join("\n"),
			);
			process.env.MOMO_OMP = bin;
			setOmpAccountCheck(() => false);
			try {
				expect((await systemOmp()).ok).toBe(false);
				expect(await installedOmpPresence()).toEqual({ ok: true, runtime: { bin } });
			} finally {
				setOmpAccountCheck(() => true);
			}
			await expect(fs.stat(record)).rejects.toMatchObject({ code: "ENOENT" });
			const base = [dir, LOOKUP_PATH].join(path.delimiter);
			expect(await resolveOmpAmong([bin], base)).toMatchObject({ ok: true, runtime: { bin } });
			expect(JSON.parse(await fs.readFile(record, "utf8"))).toEqual([["--version"], ompPathEnv(bin, base), "true"]);
		} finally {
			await fs.rm(dir, RM_TEMP);
		}
	});

	it("takes the version from the launcher, not a package found only by its neighboring layout", async () => {
		const { bin, dir } = await fakeOmp(`omp/${MIN_OMP_VERSION}`);
		try {
			const pkg = path.join(path.dirname(bin), "node_modules", "@oh-my-pi", "pi-coding-agent");
			await fs.mkdir(pkg, { recursive: true });
			await fs.writeFile(
				path.join(pkg, "package.json"),
				JSON.stringify({ name: "@oh-my-pi/pi-coding-agent", version: "1.2.3" }),
			);
			expect(ompPackageRoot(bin)).toBe(pkg);
			expect(await resolveOmpAmong([bin], LOOKUP_PATH)).toMatchObject({
				ok: true,
				runtime: { bin, version: MIN_OMP_VERSION },
			});
		} finally {
			await fs.rm(dir, RM_TEMP);
		}
	});

	it("refuses a compiled omp: the bridge loads only into omp run from its package", async () => {
		const dir = await fs.mkdtemp(path.join(os.tmpdir(), "momo-runtime-"));
		try {
			const bin = path.join(dir, process.platform === "win32" ? "omp.exe" : "omp");
			await fs.writeFile(bin, compiledOmpBytes(), { mode: 0o755 });
			process.env.MOMO_OMP = bin;
			const resolution = await resolveOmp();
			expect(resolution).toMatchObject({
				ok: false,
				error: expect.stringContaining("is a compiled build"),
				reason: { kind: "compiled", bin },
			});
		} finally {
			await fs.rm(dir, RM_TEMP);
		}
	});

	itWithFileSymlinks("refuses a package omp whose `engines.bun` the Bun that would run it does not meet", async () => {
		const dir = await fs.mkdtemp(path.join(os.tmpdir(), "momo-runtime-"));
		try {
			const pkg = path.join(dir, "node_modules", "@oh-my-pi", "pi-coding-agent");
			await fs.mkdir(path.join(pkg, "dist"), { recursive: true });
			const manifest = (bun: string) =>
				fs.writeFile(
					path.join(pkg, "package.json"),
					JSON.stringify({ name: "@oh-my-pi/pi-coding-agent", version: MIN_OMP_VERSION, engines: { bun } }),
				);
			await fs.writeFile(path.join(pkg, "dist", "cli.js"), "#!/usr/bin/env bun\n", { mode: 0o755 });
			const bin = path.join(dir, "omp");
			await fs.symlink(path.join(pkg, "dist", "cli.js"), bin);
			process.env.MOMO_OMP = bin;

			await manifest(">=99.0.0");
			const refused = await resolveOmp();
			expect(refused).toMatchObject({
				ok: false,
				error: expect.stringContaining("upgrades Bun on its own"),
				reason: { kind: "bun-too-old", bin, minimum: "99.0.0", bun: expect.any(String) },
			});
			if (refused.ok || refused.reason?.kind !== "bun-too-old") throw new Error("expected bun-too-old");
			expect(refused.reason.bunVersion).toMatch(/^\d+\.\d+\.\d+/);

			await manifest(">=1.0.0");
			const accepted = await resolveOmp();
			if (!accepted.ok) throw new Error(accepted.error);
			expect(accepted.runtime).toMatchObject({ bin, version: MIN_OMP_VERSION });
		} finally {
			await fs.rm(dir, RM_TEMP);
		}
	});

	it("names a missing override instead of searching elsewhere", async () => {
		const missing = path.join(os.tmpdir(), "definitely-not-omp");
		process.env.MOMO_OMP = missing;
		const resolution = await resolveOmp();
		expect(resolution).toEqual({
			ok: false,
			error: expect.stringContaining("MOMO_OMP"),
			reason: { kind: "override-missing", path: missing },
		});
	});
});
