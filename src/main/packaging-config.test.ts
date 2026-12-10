/**
 * Packaging contract of the Tauri shell and historical CEF migration fixtures. Windows retains the NSIS installer;
 * custom `electronDist` (electron-builder.win.yml); macOS is `scripts/package-mac.ts`, which assembles Momo.app
 * itself and uses electron-builder (electron-builder.yml) for the DMG only. Both end in `scripts/after-pack.cjs`.
 * A key the finished bundle depends on can exist in one place and be missing in another — which is how `momo://` deep
 * links came to be dead code in every installed build.
 */
import { createHash } from "node:crypto";
import * as fs from "node:fs";
import { createRequire } from "node:module";
import * as os from "node:os";
import * as path from "node:path";
import { type PlistObject, parsePlistFile, savePlistFile } from "app-builder-lib/out/util/plist";
import { UUID } from "builder-util-runtime";
import { describe, expect, it } from "vitest";
import { parse } from "yaml";
import {
	batchNames,
	discoverTestBinaries,
	MAX_BATCH_CHARS,
	missingLibBinaries,
	parseShardSpec,
	parseTestList,
	runPool,
	selectShard,
	workspaceLibManifests,
} from "../../.github/actions/native-check/unit-shard.mjs";
import { AGENT_DESKTOP_SERVER } from "../../resources/gui-bridge/modes/computer-use-contracts";
import {
	assembleBundle,
	RESOURCE_COPIES,
	rootRequirementArgs,
	signBundle,
	TAURI_COPIES,
} from "../../scripts/package-mac";
import { UPDATE_ASSETS } from "./update-release";

interface BuilderConfig {
	appId?: string;
	productName?: string;
	afterPack?: string;
	asar?: boolean;
	files?: string[];
	npmRebuild?: boolean;
	electronDist?: string;
	afterExtract?: string;
	electronBranding?: unknown;
	electronLanguages?: string[];
	extraResources?: { from: string; to: string }[];
	protocols?: { name: string; schemes?: string[] }[];
	mac?: {
		artifactName?: string;
		identity?: string | null;
		target?: { target?: string; arch?: string[] }[];
	};
	dmg?: { artifactName?: string; icon?: string; background?: string };
	win?: { target?: { target?: string; arch?: string[] }[] };
	nsis?: Record<string, unknown> & { artifactName?: string; include?: string };
}

interface ReleaseWorkflow {
	env: Record<string, string>;
	jobs: Record<string, { steps: { name?: string; run?: string; uses?: string; with?: Record<string, string> }[] }>;
}

const PACKAGE_ROOT = path.join(__dirname, "..", "..");
const require = createRequire(import.meta.url);

type AfterPackHook = (context: {
	electronPlatformName: string;
	appOutDir: string;
	packager: { appInfo: { productFilename: string } };
}) => Promise<void>;

/** The directories a packaged app keeps CEF's locale files in, under `appOutDir`. */
const LOCALE_DIRS: Record<string, { dirs: string[]; ext: string }> = {
	darwin: {
		dirs: ["Momo.app/Contents/Frameworks/Chromium Embedded Framework.framework/Versions/A/Resources"],
		ext: ".lproj",
	},
	win32: { dirs: ["locales"], ext: ".pak" },
};

/** A packaged app's locale directories holding `names` (with the platform's extension). */
async function fakeLocales(appOutDir: string, platform: string, names: string[]): Promise<void> {
	const { dirs, ext } = LOCALE_DIRS[platform] ?? { dirs: [], ext: "" };
	for (const dir of dirs) {
		await fs.promises.rm(path.join(appOutDir, dir), { recursive: true, force: true });
		await fs.promises.mkdir(path.join(appOutDir, dir), { recursive: true });
		for (const name of names) await fs.promises.writeFile(path.join(appOutDir, dir, `${name}${ext}`), "");
	}
}

const AI_MEMORY_SOURCE_FILE = path.join(PACKAGE_ROOT, "native/memory/momo.json");
const AI_MEMORY_PLATFORMS: Record<string, { key: string; binary: string }> = {
	darwin: { key: "darwin-arm64", binary: "ai-memory" },
	win32: { key: "win32-x64", binary: "ai-memory.exe" },
};
/** A tiny stand-in for the 40 MB built binary; `fakeAiMemory` writes it with the build record `bun run build:memory` makes. */
const FAKE_AI_MEMORY = Buffer.from("#!/bin/sh\necho fake ai-memory\n");
const sha256 = (bytes: Uint8Array) => createHash("sha256").update(bytes).digest("hex");

/** What a platform's package copies into the app's resources: Windows' `extraResources`, macOS's `RESOURCE_COPIES`. */
function packagedResources(platform: string): { from: string; to: string }[] {
	if (platform === "darwin") return RESOURCE_COPIES.map(([from, to]) => ({ from, to }));
	const config = parse(fs.readFileSync(path.join(PACKAGE_ROOT, "electron-builder.win.yml"), "utf8")) as BuilderConfig;
	return config.extraResources ?? [];
}

/** The packed app's `ai-memory-bin/<binary>` for `platform` under `appOutDir`. */
async function fakeAiMemory(
	appOutDir: string,
	platform: string,
	bytes: Uint8Array = FAKE_AI_MEMORY,
	mode = 0o755,
): Promise<string> {
	const resources =
		platform === "darwin"
			? path.join(appOutDir, "Momo.app", "Contents", "Resources")
			: path.join(appOutDir, "resources");
	const file = path.join(resources, "ai-memory-bin", AI_MEMORY_PLATFORMS[platform]?.binary ?? "");
	await fs.promises.mkdir(path.dirname(file), { recursive: true });
	await fs.promises.rm(file, { force: true });
	await fs.promises.writeFile(file, bytes, { mode });
	await fs.promises.chmod(file, mode);
	const source = JSON.parse(fs.readFileSync(AI_MEMORY_SOURCE_FILE, "utf8")) as { version: string };
	await fs.promises.writeFile(
		path.join(path.dirname(file), "ai-memory.build.json"),
		JSON.stringify({ version: source.version, binary: path.basename(file), binarySha256: sha256(FAKE_AI_MEMORY) }),
	);
	return file;
}

/** The packed app's `momo-bin/` for `platform` under `appOutDir`, as `bun run build:native` stages it. */
async function fakeNative(
	appOutDir: string,
	platform: string,
	bytes: Uint8Array = FAKE_AI_MEMORY,
	mode = 0o755,
): Promise<void> {
	const hook = require(path.resolve(PACKAGE_ROOT, "scripts/after-pack.cjs")) as {
		NATIVE_BINARIES: Record<string, string[]>;
	};
	const resources =
		platform === "darwin"
			? path.join(appOutDir, "Momo.app", "Contents", "Resources")
			: path.join(appOutDir, "resources");
	const folder = path.join(resources, "momo-bin");
	await fs.promises.rm(folder, { recursive: true, force: true });
	await fs.promises.mkdir(folder, { recursive: true });
	const binaries: Record<string, string> = {};
	for (const name of hook.NATIVE_BINARIES[platform] ?? []) {
		await fs.promises.writeFile(path.join(folder, name), bytes, { mode });
		await fs.promises.chmod(path.join(folder, name), mode);
		binaries[name] = sha256(FAKE_AI_MEMORY);
	}
	await fs.promises.writeFile(path.join(folder, "momo.build.json"), JSON.stringify({ binaries }));
}

const AGENT_DESKTOP_PIN = JSON.parse(
	fs.readFileSync(path.join(PACKAGE_ROOT, "scripts/agent-desktop-pin.json"), "utf8"),
) as { version: string; targets: Record<string, { sha256: string; binaries: string[] }> };
const AGENT_DESKTOP_KEYS: Record<string, string> = { darwin: "darwin-arm64", win32: "win32-x64" };

/**
 * The packed app's `agent-desktop-bin/` for `platform` under `appOutDir`, as `bun run build:agent-desktop` leaves it:
 * every pinned binary (a stand-in's bytes), upstream's LICENSE and the build record; `record` overrides its fields.
 */
async function fakeAgentDesktop(
	appOutDir: string,
	platform: string,
	record: Record<string, unknown> = {},
	mode = 0o755,
): Promise<string> {
	const key = AGENT_DESKTOP_KEYS[platform] ?? "";
	const target = AGENT_DESKTOP_PIN.targets[key] ?? { sha256: "", binaries: [] };
	const directory = path.join(
		platform === "darwin"
			? path.join(appOutDir, "Momo.app", "Contents", "Resources")
			: path.join(appOutDir, "resources"),
		"agent-desktop-bin",
	);
	await fs.promises.rm(directory, { recursive: true, force: true });
	await fs.promises.mkdir(directory, { recursive: true });
	const binaries: Record<string, string> = {};
	for (const name of target.binaries) {
		const bytes = Buffer.from(`#!/bin/sh\necho ${name}\n`);
		await fs.promises.writeFile(path.join(directory, name), bytes, { mode });
		await fs.promises.chmod(path.join(directory, name), mode);
		binaries[name] = sha256(bytes);
	}
	await fs.promises.writeFile(path.join(directory, "LICENSE"), "Apache License");
	await fs.promises.writeFile(
		path.join(directory, "agent-desktop.build.json"),
		JSON.stringify({
			version: AGENT_DESKTOP_PIN.version,
			target: key,
			archiveSha256: target.sha256,
			binaries,
			...record,
		}),
	);
	return directory;
}

const AFTER_PACK = path.resolve(PACKAGE_ROOT, "scripts/after-pack.cjs");
const NODE_PIN = JSON.parse(fs.readFileSync(path.join(PACKAGE_ROOT, "scripts/node-runtime-pin.json"), "utf8")) as {
	version: string;
	targets: Record<string, { sha256: string; binary: string }>;
};
const NODE_KEYS: Record<string, string> = { darwin: "darwin-arm64", win32: "win32-x64" };
const bundleInfo = require(path.join(PACKAGE_ROOT, "scripts/mac-bundle-info.cjs")) as {
	FRAMEWORK: string;
	frameworkRoot: (framework: string) => string;
	HELPERS: { suffix: string; id: string }[];
	HELPER_PREFIXES: string[];
	helperName: (prefix: string, helper: { suffix: string; id: string }) => string;
	PRIVACY: Record<string, string>;
	appInfo: (version: string) => Record<string, unknown>;
};
const FAKE_SHELL = Buffer.from("#!/bin/sh\necho fake momo-shell\n");
/** The macOS bundle's `Contents/MacOS/Momo`: the launcher that starts the shell beside it. */
const FAKE_LAUNCHER = Buffer.from("#!/bin/sh\necho fake momo-launcher\n");
/** CEF's files as the Windows stage holds them (names from `bun run build:shell`); tiny stand-ins for 200 MB of them. */
const WIN_CEF_FILES = ["libcef.dll", "chrome_elf.dll", "icudtl.dat", "resources.pak", "v8_context_snapshot.bin"];

/** A packed app's root, `resources` and the shell's executable path for `platform` under `appOutDir`. */
function packedPaths(appOutDir: string, platform: string) {
	if (platform === "darwin") {
		const contents = path.join(appOutDir, "Momo.app", "Contents");
		return {
			contents,
			resources: path.join(contents, "Resources"),
			frameworks: path.join(contents, "Frameworks"),
			executable: path.join(contents, "MacOS", "Momo"),
			record: path.join(contents, "Resources", "momo-shell.build.json"),
		};
	}
	return {
		contents: appOutDir,
		resources: path.join(appOutDir, "resources"),
		frameworks: appOutDir,
		executable: path.join(appOutDir, "Momo.exe"),
		record: path.join(appOutDir, "momo-shell.build.json"),
	};
}

/**
 * The shell as `bun run build:shell` stages it and a pack lays it out: the executable (under the product's name),
 * CEF's files and a build record listing each file's SHA-256; on macOS also the five helper apps. `record` overrides
 * the record's fields, `files` adds a file the record does not list.
 */
async function fakeShell(
	appOutDir: string,
	platform: string,
	options: { record?: Record<string, unknown>; mode?: number } = {},
): Promise<ReturnType<typeof packedPaths>> {
	const where = packedPaths(appOutDir, platform);
	const mode = options.mode ?? 0o755;
	const binary = platform === "darwin" ? "momo-shell" : "momo-shell.exe";
	const files: Record<string, string> = { [binary]: sha256(FAKE_SHELL) };
	const write = async (file: string, bytes: Uint8Array, fileMode = 0o644) => {
		await fs.promises.mkdir(path.dirname(file), { recursive: true });
		await fs.promises.writeFile(file, bytes, { mode: fileMode });
		await fs.promises.chmod(file, fileMode);
	};
	if (platform === "darwin") {
		files["momo-launcher"] = sha256(FAKE_LAUNCHER);
		await write(where.executable, FAKE_LAUNCHER, mode);
		await write(path.join(path.dirname(where.executable), "momo-shell"), FAKE_SHELL, mode);
	} else await write(where.executable, FAKE_SHELL, mode);
	const cef =
		platform === "darwin"
			? [
					`${bundleInfo.FRAMEWORK}/Versions/A/Chromium Embedded Framework`,
					`${bundleInfo.FRAMEWORK}/Versions/A/Libraries/libEGL.dylib`,
				]
			: WIN_CEF_FILES;
	for (const name of cef) {
		const bytes = Buffer.from(`cef ${name}`);
		files[name] = sha256(bytes);
		await write(path.join(where.frameworks, name), bytes);
	}
	if (platform === "darwin") {
		for (const prefix of bundleInfo.HELPER_PREFIXES) {
			for (const helper of bundleInfo.HELPERS) {
				const name = bundleInfo.helperName(prefix, helper);
				await write(path.join(where.frameworks, `${name}.app`, "Contents", "MacOS", name), FAKE_SHELL, mode);
			}
		}
	}
	await fs.promises.mkdir(path.dirname(where.record), { recursive: true });
	await fs.promises.writeFile(
		where.record,
		JSON.stringify({
			version: "0.1.0",
			platform,
			arch: platform === "darwin" ? "arm64" : "x64",
			binary,
			...(platform === "darwin" ? { launcher: "momo-launcher" } : {}),
			files,
			cef: { version: "156.0.26", archiveSha256: "a".repeat(64) },
			...options.record,
		}),
	);
	return where;
}

/**
 * The pinned Node as `bun run build:node` stages it, in the packed app's `resources/node`: the record names the pin
 * and the bytes; `record` overrides its fields.
 */
async function fakeNode(
	appOutDir: string,
	platform: string,
	options: { record?: Record<string, unknown>; bytes?: Uint8Array; mode?: number } = {},
): Promise<string> {
	const key = NODE_KEYS[platform] ?? "";
	const target = NODE_PIN.targets[key] ?? { sha256: "", binary: "" };
	const directory = path.join(packedPaths(appOutDir, platform).resources, "node");
	await fs.promises.rm(directory, { recursive: true, force: true });
	await fs.promises.mkdir(directory, { recursive: true });
	const bytes = Buffer.from(`#!/bin/sh\necho v${NODE_PIN.version}\n`);
	const file = path.join(directory, target.binary);
	await fs.promises.writeFile(file, options.bytes ?? bytes, { mode: options.mode ?? 0o755 });
	await fs.promises.chmod(file, options.mode ?? 0o755);
	await fs.promises.writeFile(path.join(directory, "LICENSE"), "MIT");
	await fs.promises.writeFile(
		path.join(directory, "node.build.json"),
		JSON.stringify({
			version: NODE_PIN.version,
			target: key,
			archiveSha256: target.sha256,
			binary: target.binary,
			binarySha256: sha256(bytes),
			...options.record,
		}),
	);
	return file;
}

/** The app folder, the licences and (macOS) the Info.plist a pack leaves; `without` leaves one file out. */
async function fakeAppFiles(appOutDir: string, platform: string, without?: string): Promise<void> {
	const where = packedPaths(appOutDir, platform);
	const files = [
		"app/package.json",
		"app/out/main/index.js",
		"app/out/preload/shell.js",
		"app/out/renderer/index.html",
		"LICENSES.chromium.html",
		"LICENSE.cef.txt",
		"LICENSE",
		"NOTICE",
		"THIRD_PARTY_NOTICES.txt",
	];
	for (const name of files) {
		if (name === without) continue;
		await fs.promises.mkdir(path.dirname(path.join(where.resources, name)), { recursive: true });
		await fs.promises.writeFile(path.join(where.resources, name), name);
	}
	if (platform === "darwin") {
		await savePlistFile(path.join(where.contents, "Info.plist"), bundleInfo.appInfo("9.9.9") as PlistObject);
	}
}

/** Everything of a pack but the ai-memory binary, agent-desktop and the native binaries, which each test fakes itself. */
async function fakeShellPack(appOutDir: string, platform: string): Promise<void> {
	await fakeLocales(appOutDir, platform, platform === "darwin" ? ["en", "ko"] : ["en-US", "ko"]);
	await fakeShell(appOutDir, platform);
	await fakeNode(appOutDir, platform);
	await fakeAppFiles(appOutDir, platform);
}

function macConfigs(): { file: string; config: BuilderConfig }[] {
	return fs
		.readdirSync(PACKAGE_ROOT)
		.filter(name => /^electron-builder.*\.yml$/.test(name))
		.map(file => ({
			file,
			config: parse(fs.readFileSync(path.join(PACKAGE_ROOT, file), "utf8")) as BuilderConfig,
		}))
		.filter(entry => entry.config.mac);
}

describe("mac bundle configs", () => {
	const configs = macConfigs();

	it("sees every builder variant sitting in the package root", () => {
		// The guards below iterate this list, so discovery is itself a contract: a
		// new variant must not slip past them unnoticed. electron-builder.trial.yml is
		// a gitignored local override, so it is tolerated but never required.
		expect(
			configs
				.map(entry => entry.file)
				.filter(file => file !== "electron-builder.trial.yml")
				.sort()
				.join(","),
		).toBe("electron-builder.yml");
	});

	it("builds only the Apple Silicon DMG for macOS", () => {
		const main = configs.find(entry => entry.file === "electron-builder.yml")?.config;
		// The legacy update feed adds the ZIP from the release workflow's command line.
		expect(main?.mac?.target).toEqual([{ target: "dmg", arch: ["arm64"] }]);
	});

	it("ships the gui-bridge extension as a plain folder beside the app on both platforms", () => {
		for (const platform of ["darwin", "win32"]) {
			expect(packagedResources(platform), platform).toContainEqual({
				from: "resources/gui-bridge",
				to: "gui-bridge",
			});
		}
	});

	it("wears the generated mark on the DMG, the installer and the Windows icon file", () => {
		const main = parse(fs.readFileSync(path.join(PACKAGE_ROOT, "electron-builder.yml"), "utf8")) as BuilderConfig;
		expect(main.dmg).toMatchObject({ icon: "icon.icns", background: "resources/dmg-background.tiff" });
		for (const platform of ["darwin", "win32"]) {
			expect(packagedResources(platform), platform).toContainEqual({
				from: "resources/brand/app-icon.png",
				to: "app-icon.png",
			});
		}
		const win = parse(fs.readFileSync(path.join(PACKAGE_ROOT, "electron-builder.win.yml"), "utf8")) as BuilderConfig;
		expect(win.nsis).toMatchObject({ installerIcon: "resources/icon.ico", uninstallerIcon: "resources/icon.ico" });
	});

	it("ships the bundled skill packs on both platforms", () => {
		for (const file of ["darwin", "win32"]) {
			expect(packagedResources(file), file).toContainEqual({ from: "resources/momo-builtin", to: "momo-builtin" });
			for (const name of [
				"builtin-packs.json",
				"pstack/pstack-config.json",
				"pstack/UPSTREAM-LICENSE",
				"pstack/adapter.md",
				"pstack/skills/poteto-mode/SKILL.md",
				"pstack/agents/pstack-agent.md",
				"ecc/ecc-config.json",
				"ecc/UPSTREAM-LICENSE",
				"ecc/README.md",
				"ecc/skills/ecc/SKILL.md",
				"ecc/skills/golang-patterns/SKILL.md",
				"ecc/commands/code-review.md",
				"ponytail/skills/ponytail/SKILL.md",
				"interfaces/interfaces-config.json",
				"interfaces/skills/better-interface/SKILL.md",
				"matt/matt-config.json",
				"matt/skills/grilling/SKILL.md",
				"skills/momo/SKILL.md",
				"formal/skills/momo-formal-verify/SKILL.md",
				"formal/skills/momo-formal-verify/assets/toolchain.json",
				"formal/skills/momo-formal-verify/scripts/tlc.ts",
				"formal/skills/momo-formal-verify/scripts/setup.ts",
				"formal/skills/momo-formal-verify/examples/job-lease/formal/manifest.json",
			]) {
				expect(
					fs.existsSync(path.join(PACKAGE_ROOT, "resources/momo-builtin", name)),
					`${file} omits ${name}`,
				).toBe(true);
			}
		}
		expect(fs.existsSync(path.join(PACKAGE_ROOT, "resources/momo-builtin/pstack/plugin.json"))).toBe(false);
		expect(fs.existsSync(path.join(PACKAGE_ROOT, "resources/momo-builtin/ecc/plugin.json"))).toBe(false);
		expect(fs.existsSync(path.join(PACKAGE_ROOT, "resources/momo-builtin/ecc/package.json"))).toBe(false);
		expect(fs.existsSync(path.join(PACKAGE_ROOT, "resources/momo-builtin/formal/plugin.json"))).toBe(false);
	});

	it("ships the agent-desktop root: one stdio server whose command is the executable the spawn names", () => {
		// `-e momo-builtin/agent-desktop` only while the engine is agent-desktop and the executable exists
		// (src/main/agent-desktop.ts); stock expands `${…}` in a plugin root's `.mcp.json` from the omp's env. Its request
		// deadline is pinned against stock in bridge-computer-use-mcp-stock.test.ts.
		const declaration: unknown = JSON.parse(
			fs.readFileSync(path.join(PACKAGE_ROOT, "resources/momo-builtin/agent-desktop/.mcp.json"), "utf8"),
		);
		expect(declaration).toMatchObject({
			mcpServers: {
				[AGENT_DESKTOP_SERVER]: {
					type: "stdio",
					command: "$" + "{MOMO_AGENT_DESKTOP}",
					args: ["mcp"],
				},
			},
		});
	});

	it("keeps Momo's own extension root to its skills", () => {
		const root = path.join(PACKAGE_ROOT, "resources/momo-builtin");
		expect(fs.readdirSync(root).sort()).toEqual([
			"agent-desktop",
			"builtin-packs.json",
			"ecc",
			"formal",
			"interfaces",
			"matt",
			"ponytail",
			"pstack",
			"skills",
		]);
		// The control tools' skill and the emulator skill beside it, named `momo-…` so no user skill shadows it.
		expect(fs.readdirSync(path.join(root, "skills")).sort()).toEqual(["momo", "momo-mobile-emulator"]);
		const skill = fs.readFileSync(path.join(root, "skills/momo/SKILL.md"), "utf8");
		expect(skill).toMatch(/^---\nname: momo\ndescription: \S/);
		const emulator = fs.readFileSync(path.join(root, "skills/momo-mobile-emulator/SKILL.md"), "utf8");
		expect(emulator).toMatch(/^---\nname: momo-mobile-emulator\ndescription: \S/);
	});

	it("ships the formal-verification skill as its own model-invocable root, under a name no installed skill shares", () => {
		// `-e momo-builtin/formal` on every spawn (sidecar-factory.ts). Stock dedups skills by name, so a user's own
		// `formal-verify` (proof-skills, agent-formal-verify) would shadow or rename ours: it is `momo-formal-verify`.
		const root = path.join(PACKAGE_ROOT, "resources/momo-builtin/formal");
		expect(fs.readdirSync(path.join(root, "skills"))).toEqual(["momo-formal-verify"]);
		const skillDir = path.join(root, "skills/momo-formal-verify");
		const skill = fs.readFileSync(path.join(skillDir, "SKILL.md"), "utf8");
		const frontmatter = /^---\n([\s\S]*?)\n---\n/.exec(skill)?.[1] ?? "";
		expect(frontmatter).toMatch(/^name: momo-formal-verify$/m);
		expect(frontmatter).toMatch(/^description: \S/m);
		expect(frontmatter).not.toMatch(/disable-model-invocation|^hide:/m);
		for (const name of ["setup", "tlc", "lean-check", "mutate", "report", "verify-all", "new-lean", "shard"]) {
			expect(fs.existsSync(path.join(skillDir, "scripts", `${name}.ts`)), name).toBe(true);
		}
		const pins = JSON.parse(fs.readFileSync(path.join(skillDir, "assets/toolchain.json"), "utf8")) as {
			tla: { tla2tools: { sha256: string } };
		};
		expect(pins.tla.tla2tools.sha256).toMatch(/^[0-9a-f]{64}$/);
		expect(fs.existsSync(path.join(PACKAGE_ROOT, "LICENSES/proof-skills-MIT.txt"))).toBe(true);
		const notices = fs.readFileSync(path.join(PACKAGE_ROOT, "THIRD_PARTY_NOTICES.txt"), "utf8");
		expect(notices).toContain("proof-skills (https://github.com/opum-ai/proof-skills)");
	});

	it("ships the license texts of vendored code on both platforms", () => {
		for (const platform of ["darwin", "win32"]) {
			expect(packagedResources(platform), platform).toContainEqual({ from: "LICENSES", to: "LICENSES" });
		}
		expect(fs.existsSync(path.join(PACKAGE_ROOT, "LICENSES/Apache-2.0.txt"))).toBe(true);
		expect(fs.existsSync(path.join(PACKAGE_ROOT, "LICENSES/MIT-lobe-icons.txt"))).toBe(true);
		expect(fs.readdirSync(path.join(PACKAGE_ROOT, "src/renderer/assets/provider-marks")).length).toBeGreaterThan(0);
	});

	it("ships Momo's Apache-2.0 LICENSE, its NOTICE and the generated third-party notices on both platforms", () => {
		for (const platform of ["darwin", "win32"]) {
			const resources = packagedResources(platform);
			for (const name of ["LICENSE", "NOTICE", "THIRD_PARTY_NOTICES.txt"]) {
				expect(resources, platform).toContainEqual({ from: name, to: name });
				expect(fs.existsSync(path.join(PACKAGE_ROOT, name)), `${platform}: ${name} is missing`).toBe(true);
			}
			expect(resources, platform).not.toContainEqual(expect.objectContaining({ to: "LICENSE.cef.txt" }));
			const key = platform === "darwin" ? "darwin-arm64" : "win32-x64";
			expect(resources, platform).toContainEqual({ from: `resources/node/${key}`, to: "node" });
		}
		// No installer license page: the license ships as a file, not a click-through.
		const win = parse(fs.readFileSync(path.join(PACKAGE_ROOT, "electron-builder.win.yml"), "utf8")) as BuilderConfig;
		expect(win.nsis).not.toHaveProperty("license");
		const manifest = JSON.parse(fs.readFileSync(path.join(PACKAGE_ROOT, "package.json"), "utf8")) as {
			license?: string;
		};
		expect(manifest.license).toBe("Apache-2.0");
		const license = fs.readFileSync(path.join(PACKAGE_ROOT, "LICENSE"), "utf8");
		expect(license).toMatch(/^\s+Apache License\n\s+Version 2\.0, January 2004\n/);
		expect(license).toContain("\nCopyright 2026 SeuPut\n");
		// Apache-2.0 §4(d): a NOTICE is carried along with every redistribution, so it names
		// the holder and where the vendored code's notices are.
		const notice = fs.readFileSync(path.join(PACKAGE_ROOT, "NOTICE"), "utf8");
		expect(notice).toMatch(/^Momo\nCopyright 2026 SeuPut\n/);
		expect(notice).toContain("THIRD_PARTY_NOTICES.txt");
		const notices = fs.readFileSync(path.join(PACKAGE_ROOT, "THIRD_PARTY_NOTICES.txt"), "utf8");
		// What the shell ships: Node and the shell's own Rust crates. The engine is the system WebView: neither Electron
		// nor CEF ships, so no Chromium notices are owed.
		expect(notices).not.toContain("Chromium Embedded Framework");
		expect(notices).not.toContain("LICENSES.chromium.html");
		expect(notices).toContain("Node.js");
		expect(notices).toContain("Momo's shell library and launcher");
		expect(notices).toContain("Momo's Tauri shell");
		// The vendored code is credited here, not in NOTICE.
		expect(notices).toContain("Mixdog (https://github.com/tribgames/mixdog)");
		expect(notices).toContain("LICENSES/Apache-2.0.txt");
		expect(notices).toContain("@lobehub/icons");
		expect(notices).toContain("LICENSES/MIT-lobe-icons.txt");
	});

	it("ships the shared auto-title contract inside the bridge on macOS and Windows", () => {
		for (const file of ["darwin", "win32"]) {
			const bridge = packagedResources(file).find(resource => resource.to === "gui-bridge");
			expect(bridge?.from, file).toBe("resources/gui-bridge");
			const source = path.join(PACKAGE_ROOT, bridge?.from ?? "", "modes/auto-title-contracts.ts");
			expect(fs.existsSync(source), `${file} omits modes/auto-title-contracts.ts`).toBe(true);
			const core = fs.readFileSync(path.join(PACKAGE_ROOT, "resources/gui-bridge/modes/auto-title-core.ts"), "utf8");
			expect(core).toContain('from "./auto-title-contracts"');
			expect(fs.readFileSync(source, "utf8")).not.toMatch(/^\s*import\s/m);
		}
	});

	it("registers the momo:// scheme that the shell handles (tauri-shell/src/entry.rs), in the NSIS registry entry and the bundle's Info.plist", () => {
		for (const { file, config } of configs) {
			expect(config.mac, `${file} is a mac config`).toBeDefined();
		}
		const win = parse(fs.readFileSync(path.join(PACKAGE_ROOT, "electron-builder.win.yml"), "utf8")) as BuilderConfig;
		expect(win.protocols?.flatMap(protocol => protocol.schemes ?? [])).toContain("momo");
		const urlTypes = bundleInfo.appInfo("1.0.0").CFBundleURLTypes as { CFBundleURLSchemes: string[] }[];
		expect(urlTypes.flatMap(type => type.CFBundleURLSchemes)).toContain("momo");
	});

	it("reads CEF's macOS framework flat, as its own distribution lays it out, and a versioned one too", async () => {
		const directory = await fs.promises.mkdtemp(path.join(os.tmpdir(), "momo-framework-"));
		try {
			const flat = path.join(directory, "flat.framework");
			const versioned = path.join(directory, "versioned.framework");
			await fs.promises.mkdir(path.join(flat, "Resources"), { recursive: true });
			await fs.promises.mkdir(path.join(versioned, "Versions", "A", "Resources"), { recursive: true });
			expect(bundleInfo.frameworkRoot(flat)).toBe(flat);
			expect(bundleInfo.frameworkRoot(versioned)).toBe(path.join(versioned, "Versions", "A"));
		} finally {
			await fs.promises.rm(directory, { recursive: true, force: true });
		}
	});

	it("names the app in every privacy prompt the bundle can trigger", async () => {
		// The signed shell gets its main bundle information from the embedded plist.
		const shell = await parsePlistFile("native/momo/crates/tauri-shell/Info.plist");
		expect(shell).toMatchObject({ NSMicrophoneUsageDescription: bundleInfo.PRIVACY.NSMicrophoneUsageDescription });
		const info = bundleInfo.appInfo("1.0.0");
		for (const key of Object.keys(bundleInfo.PRIVACY)) {
			const value = info[key];
			// Chromium's own default reads "This app needs access to the camera":
			// a prompt that names no product and claims a capability Momo never uses.
			expect(typeof value === "string" && /\bMomo\b/.test(value), key).toBe(true);
		}
		expect(Object.keys(bundleInfo.PRIVACY).sort()).toEqual([
			"NSBluetoothAlwaysUsageDescription",
			"NSBluetoothPeripheralUsageDescription",
			"NSCameraUsageDescription",
			"NSMicrophoneUsageDescription",
		]);
	});

	it("ships an explicit transport policy that leaves ATS on and excepts loopback", () => {
		// A stray NSAllowsArbitraryLoads turns TLS enforcement off app-wide; the stats server is the only cleartext
		// origin, and it is local. Pin both halves instead of trusting the default.
		expect(bundleInfo.appInfo("1.0.0").NSAppTransportSecurity).toEqual({
			NSAllowsArbitraryLoads: false,
			NSAllowsLocalNetworking: true,
		});
	});

	it("fails a macOS bundle whose Info.plist drops the identity or the policy the app depends on", async () => {
		const directory = await fs.promises.mkdtemp(path.join(os.tmpdir(), "momo-bundle-policy-"));
		const afterPack = require(AFTER_PACK).afterPack as AfterPackHook;
		const plistPath = path.join(directory, "Momo.app", "Contents", "Info.plist");
		const run = () =>
			afterPack({
				electronPlatformName: "darwin",
				appOutDir: directory,
				packager: { appInfo: { productFilename: "Momo" } },
			});
		const info = bundleInfo.appInfo("9.9.9") as PlistObject;
		try {
			await fakeShellPack(directory, "darwin");
			await fakeAiMemory(directory, "darwin");
			await fakeAgentDesktop(directory, "darwin");
			await fakeNative(directory, "darwin");
			await expect(run()).resolves.toBeUndefined();
			const broken: [string, PlistObject, RegExp][] = [
				["another bundle id", { ...info, CFBundleIdentifier: "com.example.other" }, /not com\.seuput\.momo/],
				["no momo scheme", { ...info, CFBundleURLTypes: [] }, /no momo:\/\/ scheme/],
				[
					"arbitrary loads",
					{ ...info, NSAppTransportSecurity: { NSAllowsArbitraryLoads: true, NSAllowsLocalNetworking: true } },
					/no explicit transport policy/,
				],
				[
					"an anonymous prompt",
					{ ...info, NSCameraUsageDescription: "This app needs access to the camera" },
					/does not name Momo/,
				],
			];
			for (const [name, plist, message] of broken) {
				await savePlistFile(plistPath, plist);
				await expect(run(), name).rejects.toThrow(message);
			}
			expect(await parsePlistFile(plistPath)).not.toEqual(info);
		} finally {
			await fs.promises.rm(directory, { recursive: true, force: true });
		}
	});

	it("validates historical CEF locale fixtures without imposing them on the system WebView package", async () => {
		const win = parse(fs.readFileSync(path.join(PACKAGE_ROOT, "electron-builder.win.yml"), "utf8")) as BuilderConfig;
		expect(win.electronLanguages).toBeUndefined();
		expect(win.afterPack).toBe("scripts/after-pack.cjs");
		const afterPack = require(AFTER_PACK).afterPack as AfterPackHook;
		const directory = await fs.promises.mkdtemp(path.join(os.tmpdir(), "momo-locales-"));
		const run = (platform: string) =>
			afterPack({
				electronPlatformName: platform,
				appOutDir: directory,
				packager: { appInfo: { productFilename: "Momo" } },
			});
		try {
			for (const platform of ["win32", "darwin"]) {
				await fakeShellPack(directory, platform);
				await fakeAiMemory(directory, platform);
				await fakeAgentDesktop(directory, platform);
				await fakeNative(directory, platform);
			}
			await expect(run("win32")).resolves.toBeUndefined();
			await expect(run("darwin")).resolves.toBeUndefined();
			for (const names of [["ko"], [], ["de", "en-US", "ko"]]) {
				await fakeLocales(directory, "win32", names);
				await expect(run("win32"), names.join(",")).rejects.toThrow(/expected exactly en-US\.pak, ko\.pak/);
			}
			await fakeLocales(directory, "darwin", ["en_GB", "en", "ko"]);
			await expect(run("darwin")).rejects.toThrow(/expected exactly en\.lproj, ko\.lproj/);
		} finally {
			await fs.promises.rm(directory, { recursive: true, force: true });
		}
	});

	describe("the shell, Node and the app folder", () => {
		const afterPack = require(AFTER_PACK).afterPack as AfterPackHook;

		it("fails the package unless CEF and the shell are the bytes the shell build's record names", async () => {
			for (const platform of ["darwin", "win32"]) {
				const directory = await fs.promises.mkdtemp(path.join(os.tmpdir(), "momo-shell-pack-"));
				const run = () =>
					afterPack({
						electronPlatformName: platform,
						appOutDir: directory,
						packager: { appInfo: { productFilename: "Momo" } },
					});
				try {
					await fakeShellPack(directory, platform);
					await fakeAiMemory(directory, platform);
					await fakeAgentDesktop(directory, platform);
					await fakeNative(directory, platform);
					await expect(run(), `${platform} as staged`).resolves.toBeUndefined();
					const where = packedPaths(directory, platform);
					const cefFile = path.join(
						where.frameworks,
						platform === "darwin" ? `${bundleInfo.FRAMEWORK}/Versions/A/Libraries/libEGL.dylib` : "libcef.dll",
					);
					await fs.promises.writeFile(cefFile, "other bytes");
					await expect(run(), `${platform} with another CEF file`).rejects.toThrow(
						/hashes to [0-9a-f]{64}; its build record expects/,
					);
					await fakeShell(directory, platform);
					await fs.promises.rm(cefFile);
					await expect(run(), `${platform} without a CEF file`).rejects.toThrow(
						/is missing; run `bun run build:shell`/,
					);
					await fakeShell(directory, platform);
					await fs.promises.rm(where.record);
					await expect(run(), `${platform} without the record`).rejects.toThrow(
						/momo-shell\.build\.json is missing/,
					);
					await fakeShell(directory, platform, { record: { cef: { version: "x" } } });
					await expect(run(), `${platform}, a record without the CEF archive hash`).rejects.toThrow(
						/names no CEF version/,
					);
					await fakeShell(directory, platform, {
						record: { platform: platform === "darwin" ? "win32" : "darwin" },
					});
					await expect(run(), `${platform}, another platform's record`).rejects.toThrow(/describes/);
					if (platform === "darwin" && process.platform !== "win32") {
						await fakeShell(directory, platform, { mode: 0o644 });
						await expect(run(), "darwin, not executable").rejects.toThrow(/is not executable/);
					}
					await fakeShell(directory, platform);
					await expect(run(), `${platform} restored`).resolves.toBeUndefined();
				} finally {
					await fs.promises.rm(directory, { recursive: true, force: true });
				}
			}
		}, 60_000);

		it("needs every helper app of the macOS bundle to be a copy of the shell executable", async () => {
			const directory = await fs.promises.mkdtemp(path.join(os.tmpdir(), "momo-helpers-pack-"));
			const run = () =>
				afterPack({
					electronPlatformName: "darwin",
					appOutDir: directory,
					packager: { appInfo: { productFilename: "Momo" } },
				});
			try {
				await fakeShellPack(directory, "darwin");
				await fakeAiMemory(directory, "darwin");
				await fakeAgentDesktop(directory, "darwin");
				await fakeNative(directory, "darwin");
				const gpu = path.join(
					directory,
					"Momo.app/Contents/Frameworks/Momo Helper (GPU).app/Contents/MacOS/Momo Helper (GPU)",
				);
				await fs.promises.writeFile(gpu, "another program");
				await expect(run()).rejects.toThrow(/is not a copy of the shell executable/);
				await fs.promises.rm(gpu);
				await expect(run()).rejects.toThrow(/CEF starts its helper.GPU process from that name|is missing/);
			} finally {
				await fs.promises.rm(directory, { recursive: true, force: true });
			}
		}, 60_000);

		it("fails the package without the pinned Node, with another version or with other bytes than its record", async () => {
			for (const platform of ["darwin", "win32"]) {
				const directory = await fs.promises.mkdtemp(path.join(os.tmpdir(), "momo-node-pack-"));
				const run = () =>
					afterPack({
						electronPlatformName: platform,
						appOutDir: directory,
						packager: { appInfo: { productFilename: "Momo" } },
					});
				try {
					await fakeShellPack(directory, platform);
					await fakeAiMemory(directory, platform);
					await fakeAgentDesktop(directory, platform);
					await fakeNative(directory, platform);
					const nodeDir = path.join(packedPaths(directory, platform).resources, "node");
					await fs.promises.rm(nodeDir, { recursive: true });
					await expect(run(), `${platform} without it`).rejects.toThrow(
						/no Node build record or LICENSE; run `bun run build:node`/,
					);
					await fakeNode(directory, platform, { record: { version: "0.0.1" } });
					await expect(run(), `${platform}, another version`).rejects.toThrow(/not the pinned/);
					await fakeNode(directory, platform, { record: { archiveSha256: "b".repeat(64) } });
					await expect(run(), `${platform}, another archive`).rejects.toThrow(/not the pinned/);
					const file = await fakeNode(directory, platform);
					await fs.promises.writeFile(file, "other bytes");
					await expect(run(), `${platform}, other bytes`).rejects.toThrow(/hashes to [0-9a-f]{64}/);
					if (platform === "darwin" && process.platform !== "win32") {
						await fakeNode(directory, platform, { mode: 0o644 });
						await expect(run(), "darwin, not executable").rejects.toThrow(/is not executable/);
					}
					await fakeNode(directory, platform);
					await expect(run(), `${platform} with the pinned Node`).resolves.toBeUndefined();
				} finally {
					await fs.promises.rm(directory, { recursive: true, force: true });
				}
			}
		}, 60_000);

		it("fails the package unless the app is a plain folder holding the main, the page's preload and the renderer, with the notices beside it", async () => {
			for (const platform of ["darwin", "win32"]) {
				const directory = await fs.promises.mkdtemp(path.join(os.tmpdir(), "momo-app-pack-"));
				const run = () =>
					afterPack({
						electronPlatformName: platform,
						appOutDir: directory,
						packager: { appInfo: { productFilename: "Momo" } },
					});
				try {
					await fakeAiMemory(directory, platform);
					await fakeAgentDesktop(directory, platform);
					await fakeNative(directory, platform);
					for (const name of [
						"app/package.json",
						"app/out/main/index.js",
						"app/out/preload/shell.js",
						"app/out/renderer/index.html",
					]) {
						await fakeShellPack(directory, platform);
						await fs.promises.rm(path.join(packedPaths(directory, platform).resources, name));
						await expect(run(), `${platform} without ${name}`).rejects.toThrow(
							/the shell starts the main from a plain/,
						);
					}
					for (const name of ["LICENSES.chromium.html", "LICENSE.cef.txt", "THIRD_PARTY_NOTICES.txt"]) {
						await fakeShellPack(directory, platform);
						await fs.promises.rm(path.join(packedPaths(directory, platform).resources, name));
						await expect(run(), `${platform} without ${name}`).rejects.toThrow(
							/run `bun run stage:cef-licenses`/,
						);
					}
					await fakeShellPack(directory, platform);
					await fs.promises.writeFile(path.join(packedPaths(directory, platform).resources, "app.asar"), "");
					await expect(run(), `${platform} with an asar`).rejects.toThrow(/does not read asar archives/);
				} finally {
					await fs.promises.rm(directory, { recursive: true, force: true });
				}
			}
		}, 60_000);
	});

	describe("the macOS bundle script", () => {
		it.each(["tauri", "cef"] as const)("%s bundle keeps the launcher and Node", async runtime => {
			const repo = await fs.promises.mkdtemp(path.join(os.tmpdir(), "momo-mac-assemble-"));
			const out = path.join(repo, "dist", "mac-arm64");
			try {
				const put = async (name: string, bytes: Uint8Array | string = name) => {
					await fs.promises.mkdir(path.dirname(path.join(repo, name)), { recursive: true });
					await fs.promises.writeFile(path.join(repo, name), bytes);
				};
				await put("package.json", JSON.stringify({ name: "momo", version: "9.9.9", main: "./out/main/index.js" }));
				await put("out/main/index.js");
				await put(`out/preload/${runtime === "tauri" ? "tauri" : "shell"}.js`);
				await put("out/renderer/index.html");
				await put("out/.build-stamp.json");
				await put("out/.used");
				const staged = `resources/${runtime === "tauri" ? "momo-tauri" : "momo-shell"}/darwin-arm64`;
				const files: Record<string, string> = {
					"momo-shell": sha256(FAKE_SHELL),
					"momo-launcher": sha256(FAKE_LAUNCHER),
				};
				await put(`${staged}/momo-shell`, FAKE_SHELL);
				await put(`${staged}/momo-launcher`, FAKE_LAUNCHER);
				for (const name of runtime === "cef"
					? [
							`${bundleInfo.FRAMEWORK}/Versions/A/Chromium Embedded Framework`,
							`${bundleInfo.FRAMEWORK}/Versions/A/Resources/en.lproj/locale.pak`,
							`${bundleInfo.FRAMEWORK}/Versions/A/Resources/ko.lproj/locale.pak`,
						]
					: []) {
					await put(`${staged}/${name}`, name);
					files[name] = sha256(Buffer.from(name));
				}
				await put(
					`${staged}/${runtime === "tauri" ? "momo-tauri" : "momo-shell"}.build.json`,
					JSON.stringify({
						version: "0.1.0",
						platform: "darwin",
						arch: "arm64",
						binary: "momo-shell",
						launcher: "momo-launcher",
						files,
						...(runtime === "tauri" ? { engine: "tauri" } : {}),
						...(runtime === "cef" ? { cef: { version: "156.0.26", archiveSha256: "a".repeat(64) } } : {}),
					}),
				);
				for (const [from] of RESOURCE_COPIES) {
					if (!fs.existsSync(path.join(repo, from)))
						await put(
							from === "resources/gui-bridge" ||
								from.includes("-bin/") ||
								from.endsWith("darwin-arm64") ||
								from === "LICENSES" ||
								from === "resources/momo-builtin"
								? `${from}/marker`
								: from,
						);
				}
				if (runtime === "cef") {
					await put("resources/shell-licenses/darwin-arm64/LICENSES.chromium.html");
					await put("resources/shell-licenses/darwin-arm64/LICENSE.cef.txt");
				} else {
					for (const [from] of TAURI_COPIES) await put(`${from}/runtime.json`);
				}
				const app = assembleBundle(repo, out, undefined, runtime);
				const resources = path.join(app, "Contents", "Resources");
				// The launcher is the app's executable; the shell sits beside it (and in each helper app).
				expect(fs.readFileSync(path.join(app, "Contents", "MacOS", "Momo"))).toEqual(FAKE_LAUNCHER);
				expect(fs.readFileSync(path.join(app, "Contents", "MacOS", "momo-shell"))).toEqual(FAKE_SHELL);
				expect(fs.existsSync(path.join(resources, "app", "out", ".build-stamp.json"))).toBe(false);
				expect(fs.existsSync(path.join(resources, "app", "out", ".used"))).toBe(false);
				expect(
					fs.existsSync(
						path.join(resources, "app", "out", "preload", `${runtime === "tauri" ? "tauri" : "shell"}.js`),
					),
				).toBe(true);
				const info = await parsePlistFile(path.join(app, "Contents", "Info.plist"));
				expect(info).toMatchObject({
					CFBundleIdentifier: "com.seuput.momo",
					CFBundleExecutable: "Momo",
					CFBundleShortVersionString: "9.9.9",
					LSMinimumSystemVersion: runtime === "tauri" ? "14.0.0" : "12.0",
				});
				// Both helper sets: CEF names its helpers after the shell (the process) or the launcher (the bundle).
				expect(bundleInfo.HELPER_PREFIXES).toEqual(["Momo", "momo-shell"]);
				for (const prefix of runtime === "cef" ? bundleInfo.HELPER_PREFIXES : []) {
					for (const helper of bundleInfo.HELPERS) {
						const name = bundleInfo.helperName(prefix, helper);
						const helperPlist = await parsePlistFile(
							path.join(app, "Contents", "Frameworks", `${name}.app`, "Contents", "Info.plist"),
						);
						expect(helperPlist).toMatchObject({
							CFBundleExecutable: name,
							CFBundleIdentifier: `com.seuput.momo.${prefix === "Momo" ? "" : "shell."}${helper.id}`,
							LSUIElement: true,
						});
					}
				}
				if (runtime === "tauri") {
					expect(fs.readdirSync(path.join(app, "Contents", "Frameworks"))).toEqual([]);
					expect(fs.existsSync(path.join(resources, "LICENSE.cef.txt"))).toBe(false);
					expect(fs.existsSync(path.join(resources, "momo-tauri.build.json"))).toBe(true);
				}
				// The pack's own check passes on what the script assembled, once the binaries it does not stage are faked.
				await fakeAiMemory(out, "darwin");
				await fakeAgentDesktop(out, "darwin");
				await fakeNative(out, "darwin");
				await fakeNode(out, "darwin");
				await fs.promises.rm(path.join(resources, "node"), { recursive: true });
				await fakeNode(out, "darwin");
				await expect(
					(require(AFTER_PACK).afterPack as AfterPackHook)({
						electronPlatformName: "darwin",
						appOutDir: out,
						packager: { appInfo: { productFilename: "Momo" } },
					}),
				).resolves.toBeUndefined();
			} finally {
				await fs.promises.rm(repo, { recursive: true, force: true });
			}
		});

		it("signs with Momo's pinned certificate and refuses to sign ad hoc when a release requires it", () => {
			const script = fs.readFileSync(path.join(PACKAGE_ROOT, "scripts/package-mac.ts"), "utf8");
			expect(script).toContain("withSigningIdentity");
			expect(script).toContain("resources/entitlements.mac.plist".replace("resources/", ""));
			const signer = fs.readFileSync(path.join(PACKAGE_ROOT, "scripts/mac-sign.cjs"), "utf8");
			expect(signer).toContain("MOMO_MAC_SIGNING_REQUIRED");
			const pin = JSON.parse(fs.readFileSync(path.join(PACKAGE_ROOT, "scripts/mac-signing.json"), "utf8")) as {
				commonName: string;
				certificateSha1: string;
			};
			expect(pin.commonName).toBe("Momo Code Signing");
			expect(pin.certificateSha1).toMatch(/^[0-9a-f]{40}$/);
		});

		it("pins certificate root designated requirement on shell and app bundle for SHA-1 identities, never ad hoc or helpers", async () => {
			const pin = JSON.parse(fs.readFileSync(path.join(PACKAGE_ROOT, "scripts/mac-signing.json"), "utf8")) as {
				certificateSha1: string;
			};
			const upperSha1 = pin.certificateSha1.toUpperCase();
			const expectedReq = `-r=designated => identifier "com.seuput.momo" and certificate root = H"${pin.certificateSha1}"`;

			expect(rootRequirementArgs(upperSha1)).toEqual([expectedReq]);
			expect(rootRequirementArgs(pin.certificateSha1)).toEqual([expectedReq]);
			expect(rootRequirementArgs("-")).toEqual([]);
			expect(rootRequirementArgs("Momo Code Signing")).toEqual([]);

			const dir = await fs.promises.mkdtemp(path.join(os.tmpdir(), "momo-sign-bundle-"));
			try {
				const app = path.join(dir, "Momo.app");
				const resources = path.join(app, "Contents", "Resources");
				const macos = path.join(app, "Contents", "MacOS");
				await fs.promises.mkdir(path.join(resources, "ai-memory-bin"), { recursive: true });
				await fs.promises.mkdir(macos, { recursive: true });
				// 64-bit Mach-O magic so `machOFiles` picks up helper binaries under Contents/Resources.
				const machoStub = Buffer.from([0xcf, 0xfa, 0xed, 0xfe, 0, 0, 0, 0]);
				const helperBin = path.join(resources, "ai-memory-bin", "ai-memory");
				const shellBin = path.join(macos, "momo-shell");
				await fs.promises.writeFile(helperBin, machoStub);
				await fs.promises.writeFile(shellBin, machoStub);

				// Pinned 40-hex SHA-1 identity: root requirement on shell + app bundle, never on loose helpers.
				const pinnedCalls: string[][] = [];
				signBundle(app, upperSha1, "/tmp/test.keychain-db", args => pinnedCalls.push(args));
				const helperCall = pinnedCalls.find(args => args.at(-1) === helperBin);
				const shellCall = pinnedCalls.find(args => args.at(-1) === shellBin);
				const appCall = pinnedCalls.find(args => args.at(-1) === app && !args.includes("--verify"));
				expect(helperCall).toBeDefined();
				expect(helperCall?.some(arg => arg.startsWith("-r="))).toBe(false);
				expect(shellCall).toContain("--identifier");
				expect(shellCall).toContain("com.seuput.momo");
				expect(shellCall).toContain(expectedReq);
				expect(appCall).toContain(expectedReq);

				// Ad-hoc identity "-": never passes `-r=`.
				const adHocCalls: string[][] = [];
				signBundle(app, "-", null, args => adHocCalls.push(args));
				expect(adHocCalls.some(args => args.some(arg => arg.startsWith("-r=")))).toBe(false);
				expect(adHocCalls.find(args => args.at(-1) === shellBin)).toContain("com.seuput.momo");
				expect(adHocCalls.find(args => args.at(-1) === app && !args.includes("--verify"))).toBeDefined();
			} finally {
				await fs.promises.rm(dir, { recursive: true, force: true });
			}
		});
	});

	describe("ai-memory binary", () => {
		it("ships each platform's own binary directory as extraResources and nothing of the other", () => {
			for (const [platform, { key }] of Object.entries(AI_MEMORY_PLATFORMS)) {
				const entries = packagedResources(platform).filter(resource =>
					resource.from.startsWith("resources/ai-memory-bin"),
				);
				expect(entries, platform).toEqual([{ from: `resources/ai-memory-bin/${key}`, to: "ai-memory-bin" }]);
			}
		});

		it("builds from the vendored source's version for both platforms and keeps the binaries untracked", () => {
			const source = JSON.parse(fs.readFileSync(AI_MEMORY_SOURCE_FILE, "utf8")) as {
				version: string;
				upstreamTag: string;
			};
			expect(source.version).toMatch(/^\d+\.\d+\.\d+$/);
			expect(source.upstreamTag).toMatch(/^v\d+\.\d+\.\d+$/);
			const cargo = fs.readFileSync(path.join(PACKAGE_ROOT, "native/memory/Cargo.toml"), "utf8");
			expect(/\[workspace\.package\][^[]*?\nversion = "([^"]+)"/s.exec(cargo)?.[1]).toBe(source.version);
			const ignored = fs.readFileSync(path.join(PACKAGE_ROOT, ".gitignore"), "utf8").split("\n");
			expect(ignored).toContain("resources/ai-memory-bin/");
			expect(fs.existsSync(path.join(PACKAGE_ROOT, "native/memory/LICENSE"))).toBe(true);
		});

		it("fails the package when the platform's binary is missing, not executable or not the bytes its build record names", async () => {
			const afterPack = require(path.resolve(PACKAGE_ROOT, "scripts/after-pack.cjs")).afterPack as AfterPackHook;
			for (const platform of ["darwin", "win32"]) {
				const directory = await fs.promises.mkdtemp(path.join(os.tmpdir(), "momo-ai-memory-pack-"));
				const run = () =>
					afterPack({
						electronPlatformName: platform,
						appOutDir: directory,
						packager: { appInfo: { productFilename: "Momo" } },
					});
				try {
					await fakeShellPack(directory, platform);
					await fakeAgentDesktop(directory, platform);
					await fakeNative(directory, platform);
					await expect(run(), `${platform} without the binary`).rejects.toThrow(
						/ai-memory-bin.*or its build record is missing; run `bun run build:memory`/,
					);
					await fakeAiMemory(directory, platform, Buffer.from("not the pinned bytes"));
					await expect(run(), `${platform} with other bytes`).rejects.toThrow(
						/hashes to [0-9a-f]{64}; its build record expects/,
					);
					// The execute bit exists only on a POSIX file system (after-pack.cjs checks it there only).
					if (platform === "darwin" && process.platform !== "win32") {
						await fakeAiMemory(directory, platform, FAKE_AI_MEMORY, 0o644);
						await expect(run(), "darwin, not executable").rejects.toThrow(/is not executable/);
					}
					await fakeAiMemory(directory, platform);
					await expect(run(), `${platform} with the pinned binary`).resolves.toBeUndefined();
				} finally {
					await fs.promises.rm(directory, { recursive: true, force: true });
				}
			}
		});
	});

	describe("native binaries", () => {
		it("ships each platform's own momo-bin directory as extraResources and keeps the binaries untracked", () => {
			for (const [platform, { key }] of Object.entries(AI_MEMORY_PLATFORMS)) {
				const entries = packagedResources(platform).filter(resource => resource.from.startsWith(".cache/momo-bin"));
				expect(entries, platform).toEqual([{ from: `.cache/momo-bin/${key}`, to: "momo-bin" }]);
			}
			const ignored = fs.readFileSync(path.join(PACKAGE_ROOT, ".gitignore"), "utf8").split("\n");
			expect(ignored).toContain("/.cache/");
		});

		it("fails the package when a binary is missing, not executable or not the bytes its build record names", async () => {
			const afterPack = require(path.resolve(PACKAGE_ROOT, "scripts/after-pack.cjs")).afterPack as AfterPackHook;
			for (const platform of ["darwin", "win32"]) {
				const directory = await fs.promises.mkdtemp(path.join(os.tmpdir(), "momo-native-pack-"));
				const run = () =>
					afterPack({
						electronPlatformName: platform,
						appOutDir: directory,
						packager: { appInfo: { productFilename: "Momo" } },
					});
				const folder =
					platform === "darwin"
						? path.join(directory, "Momo.app", "Contents", "Resources", "momo-bin")
						: path.join(directory, "resources", "momo-bin");
				const cli = path.join(folder, platform === "darwin" ? "momo" : "momo.exe");
				try {
					await fakeShellPack(directory, platform);
					await fakeAiMemory(directory, platform);
					await fakeAgentDesktop(directory, platform);
					await expect(run(), `${platform} without the folder`).rejects.toThrow(
						/momo-bin has no build record; run `bun run build:native`/,
					);
					await fakeNative(directory, platform);
					await fs.promises.rm(cli);
					await expect(run(), `${platform} without the binary`).rejects.toThrow(
						/is missing; run `bun run build:native`/,
					);
					await fakeNative(directory, platform, Buffer.from("other bytes"));
					await expect(run(), `${platform} with other bytes`).rejects.toThrow(
						/hashes to [0-9a-f]{64}; its build record expects/,
					);
					// The execute bit exists only on a POSIX file system (after-pack.cjs checks it there only).
					if (platform === "darwin" && process.platform !== "win32") {
						await fakeNative(directory, platform, FAKE_AI_MEMORY, 0o644);
						await expect(run(), "darwin, not executable").rejects.toThrow(/is not executable/);
					}
					await fakeNative(directory, platform);
					await expect(run(), `${platform} with the built binaries`).resolves.toBeUndefined();
				} finally {
					await fs.promises.rm(directory, { recursive: true, force: true });
				}
			}
		});
	});

	describe("agent-desktop", () => {
		it("ships each platform's pinned agent-desktop as extraResources, kept out of git, with upstream's license", () => {
			for (const platform of Object.keys(AI_MEMORY_PLATFORMS)) {
				const entries = packagedResources(platform).filter(resource =>
					resource.from.startsWith("resources/agent-desktop-bin"),
				);
				expect(entries, platform).toEqual([
					{ from: `resources/agent-desktop-bin/${AGENT_DESKTOP_KEYS[platform]}`, to: "agent-desktop-bin" },
				]);
			}
			const ignored = fs.readFileSync(path.join(PACKAGE_ROOT, ".gitignore"), "utf8").split("\n");
			expect(ignored).toContain("resources/agent-desktop-bin/");
			expect(fs.readFileSync(path.join(PACKAGE_ROOT, "LICENSES/agent-desktop-LICENSE"), "utf8")).toContain(
				"Apache License",
			);
		});

		it("fails the package without the pinned release, with another version or with other bytes than its record", async () => {
			const afterPack = require(path.resolve(PACKAGE_ROOT, "scripts/after-pack.cjs")).afterPack as AfterPackHook;
			for (const platform of ["darwin", "win32"]) {
				const directory = await fs.promises.mkdtemp(path.join(os.tmpdir(), "momo-agent-desktop-pack-"));
				const run = () =>
					afterPack({
						electronPlatformName: platform,
						appOutDir: directory,
						packager: { appInfo: { productFilename: "Momo" } },
					});
				try {
					await fakeShellPack(directory, platform);
					await fakeAiMemory(directory, platform);
					await fakeNative(directory, platform);
					await expect(run(), `${platform} without it`).rejects.toThrow(
						/no agent-desktop build record or LICENSE; run `bun run build:agent-desktop`/,
					);
					await fakeAgentDesktop(directory, platform, { version: "0.0.1" });
					await expect(run(), `${platform}, another version`).rejects.toThrow(/not the pinned/);
					const folder = await fakeAgentDesktop(directory, platform);
					const cli = AGENT_DESKTOP_PIN.targets[AGENT_DESKTOP_KEYS[platform] ?? ""]?.binaries[0] ?? "";
					await fs.promises.writeFile(path.join(folder, cli), "other bytes");
					await expect(run(), `${platform}, other bytes`).rejects.toThrow(/hashes to [0-9a-f]{64}/);
					if (platform === "darwin" && process.platform !== "win32") {
						await fakeAgentDesktop(directory, platform, {}, 0o644);
						await expect(run(), "darwin, not executable").rejects.toThrow(/is not executable/);
					}
					await fakeAgentDesktop(directory, platform);
					await expect(run(), `${platform} with the pinned release`).resolves.toBeUndefined();
				} finally {
					await fs.promises.rm(directory, { recursive: true, force: true });
				}
			}
		});
	});
});

describe("product identity", () => {
	it("every package config ships Momo under one bundle id", () => {
		for (const file of fs.readdirSync(PACKAGE_ROOT).filter(name => /^electron-builder.*\.yml$/.test(name))) {
			const config = parse(fs.readFileSync(path.join(PACKAGE_ROOT, file), "utf8")) as BuilderConfig;
			expect(config.productName, file).toBe("Momo");
			expect(config.appId, file).toBe("com.seuput.momo");
		}
	});

	it("keeps the versioned artifact names the legacy update feed serves by exact name", () => {
		const mac = parse(fs.readFileSync(path.join(PACKAGE_ROOT, "electron-builder.yml"), "utf8")) as BuilderConfig;
		// electron-builder macros (`${version}`) matched literally; v0.17.x's updater
		// requests `momo-<v>-arm64-mac.zip` / `momo-<v>-arm64.dmg` / `momo-<v>-setup.exe`.
		expect(mac.mac?.artifactName).toMatch(/^momo-\$\{version\}-\$\{arch\}-mac\.\$\{ext\}$/);
		expect(mac.dmg?.artifactName).toMatch(/^momo-\$\{version\}-\$\{arch\}\.\$\{ext\}$/);
		const win = parse(fs.readFileSync(path.join(PACKAGE_ROOT, "electron-builder.win.yml"), "utf8")) as BuilderConfig;
		expect(win.nsis?.artifactName).toMatch(/^momo-\$\{version\}-setup\.\$\{ext\}$/);
	});
});

describe("release assets", () => {
	const workflow = fs.readFileSync(path.join(PACKAGE_ROOT, ".github", "workflows", "release.yml"), "utf8");
	const release = parse(workflow) as ReleaseWorkflow;

	it("stages exactly the two version-free installers the updater resolves", () => {
		const staged = (job: string) =>
			release.jobs[job]?.steps.find(step => step.name === "Stage assets")?.run?.match(/release\/momo-[\w-]+\.\w+/g);
		expect(staged("mac")).toEqual([`release/${UPDATE_ASSETS.mac}`]);
		expect(staged("win")).toEqual([`release/${UPDATE_ASSETS.windows}`]);
		const publish = release.jobs.publish?.steps.map(step => step.run ?? "").join("\n") ?? "";
		expect(publish).toContain(`entry ${UPDATE_ASSETS.mac}`);
		expect(publish).toContain(`entry ${UPDATE_ASSETS.windows}`);
		expect(publish).toContain(`"${UPDATE_ASSETS.mac} ${UPDATE_ASSETS.windows}"`);
	});

	it("keeps the legacy update feed behind one explicit top-level switch", () => {
		expect(["true", "false"]).toContain(release.env.LEGACY_UPDATE_FEED);
	});

	it("puts the memory binary and the pinned agent-desktop in place before packaging on both platforms and verifies them in the package", () => {
		for (const job of ["mac", "win"]) {
			const steps = release.jobs[job]?.steps ?? [];
			const pack = steps.findIndex(step => step.name === "Package");
			for (const command of ["bun run build:memory", "bun run build:agent-desktop"]) {
				const index = steps.findIndex(step => step.run === command);
				expect(index, `${job}: ${command}`).toBeGreaterThanOrEqual(0);
				expect(index, `${job}: ${command}`).toBeLessThan(pack);
			}
		}
		const verify = (name: string) =>
			release.jobs[name === "mac" ? "mac" : "win"]?.steps.find(step => step.name?.startsWith("Verify"))?.run ?? "";
		expect(verify("mac")).toContain("ai-memory-bin/ai-memory");
		expect(verify("mac")).toContain("codesign --verify --strict");
		// The stable identity TCC checks the staged server against across updates (ai-memory/service.ts AI_MEMORY_REQUIREMENT): the
		// signing identifier and Momo's pinned certificate, never a cdhash that changes with every build.
		expect(verify("mac")).toContain(
			String.raw`-R "=identifier \"ai-memory\" and certificate root = H\"$SHA1\"" "$AIM"`,
		);
		expect(verify("win")).toContain("ai-memory-bin/ai-memory.exe");
		// The shipped agent-desktop runs and is the pinned release; on macOS both of its binaries carry the app's signature.
		expect(verify("mac")).toContain("Resources/agent-desktop-bin");
		expect(verify("mac")).toContain("agent-desktop-macos-helper");
		expect(verify("mac")).toContain("agent-desktop-pin.json");
		expect(verify("win")).toContain("agent-desktop-bin/agent-desktop.exe");
		expect(verify("win")).toContain("agent-desktop-pin.json");
		// Momo's own Rust (bun run build:native, in .github/actions/install): the shipped CLI runs, signed on macOS.
		expect(verify("mac")).toContain("Resources/momo-bin/momo");
		expect(verify("mac")).toContain('codesign --verify --strict --verbose=2 "$CLI"');
		expect(verify("win")).toContain("momo-bin/momo.exe help");
		// The core process answers ready from the package on both platforms.
		expect(verify("mac")).toContain('codesign --verify --strict --verbose=2 "$CORE"');
		for (const name of ["mac", "win"]) expect(verify(name), name).toContain(`| grep -F '"event":"ready"'`);
	});
});

describe("Windows package config", () => {
	it("ships the gui-bridge extension and only the x64 NSIS installer", () => {
		const file = "electron-builder.win.yml";
		const config = parse(fs.readFileSync(path.join(PACKAGE_ROOT, file), "utf8")) as BuilderConfig;
		expect(
			config.protocols?.flatMap(protocol => protocol.schemes ?? []),
			`${file} ships no URL scheme`,
		).toContain("momo");
		expect(config.extraResources).toContainEqual({ from: "resources/gui-bridge", to: "gui-bridge" });
		expect(config.win?.target).toEqual([{ target: "nsis", arch: ["x64"] }]);
	});

	it("validates the Windows Tauri executable after extraction and refuses missing runtime inputs", async () => {
		const directory = await fs.promises.mkdtemp(path.join(os.tmpdir(), "momo-tauri-pack-"));
		const context = {
			electronPlatformName: "win32",
			appOutDir: directory,
			packager: { appInfo: { productFilename: "Momo" } },
		};
		const hooks = require(AFTER_PACK) as {
			afterExtract: AfterPackHook;
			afterPack: AfterPackHook;
		};
		try {
			await fs.promises.writeFile(path.join(directory, "momo-shell.exe"), FAKE_SHELL);
			await fs.promises.writeFile(
				path.join(directory, "momo-tauri.build.json"),
				JSON.stringify({
					engine: "tauri",
					platform: "win32",
					arch: "x64",
					binary: "momo-shell.exe",
					files: { "momo-shell.exe": sha256(FAKE_SHELL) },
				}),
			);
			await hooks.afterExtract(context);
			const executable = path.join(directory, "Momo.exe");
			await fs.promises.rename(path.join(directory, "electron.exe"), executable);
			await fakeAppFiles(directory, "win32");
			const resources = path.join(directory, "resources");
			const preload = path.join(resources, "app/out/preload/tauri.js");
			await fs.promises.rename(path.join(resources, "app/out/preload/shell.js"), preload);
			for (const name of ["LICENSE.cef.txt", "LICENSES.chromium.html"]) {
				await fs.promises.rm(path.join(resources, name));
			}
			await fakeNode(directory, "win32");
			await fakeAiMemory(directory, "win32");
			await fakeAgentDesktop(directory, "win32");
			await fakeNative(directory, "win32");
			await expect(hooks.afterPack(context)).resolves.toBeUndefined();
			await fs.promises.writeFile(executable, "different host");
			await expect(hooks.afterPack(context)).rejects.toThrow(/not the recorded Tauri runtime/);
			await fs.promises.writeFile(executable, FAKE_SHELL);
			await fs.promises.rm(path.join(resources, "node"), { recursive: true });
			await expect(hooks.afterPack(context)).rejects.toThrow(/no Node build record or LICENSE/);
			await fakeNode(directory, "win32");
			await fs.promises.rm(preload);
			await expect(hooks.afterPack(context)).rejects.toThrow(/the shell starts the main from a plain/);
			await fs.promises.writeFile(preload, "preload");
			await fs.promises.writeFile(path.join(resources, "app.asar"), "");
			await expect(hooks.afterPack(context)).rejects.toThrow(/does not read asar archives/);
		} finally {
			await fs.promises.rm(directory, { recursive: true, force: true });
		}
	});

	it("packs the Tauri shell under the existing NSIS executable and Node resource layout", () => {
		const config = parse(
			fs.readFileSync(path.join(PACKAGE_ROOT, "electron-builder.win.yml"), "utf8"),
		) as BuilderConfig;
		// afterExtract temporarily names the staged executable electron.exe for electron-builder's standard layout.
		expect(config.electronDist).toBe("resources/momo-tauri/win32-x64");
		expect(config.afterExtract).toBe("scripts/after-pack.cjs");
		expect(config.electronBranding).toBeUndefined();
		// The shell starts <resources>/node/node.exe on <resources>/app/out/main/index.js: no archive to read.
		expect(config.asar).toBe(false);
		// Build bookkeeping out/ carries (the reuse stamp, the snapshot heartbeat) is not packed.
		expect((config as { files?: string[] }).files).toEqual(
			expect.arrayContaining(["!out/.build-stamp.json", "!out/.used"]),
		);
		expect(config.npmRebuild).toBe(false);
		expect(config.extraResources).toContainEqual({ from: "resources/node/win32-x64", to: "node" });
		expect(fs.readFileSync(path.join(PACKAGE_ROOT, ".gitignore"), "utf8").split("\n")).toEqual(
			expect.arrayContaining(["resources/node/", "resources/momo-shell/", "resources/shell-licenses/"]),
		);
		expect(config).toMatchObject({ electronVersion: "2.12.6" });
	});

	it("keeps the identity v0.127.0's NSIS update installs over: the same app id, no custom uninstall GUID, no per-machine install", () => {
		const config = parse(
			fs.readFileSync(path.join(PACKAGE_ROOT, "electron-builder.win.yml"), "utf8"),
		) as BuilderConfig;
		// electron-builder derives the uninstall key from the appId (UUID v5): com.seuput.momo →
		// 4c39d02d-8409-5fe8-a9e4-9fe58e61b32e. A `guid` (only the dry run's `scripts/shell-move` passes one, on the
		// command line) would make a second install.
		expect(config.appId).toBe("com.seuput.momo");
		expect(config.nsis).not.toHaveProperty("guid");
		expect(config.nsis).not.toHaveProperty("perMachine", true);
		// The derivation NsisTarget uses (its namespace is a constant of app-builder-lib); the GUID is what the released
		// app's uninstall entry and `HKCU\\Software\\<guid>` InstallLocation are named.
		expect(UUID.v5(config.appId ?? "", UUID.parse("50e065bc-3134-11e6-9bab-38c9862bdaf3"))).toBe(
			"4c39d02d-8409-5fe8-a9e4-9fe58e61b32e",
		);
	});

	it("installs per user in one click: no page, no question, no UAC, a progress bar, then Momo starts", () => {
		const config = parse(
			fs.readFileSync(path.join(PACKAGE_ROOT, "electron-builder.win.yml"), "utf8"),
		) as BuilderConfig;
		expect(config.nsis).toMatchObject({
			oneClick: true,
			perMachine: false,
			runAfterFinish: true,
			deleteAppDataOnUninstall: false,
			createDesktopShortcut: true,
			createStartMenuShortcut: true,
			shortcutName: "Momo",
			include: "resources/installer.nsh",
		});
		// Assisted-installer options electron-builder refuses (or ignores) with oneClick.
		for (const key of ["allowToChangeInstallationDirectory", "allowElevation", "selectPerMachineByDefault"]) {
			expect(config.nsis, key).not.toHaveProperty(key);
		}
	});

	it("removes an all-users copy from the assisted installer first, and only that", () => {
		const script = fs.readFileSync(path.join(PACKAGE_ROOT, "resources/installer.nsh"), "utf8");
		const init = /!macro customInit\n([\s\S]*?)!macroend/.exec(script)?.[1] ?? "";
		// `${NAME}` as NSIS writes it (a define or macro), built so it never reads as a template slot.
		const nsis = (name: string) => `$${"{"}${name}}`;
		const lines = [
			// Only an HKLM registration (the assisted installer's "Anyone who uses this computer") triggers it.
			`ReadRegStr $R1 HKLM "${nsis("UNINSTALL_REGISTRY_KEY")}" UninstallString`,
			`ReadRegStr $R0 HKLM "${nsis("INSTALL_REGISTRY_KEY")}" InstallLocation`,
			// Its own uninstaller, from a temp copy, elevated once, all-users mode, app data kept; waited for.
			`CopyFiles /SILENT "$R0\\${nsis("UNINSTALL_FILENAME")}" "$PLUGINSDIR\\all-users-uninstaller.exe"`,
			`${nsis("StdUtils.ExecShellWaitEx")} $R2 $R3 "$PLUGINSDIR\\all-users-uninstaller.exe" "runas" "/S /allusers /KEEP_APP_DATA _?=$R0"`,
			`${nsis("StdUtils.WaitForProcEx")} $R4 $R3`,
		];
		for (const line of lines) expect(init).toContain(line);
		// Asked first only when someone is watching; a copy that is still registered stops the install.
		// (never to an update: the updater starts the setup without /S, and a dialog there is a failed move.)
		expect(init).toMatch(/\$\{IfNot\} \$\{Silent\}\n\s+\$\{AndIfNot\} \$\{isUpdated\}\n\s+MessageBox MB_OKCANCEL/);
		expect(init).toMatch(/SetErrorLevel 2\n\s+Quit/);
		expect(script).not.toMatch(/customInstallMode|RequestExecutionLevel admin/);
	});

	it("asks the new folder only for files the Windows package config produces, never for CEF's, and records an incomplete one", () => {
		const script = fs.readFileSync(path.join(PACKAGE_ROOT, "resources/installer.nsh"), "utf8");
		const release = fs.readFileSync(path.join(PACKAGE_ROOT, ".github/workflows/release.yml"), "utf8");
		const config = parse(
			fs.readFileSync(path.join(PACKAGE_ROOT, "electron-builder.win.yml"), "utf8"),
		) as BuilderConfig;
		const check = /!macro ompCheckNewFolder\n([\s\S]*?)!macroend/.exec(script)?.[1] ?? "";
		const required = [...check.matchAll(/FileExists\} "\$INSTDIR\\([^"]+)"/g)].map(match => match[1] as string);
		const exe = "$" + "{APP_EXECUTABLE_FILENAME}";
		expect(required).toEqual([
			exe,
			"resources\\node\\node.exe",
			"resources\\app\\out\\main\\index.js",
			"resources\\app\\out\\preload\\tauri.js",
			"resources\\app\\out\\renderer\\index.html",
		]);
		for (const cef of WIN_CEF_FILES) expect(check, `the check does not require ${cef}`).not.toContain(cef);

		// Where each required file comes from: the Tauri host renamed to the product name, the pinned Node, and the built app
		// copied unpacked (no asar) from out/.
		expect(config.productName).toBe("Momo");
		expect(config.electronDist).toBe("resources/momo-tauri/win32-x64");
		expect(config.asar).toBe(false);
		expect(config.extraResources).toContainEqual({ from: "resources/node/win32-x64", to: "node" });
		const files = config.files ?? [];
		expect(files).toContain("out/**/*");
		const app = required.slice(2).map(file => file.replace(/^resources\\app\\/, "").replaceAll("\\", "/"));
		for (const file of app) expect(files, `${file} is not excluded from the package`).not.toContain(`!${file}`);

		// The release's package check proves each of them present and names the CEF runtime absent.
		const absent = [...release.matchAll(/test ! -e dist\/win-unpacked\/(\S+)/g)].map(match => match[1] as string);
		expect(absent).toContain("libcef.dll");
		for (const file of required.slice(1)) {
			const inPackage = file.replaceAll("\\", "/");
			expect(absent, file).not.toContain(inPackage);
			expect(release, file).toContain(`dist/win-unpacked/${inPackage}`);
		}
		expect(release).toContain("test -f dist/win-unpacked/Momo.exe");

		// An incomplete unpack is recorded for the old app's updater before the old folder comes back.
		expect(check).toMatch(
			/\$\{else\}\n\s+!insertmacro ompUserDataDir\n\s+!insertmacro ompRecordFailure\n\s+!insertmacro ompRestoreOldFolder "incomplete"/,
		);
	});
});

describe("workflows", () => {
	const workflows = fs
		.readdirSync(path.join(PACKAGE_ROOT, ".github", "workflows"))
		.map(name => ({ name, text: fs.readFileSync(path.join(PACKAGE_ROOT, ".github", "workflows", name), "utf8") }));
	// The composite actions the workflows call: what they `uses` is pinned the same way.
	const actions = fs.readdirSync(path.join(PACKAGE_ROOT, ".github", "actions")).map(name => ({
		name: `actions/${name}`,
		text: fs.readFileSync(path.join(PACKAGE_ROOT, ".github", "actions", name, "action.yml"), "utf8"),
	}));

	it("pins every action to a commit SHA", () => {
		for (const { name, text } of [...workflows, ...actions]) {
			for (const [, ref] of text.matchAll(/^\s*(?:-\s+)?uses:\s*(\S+)/gm)) {
				// A reusable workflow or composite action of this repo runs at the caller's commit.
				if (ref?.startsWith("./.github/workflows/") || ref?.startsWith("./.github/actions/")) continue;
				expect(ref, name).toMatch(/^[\w.-]+\/[\w.-]+(?:\/[\w./-]+)?@[0-9a-f]{40}$/);
			}
		}
	});

	it("checks the built setup on Windows silently, as a double-click and over an all-users install", () => {
		const ci = parse(workflows.find(entry => entry.name === "ci.yml")?.text ?? "") as {
			on: { workflow_dispatch: { inputs: Record<string, unknown> } };
			jobs: Record<
				string,
				{
					"runs-on": string;
					if?: string;
					needs: string | string[];
					strategy?: { matrix: { mode: string[] }; "fail-fast": boolean };
					steps: { run?: string; if?: string; with?: Record<string, unknown>; env?: Record<string, string> }[];
				}
			>;
		};
		expect(ci.on.workflow_dispatch.inputs).toHaveProperty("installer_check");
		const job = ci.jobs["installer-check"];
		expect(job?.if).toBe("!cancelled() && !inputs.windows_candidate && inputs.installer_check");
		const backup = ci.jobs["installer-backup"];
		const pkg = ci.jobs["installer-package"];
		const proof = ci.jobs["installer-proof"];
		expect(job?.needs).toEqual(["installer-package", "installer-backup", "installer-proof"]);
		expect(job?.steps[0]?.env).toEqual({
			PACKAGE: "${{ needs.installer-package.result }}",
			BACKUP: "${{ needs.installer-backup.result }}",
			PROOF: "${{ needs.installer-proof.result }}",
		});
		for (const result of ["PACKAGE", "BACKUP", "PROOF"]) {
			expect(job?.steps[0]?.run).toContain(`test "$${result}" = success`);
		}
		for (const producer of [pkg, backup]) {
			expect(producer?.needs).toBe("gate");
			expect(producer?.if).toBe(job?.if);
			expect(producer?.["runs-on"]).toBe("windows-latest");
		}
		expect(backup?.steps.map(s => s.run)).toContain(
			"cargo test --locked --release -p ai-memory-store --lib v85_backup::tests",
		);
		expect(proof?.needs).toBe("installer-package");
		expect(proof?.["runs-on"]).toBe("windows-latest");
		expect(proof?.strategy).toEqual({ matrix: { mode: ["silent", "ui", "legacy"] }, "fail-fast": false });
		const install = proof?.steps.find(s => s.run?.includes("scripts/windows-installer-check.ps1"));
		expect(install?.if).toBeUndefined();
		expect(install?.run).toContain("-Setup installer-inputs/momo-windows-setup.exe -Mode ${{ matrix.mode }}");
		expect(install?.run).toContain("-LegacySetup installer-inputs/legacy-setup.exe");
		// The fixture seed is the candidate's payload in the assisted installer: a copy of the one-click setup ignores
		// /allusers, so the legacy mode never got its all-users install ("0 entries").
		const stage = pkg?.steps.find(s => s.run?.includes("legacy-setup.exe"));
		expect(stage?.run).toContain(
			"bunx electron-builder --config scripts/windows-assisted-fixture.yml --prepackaged dist/win-unpacked --win --x64 --publish never",
		);
		expect(stage?.run).toContain("cp dist/assisted-fixture/legacy-assisted-fixture.exe legacy-setup.exe");
		const fixture = parse(
			fs.readFileSync(path.join(PACKAGE_ROOT, "scripts/windows-assisted-fixture.yml"), "utf8"),
		) as BuilderConfig & { extends?: string };
		expect(fixture.extends).toBe("electron-builder.win.yml");
		expect(fixture).not.toHaveProperty("appId");
		expect(fixture).not.toHaveProperty("productName");
		expect(fixture.nsis).toMatchObject({ oneClick: false, perMachine: false, allowElevation: true });
		expect(fixture.nsis).not.toHaveProperty("guid");
		expect(install?.run).toContain("-Captures installer-captures");
		const captures = proof?.steps.find(s => s.with?.path === "installer-captures/");
		expect(captures?.if).toBe("always() && matrix.mode == 'ui'");
		expect(captures?.with?.["if-no-files-found"]).toBe("error");
		expect(fs.existsSync(path.join(PACKAGE_ROOT, "scripts/windows-installer-check.ps1"))).toBe(true);
	});

	it("runs formal verification by hand on any branch and stamps only through a branch", () => {
		const formal = parse(workflows.find(entry => entry.name === "formal.yml")?.text ?? "") as {
			on: { workflow_dispatch: { inputs: Record<string, unknown> } };
			permissions: Record<string, string>;
			concurrency: { group: string };
			env: { SKILL: string };
			jobs: Record<
				string,
				{
					if?: string;
					needs?: string | string[];
					permissions?: Record<string, string>;
					concurrency?: { group: string; "cancel-in-progress": boolean };
					strategy?: { "fail-fast": boolean; matrix: string };
					steps: { run?: string; if?: string }[];
				}
			>;
		};
		expect(Object.keys(formal.on.workflow_dispatch.inputs)).toEqual(["only", "tier", "stamp", "skip_mutations"]);
		// Only the publish job writes to the branch.
		expect(formal.permissions).toEqual({ contents: "read" });
		expect(formal.jobs.publish?.permissions).toEqual({ contents: "write" });
		expect(formal.concurrency.group).toContain("github.ref");
		expect(formal.concurrency.group).toContain("inputs.only");
		expect(formal.env.SKILL).toBe("resources/momo-builtin/formal/skills/momo-formal-verify");
		const runsOf = (job: string): string => formal.jobs[job]?.steps.map(step => step.run ?? "").join("\n") ?? "";
		// plan -> one job per check -> collect: the checks run side by side and verify-all prints the one report.
		expect(formal.jobs.plan?.steps[0]?.if).toBe("inputs.stamp && github.ref == 'refs/heads/main'");
		expect(runsOf("plan")).toContain('scripts/shard.ts" plan');
		expect(formal.jobs.run?.needs).toBe("plan");
		expect(formal.jobs.run?.strategy?.["fail-fast"]).toBe(false);
		// biome-ignore lint/suspicious/noTemplateCurlyInString: a GitHub Actions expression, matched as written
		expect(formal.jobs.run?.strategy?.matrix).toBe("${{ fromJSON(needs.plan.outputs.matrix) }}");
		expect(runsOf("run")).toContain('scripts/shard.ts" run');
		expect(formal.jobs.collect?.needs).toEqual(["plan", "run"]);
		expect(runsOf("collect")).toContain('scripts/verify-all.ts"');
		expect(runsOf("collect")).toContain("--verdicts verdicts");
		// Verification runs side by side; publication is serial per ref and checks the covered code again.
		const publish = formal.jobs.publish;
		expect(publish?.if).toBe("inputs.stamp");
		expect(publish?.needs).toBe("collect");
		// biome-ignore lint/suspicious/noTemplateCurlyInString: a GitHub Actions expression, matched as written
		expect(publish?.concurrency).toEqual({ group: "formal-publish-${{ github.ref }}", "cancel-in-progress": false });
		const publishRuns = publish?.steps.map(step => step.run ?? "").join("\n") ?? "";
		expect(publishRuns).toContain("scripts/formal-publish.ts");
		// biome-ignore lint/suspicious/noTemplateCurlyInString: the shell variables the publish step expands
		expect(publishRuns).toContain("chore(formal): stamp ${ids} on ${sha7}");
		expect(publishRuns).not.toContain("rebase");
	});

	it("signs the Windows setup through SignPath only when every SignPath secret and variable is set", () => {
		// Dormant until the owner configures SignPath Foundation (CODE_SIGNING_POLICY.md): with any input empty the
		// gate says `enabled=false`, every SignPath step skips and `Stage assets` ships the unsigned setup as before.
		type Step = {
			id?: string;
			name?: string;
			if?: string;
			run?: string;
			uses?: string;
			env?: Record<string, string>;
			with?: Record<string, string | boolean | number>;
		};
		const release = parse(workflows.find(entry => entry.name === "release.yml")?.text ?? "") as {
			jobs: Record<string, { steps: Step[] }>;
		};
		const steps = release.jobs.win?.steps ?? [];
		const gate = steps.findIndex(step => step.id === "signpath");
		const upload = steps.findIndex(step => step.id === "signpath-unsigned");
		const submit = steps.findIndex(step => step.uses?.startsWith("signpath/github-action-submit-signing-request@"));
		const replace = steps.findIndex(step => step.name === "Replace the setup with the signed one");
		const stage = steps.findIndex(step => step.name === "Stage assets");
		const proof = steps.findIndex(step => step.run?.includes("bun scripts/tauri-release-automation-check.ts\n"));
		expect([proof, gate, upload, submit, replace, stage].every(index => index > -1)).toBe(true);
		expect(proof).toBeLessThan(gate);
		expect(gate).toBeLessThan(upload);
		expect(upload).toBeLessThan(submit);
		expect(submit).toBeLessThan(replace);
		expect(replace).toBeLessThan(stage);

		// The gate needs all four inputs (and main); the token is read by the gate and the submit step alone.
		const gateStep = steps[gate];
		/* biome-ignore-start lint/suspicious/noTemplateCurlyInString: GitHub Actions expressions, matched as written */
		expect(gateStep?.env).toEqual({
			SIGNPATH_API_TOKEN: "${{ secrets.SIGNPATH_API_TOKEN }}",
			SIGNPATH_ORGANIZATION_ID: "${{ vars.SIGNPATH_ORGANIZATION_ID }}",
			SIGNPATH_PROJECT_SLUG: "${{ vars.SIGNPATH_PROJECT_SLUG }}",
			SIGNPATH_SIGNING_POLICY_SLUG: "${{ vars.SIGNPATH_SIGNING_POLICY_SLUG }}",
		});
		/* biome-ignore-end lint/suspicious/noTemplateCurlyInString: GitHub Actions expressions, matched as written */
		for (const name of Object.keys(gateStep?.env ?? {})) expect(gateStep?.run).toContain(`[ -n "$${name}" ]`);
		expect(gateStep?.run).toContain('[ "$GITHUB_REF" = refs/heads/main ]');
		expect(gateStep?.run).toContain('echo "enabled=false" >> "$GITHUB_OUTPUT"');
		expect(gateStep?.if).toBeUndefined();
		const readers = steps
			.map((step, index) => (JSON.stringify(step).includes("secrets.SIGNPATH_API_TOKEN") ? index : -1))
			.filter(index => index > -1);
		expect(readers).toEqual([gate, submit]);

		for (const index of [upload, submit, replace]) {
			expect(steps[index]?.if, steps[index]?.name ?? steps[index]?.uses).toBe(
				"steps.signpath.outputs.enabled == 'true'",
			);
		}
		// The unsigned path is untouched: staging and the `momo-win` upload never depend on SignPath.
		expect(steps[stage]?.if).toBeUndefined();
		expect(steps[stage]?.run).toContain('cp "dist/momo-$V-setup.exe" release/momo-windows-setup.exe');
		// biome-ignore lint/suspicious/noTemplateCurlyInString: the GitHub Actions expression the submit step reads
		expect(steps[submit]?.with?.["github-artifact-id"]).toBe("${{ steps.signpath-unsigned.outputs.artifact-id }}");
		expect(steps[submit]?.with?.["wait-for-completion"]).toBe(true);
		// The signed setup replaces the unsigned one, is a valid Authenticode signature, and the legacy feed's
		// latest.yml names its sha512 and size (publish hashes `momo-win` itself for the in-app updater).
		const replaceRun = steps[replace]?.run ?? "";
		expect(replaceRun).toContain('cp "$SIGNED" "$SETUP"');
		expect(replaceRun).toContain("Get-AuthenticodeSignature");
		expect(replaceRun).toContain('openssl dgst -sha512 -binary "$SETUP" | base64');
		expect(replaceRun).toContain('wc -c < "$SETUP"');
		expect(replaceRun).toContain("s|^( *)sha512: .*|\\1sha512: $SHA512|; s|^( *)size: .*|\\1size: $SIZE|");

		const policy = fs.readFileSync(path.join(PACKAGE_ROOT, "CODE_SIGNING_POLICY.md"), "utf8");
		const attribution = "Free code signing provided by SignPath.io, certificate by SignPath Foundation.";
		expect(policy).toContain(attribution);
		for (const heading of [
			"Team roles",
			"Build provenance",
			"Scope of signing",
			"Security practices",
			"Privacy policy",
		]) {
			expect(policy).toContain(`## ${heading}`);
		}
		for (const readme of ["README.md", "README.ko.md"]) {
			const text = fs.readFileSync(path.join(PACKAGE_ROOT, readme), "utf8");
			expect(text, readme).toContain(attribution);
			expect(text, readme).toContain("](CODE_SIGNING_POLICY.md)");
		}
	});

	it("smokes the packaged releases and runs the fixed Windows app set alone for an exact dev release candidate", () => {
		const release = parse(workflows.find(entry => entry.name === "release.yml")?.text ?? "") as ReleaseWorkflow;
		// Playwright cannot drive WKWebView or WebView2: both packaged apps prove they have no WebDriver server right
		// after packaging/verification, then split `mac-smoke` and `win-smoke` after `mac`/`win` so the update gates
		// (`release-update-mac`, `win-update-real`) run in parallel with the test-automation WebDriver smoke.
		const macSteps = release.jobs.mac?.steps ?? [];
		const macVerify = macSteps.findIndex(step => step.name === "Verify bundle");
		const macProof = macSteps.findIndex(step =>
			step.run?.includes("bun scripts/tauri-release-automation-check.ts\n"),
		);
		expect(macVerify, "mac").toBeGreaterThan(-1);
		expect(macProof, "mac").toBeGreaterThan(macVerify);
		// Single DMG mount in `mac`: Verify bundle attaches once and extracts RELEASE_APP before detaching.
		const macHdiutilAttaches = macSteps.flatMap(step => (step.run ?? "").match(/^\s*hdiutil attach\b/gm) ?? []);
		expect(macHdiutilAttaches).toHaveLength(1);
		expect(macSteps[macVerify]?.run).toContain("RELEASE_APP=");
		expect(macSteps.some(step => step.run?.includes("bun scripts/tauri-native-smoke.ts"))).toBe(false);
		const macSmokeSteps = release.jobs["mac-smoke"]?.steps ?? [];
		const macTestHost = macSmokeSteps.findIndex(
			step => step.uses === "./.github/actions/tauri-shell" && step.with?.["test-automation"] === "true",
		);
		const macSmoke = macSmokeSteps.findIndex(step => step.run?.includes("bun scripts/tauri-native-smoke.ts"));
		expect(macTestHost, "mac-smoke").toBeGreaterThan(-1);
		expect(macSmoke, "mac-smoke").toBeGreaterThan(macTestHost);
		expect(macSmokeSteps[macSmoke]?.run, "mac-smoke").toContain("--expect-automation");

		const winSteps = release.jobs.win?.steps ?? [];
		const winVerify = winSteps.findIndex(step => step.name === "Verify package");
		const winProof = winSteps.findIndex(step =>
			step.run?.includes("bun scripts/tauri-release-automation-check.ts\n"),
		);
		expect(winVerify, "win").toBeGreaterThan(-1);
		expect(winProof, "win").toBeGreaterThan(winVerify);
		expect(winSteps.some(step => step.run?.includes("bun scripts/tauri-native-smoke.ts"))).toBe(false);
		const winSmokeSteps = release.jobs["win-smoke"]?.steps ?? [];
		const winSilentInstall = winSmokeSteps.findIndex(step => step.run?.includes("momo-windows-setup.exe"));
		const winTestHost = winSmokeSteps.findIndex(
			step => step.uses === "./.github/actions/tauri-shell" && step.with?.["test-automation"] === "true",
		);
		const winSmoke = winSmokeSteps.findIndex(step => step.run?.includes("bun scripts/tauri-native-smoke.ts"));
		expect(winSilentInstall, "win-smoke").toBeGreaterThan(-1);
		expect(winTestHost, "win-smoke").toBeGreaterThan(winSilentInstall);
		expect(winSmoke, "win-smoke").toBeGreaterThan(winTestHost);
		expect(winSmokeSteps[winSmoke]?.run, "win-smoke").toContain("--expect-automation");
		expect(fs.existsSync(path.join(PACKAGE_ROOT, "scripts/omp-update-lock-check.ts"))).toBe(true);

		const ci = parse(workflows.find(entry => entry.name === "ci.yml")?.text ?? "") as {
			on: { workflow_dispatch: { inputs: Record<string, unknown> } };
			jobs: Record<
				string,
				{
					"runs-on": string;
					if?: string;
					steps: { name?: string; if?: string; run?: string; with?: { path?: string } }[];
				}
			>;
		};
		expect(ci.on.workflow_dispatch.inputs).toHaveProperty("win_e2e");
		expect(ci.on.workflow_dispatch.inputs.windows_candidate).toMatchObject({ type: "string" });
		for (const id of ["static", "check", "build", "native", "win-native-bin", "mac", "build-out", "install-check"]) {
			expect(ci.jobs[id]?.if, id).toContain("!inputs.windows_candidate");
		}
		const job = ci.jobs["win-e2e"];
		expect(job?.if).toBe(
			"github.event_name == 'workflow_dispatch' && " +
				"((!inputs.windows_candidate && inputs.win_e2e) || (github.ref == 'refs/heads/dev' && github.sha == inputs.windows_candidate))",
		);
		expect(job?.["runs-on"]).toBe("windows-latest");
		const appRuns = job?.steps.filter(step => step.run?.includes("bunx playwright test")) ?? [];
		expect(appRuns).toHaveLength(2);
		expect(appRuns).toContainEqual(
			expect.objectContaining({
				name: "Required Windows app set",
				if: "inputs.windows_candidate != ''",
				run: "bunx playwright test --grep @smoke --forbid-only --reporter=list,./scripts/windows-release-reporter.mjs",
			}),
		);
		const manual = job?.steps.filter(step => step.if === "inputs.windows_candidate == ''").map(step => step.run);
		expect(manual).toContain('bunx playwright test --grep "$env:E2E_GREP"');
		expect(manual).toContain("bun scripts/omp-update-lock-check.ts");
		expect(job?.steps.some(step => step.with?.path?.includes("captures/"))).toBe(true);
	});

	it("gives a manual batch run every Linux and Windows job a push to main runs, and the macOS jobs only with mac", () => {
		const ci = parse(workflows.find(entry => entry.name === "ci.yml")?.text ?? "") as {
			on: { workflow_dispatch: { inputs: Record<string, unknown> } };
			jobs: Record<string, { if?: string; uses?: string; strategy?: { matrix?: { include?: string } } }>;
		};
		expect(ci.on.workflow_dispatch.inputs).toHaveProperty("batch");
		expect(ci.on.workflow_dispatch.inputs).toHaveProperty("mac");
		expect(ci.jobs["win-platform"]?.if).toContain("inputs.batch");
		// mac-smoke, mac-native, memory and `native` on macOS are one unit (mac-checks.yml): a push to main starts it, a
		// dispatch only with mac (and the queue gate's admission, see ci-queue.test.ts).
		expect(ci.jobs.mac?.uses).toBe("./.github/workflows/mac-checks.yml");
		expect(ci.jobs.mac?.if).toContain("inputs.mac");
		expect(ci.jobs.mac?.if).not.toContain("inputs.batch");
		// The native job's Windows leg comes with batch; Linux always runs; the macOS leg is in mac-checks.yml.
		const legs = ci.jobs.native?.strategy?.matrix?.include ?? "";
		expect(legs).toMatch(/inputs\.batch\) && ',\{"os":"windows-latest"/);
		expect(legs).not.toContain("macos");
		for (const job of ["static", "check", "build", "native"]) {
			expect(ci.jobs[job]?.if ?? "", job).not.toContain("workflow_dispatch'");
		}
	});

	it("checks the committed third-party notices on every push without regenerating them first", () => {
		const ci = parse(workflows.find(entry => entry.name === "ci.yml")?.text ?? "") as {
			jobs: Record<string, { if?: string; steps: { run?: string }[] }>;
		};
		const runs = ci.jobs.static?.steps.map(step => step.run ?? "") ?? [];
		expect(runs).toContain("bun run licenses:check");
		// A regeneration before the check would make a stale committed file pass.
		expect(
			runs.some(run => /gen:licenses|gen-crate-notices|generate-third-party-notices\.ts(?! --check)/.test(run)),
		).toBe(false);
		expect(ci.jobs.static?.if?.match(/inputs\.\w+/g)).toEqual(["inputs.windows_candidate"]);
	});

	it("targets dev in skills-bump.yml and gates prior-release updater jobs cleanly for v0.1.0 bootstrap", () => {
		const skillsBump = workflows.find(entry => entry.name === "skills-bump.yml")?.text ?? "";
		expect(skillsBump).toContain("git push origin HEAD:dev");
		expect(skillsBump).toContain("--ref dev");
		expect(skillsBump).not.toContain("git push origin HEAD:main");

		const releaseText = workflows.find(entry => entry.name === "release.yml")?.text ?? "";
		const release = parse(releaseText) as {
			jobs: Record<
				string,
				{
					if?: string;
					needs?: string | string[];
					outputs?: Record<string, string>;
					steps?: { id?: string; run?: string }[];
				}
			>;
		};
		expect(release.jobs.prepare?.outputs).toHaveProperty("has_prior_release");
		expect(release.jobs["release-update-mac"]?.if).toContain("needs.prepare.outputs.has_prior_release == 'true'");
		expect(release.jobs["win-update-real"]?.if).toContain("needs.prepare.outputs.has_prior_release == 'true'");
		expect(release.jobs.publish?.if).toContain("needs.prepare.outputs.has_prior_release == 'false'");
		expect(release.jobs.publish?.if).toContain("needs.prepare.outputs.version == '0.1.0'");
		expect(release.jobs.publish?.if).toContain("needs.release-update-mac.result == 'skipped'");
		expect(release.jobs.publish?.if).toContain("needs.win-update-real.result == 'skipped'");
		expect(release.jobs.publish?.if).toContain("needs.release-update-mac.result == 'success'");
		expect(release.jobs.publish?.if).toContain("needs.win-update-real.result == 'success'");

		// Prior-release check must distinguish HTTP 200 vs 404-on-v0.1.0 bootstrap and fail hard on any other status.
		const metaRun = release.jobs.prepare?.steps?.find(step => step.id === "meta")?.run ?? "";
		expect(metaRun).toContain('if [ "$PRIOR_RELEASE_STATUS" = "200" ]; then');
		expect(metaRun).toContain('elif [ "$PRIOR_RELEASE_STATUS" = "404" ] && [ "$V" = "0.1.0" ]; then');
		expect(metaRun).toContain("refusing to skip prior-release updater gates");
		// Release notes scope the omp version requirement to the optional OMP adapter.
		expect(metaRun).toContain("optional OMP adapter");
		expect(metaRun).not.toContain("Requires omp **%s** or newer");

		// release-prune.sh must not crash with jq -e exit 4 if .keep is empty.
		const pruneScript = fs.readFileSync(path.join(PACKAGE_ROOT, "scripts/release-prune.sh"), "utf8");
		expect(pruneScript).not.toContain("jq -er '.keep | keys[]'");
		expect(pruneScript).toContain("jq -r '.keep | keys[]'");
	});

	it("keeps native-check and native-toolchain configured for fast, zero-coverage-loss Rust CI", () => {
		const nativeCheckText = actions.find(entry => entry.name === "actions/native-check")?.text ?? "";
		const nativeCheck = parse(nativeCheckText) as {
			runs: { steps: { name?: string; uses?: string; run?: string; with?: Record<string, unknown> }[] };
		};
		const steps = nativeCheck.runs.steps;
		const profileIdx = steps.findIndex(step => step.name === "Configure fast CI Cargo profiles");
		const toolchainIdx = steps.findIndex(step => step.uses === "./.github/actions/native-toolchain");
		expect(profileIdx).toBeGreaterThan(-1);
		expect(toolchainIdx).toBeGreaterThan(profileIdx);
		const profileRun = steps[profileIdx]?.run ?? "";
		expect(profileRun).toContain("CARGO_INCREMENTAL=0");
		expect(profileRun).toContain("CARGO_PROFILE_DEV_DEBUG=0");
		expect(profileRun).toContain("CARGO_PROFILE_TEST_DEBUG=0");
		// biome-ignore lint/suspicious/noTemplateCurlyInString: shell parameter expansion matched as written
		expect(profileRun).toContain('if [ "${RUNNER_OS:-}" != "Windows" ]; then');
		expect(profileRun).toContain("CARGO_PROFILE_DEV_SPLIT_DEBUGINFO=off");
		expect(profileRun).toContain("CARGO_PROFILE_TEST_SPLIT_DEBUGINFO=off");
		// Separate clippy (rmeta-only) and test (rlib) caches so clippy never poisons test dependency caches.
		const sharedKey = String(steps[toolchainIdx]?.with?.["shared-key"] ?? "");
		expect(sharedKey).toContain("native-check-clippy-debug0");
		expect(sharedKey).toContain("native-check-test-debug0");
		// Full fmt, clippy (single + split macOS legs), and workspace test coverage remains intact.
		const runs = steps.map(step => step.run ?? "");
		expect(runs).toContain("cargo fmt --all --check");
		expect(runs).toContain("cargo clippy --locked --workspace --all-targets -- -D warnings");
		expect(runs).toContain("cargo clippy --locked --workspace --lib --profile test -- -D warnings");
		expect(runs).toContain("cargo clippy --locked --workspace --lib --bins --test '*' -- -D warnings");
		expect(runs).toContain("cargo test --locked --workspace");
		// Integration leg must use `--test '*'` (never `--tests`, which compiles & reruns momo-core's 3,575 lib unit tests).
		expect(runs).toContain("cargo test --locked --workspace --bins --test '*'");
		expect(runs).not.toContain("cargo test --locked --workspace --bins --tests");
		// Unit sharding support: deterministic sorted round-robin with Windows-safe batched `--exact` invocations.
		const nativeCheckInputs = (nativeCheck as { inputs?: Record<string, unknown> }).inputs;
		expect(nativeCheckInputs).toHaveProperty("shard");
		// The shard runs .github/actions/native-check/unit-shard.mjs: one workspace --lib --no-run build, then the built
		// test executables directly. A per-crate `cargo test --manifest-path`/`-p` re-resolves features and rebuilt each
		// crate (Windows unit shards took 18 min, 10.5 of them rebuilds, in run 48234635067).
		const shardedUnitStep = steps.find(step => step.name?.startsWith("cargo test (unit shard"));
		expect(shardedUnitStep?.run).toBe('node "$UNIT_SHARD_SCRIPT" "$SHARD_SPEC"');
		expect(String((shardedUnitStep as { env?: Record<string, unknown> })?.env?.UNIT_SHARD_SCRIPT)).toBe(
			// biome-ignore lint/suspicious/noTemplateCurlyInString: a GitHub Actions expression, matched as written
			"${{ github.action_path }}/unit-shard.mjs",
		);
		const unitShardScript = fs.readFileSync(
			path.join(PACKAGE_ROOT, ".github", "actions", "native-check", "unit-shard.mjs"),
			"utf8",
		);
		expect(unitShardScript).toContain(
			'["test", "--locked", "--workspace", "--lib", "--no-run", "--message-format=json-render-diagnostics"]',
		);
		expect(unitShardScript).toContain('["metadata", "--locked", "--format-version", "1", "--no-deps"]');
		expect(unitShardScript).toContain("missingLibBinaries(");
		expect(unitShardScript).toContain('"--exact"');
		expect(unitShardScript).not.toMatch(/"--manifest-path"|"-p"|"--package"/);
		expect(unitShardScript.match(/\["test",/g)).toHaveLength(1);

		// Preview browser staging caches and verifies with `--check` on both macOS and Windows.
		const previewActionText = actions.find(entry => entry.name === "actions/stage-preview-browser")?.text ?? "";
		const previewAction = parse(previewActionText) as {
			runs: { steps: { name?: string; if?: string; uses?: string; run?: string }[] };
		};
		const previewRestore = previewAction.runs.steps.find(step => step.uses?.startsWith("actions/cache/restore@"));
		const previewSave = previewAction.runs.steps.find(step => step.uses?.startsWith("actions/cache/save@"));
		const previewCheck = previewAction.runs.steps.find(step =>
			step.run?.includes("stage-preview-browser.ts --check"),
		);
		expect(previewRestore?.if).toBeUndefined();
		expect(previewSave?.if).not.toContain("runner.os");
		expect(previewCheck?.if).not.toContain("runner.os");
		// macOS (7 GB) builds momo-core's unit tests alone before each full command, so its two largest rustc never
		// run together; on Linux and Windows the full commands run as they are.
		const macFirst = [
			[
				"cargo clippy --locked --workspace --lib --profile test -- -D warnings",
				"cargo clippy --locked --workspace --all-targets -- -D warnings",
			],
			["cargo test --locked --workspace --lib --no-run", "cargo test --locked --workspace"],
		] as const;
		for (const [first, full] of macFirst) {
			const at = runs.indexOf(first);
			expect(at, first).toBeGreaterThan(-1);
			expect(runs.indexOf(full), full).toBe(at + 1);
			expect((steps[at] as { if?: string }).if).toContain("runner.os == 'macOS'");
			expect((steps[at + 1] as { if?: string }).if).not.toContain("runner.os");
		}

		// Regression guards on Cargo profiles and POSIX unwind-tables config (prevent 15-45 min CI/release blowups):
		const cargoToml = fs.readFileSync(path.join(PACKAGE_ROOT, "native/momo/Cargo.toml"), "utf8");
		expect(cargoToml).toMatch(/^\[profile\.dev\]\s[\s\S]*?^debug = 0$/m);
		expect(cargoToml).toMatch(/^\[profile\.dev\]\s[\s\S]*?^codegen-units = 16$/m);
		expect(cargoToml).toMatch(/^\[profile\.dev\.package\."\*"]\s[\s\S]*?^opt-level = 1$/m);
		expect(cargoToml).toMatch(/^\[profile\.release\]\s[\s\S]*?^lto = false$/m);
		expect(cargoToml).toMatch(/^\[profile\.release\]\s[\s\S]*?^strip = true$/m);
		expect(cargoToml).toMatch(/^\[profile\.release\]\s[\s\S]*?^opt-level = "s"$/m);
		expect(cargoToml).toMatch(/^\[profile\.release\.package\.momo-core\]\s[\s\S]*?^opt-level = 0$/m);
		const cargoConfig = fs.readFileSync(path.join(PACKAGE_ROOT, "native/momo/.cargo/config.toml"), "utf8");
		expect(cargoConfig).toContain("force-unwind-tables=no");
		for (const crate of ["tauri-shell", "shell-preview"] as const) {
			const toml = fs.readFileSync(path.join(PACKAGE_ROOT, `native/momo/crates/${crate}/Cargo.toml`), "utf8");
			expect(toml, crate).toMatch(/^\[profile\.dev\]\s[\s\S]*?^debug = 0$/m);
		}

		// Every job shares the unified release profile in native/momo/Cargo.toml (momo-core opt-level=0, deps opt-level="s"):
		// overriding all deps to opt-level=0 took 9m33s on macOS vs 1m56s and poisoned shared-key native-bin.
		const installActionText = actions.find(entry => entry.name === "actions/install")?.text ?? "";
		const installAction = parse(installActionText) as {
			inputs?: Record<string, unknown>;
			runs: { steps: { run?: string }[] };
		};
		expect(installAction.inputs).not.toHaveProperty("native-profile");
		const installRuns = installAction.runs.steps.map(step => step.run ?? "").join("\n");
		expect(installRuns).not.toContain("CARGO_PROFILE_RELEASE_OPT_LEVEL=");
		expect(installRuns).not.toContain("CARGO_PROFILE_RELEASE_STRIP=");

		// native-parity supports sharding and runs session-processes.test.ts once on shard 1 only.
		const nativeParityText = actions.find(entry => entry.name === "actions/native-parity")?.text ?? "";
		const nativeParity = parse(nativeParityText) as {
			inputs?: Record<string, unknown>;
			runs: { steps: { name?: string; if?: string; run?: string }[] };
		};
		expect(nativeParity.inputs).toHaveProperty("shard");
		const aloneStep = nativeParity.runs.steps.find(step => step.run?.includes("session-processes.test.ts"));
		expect(aloneStep?.if).toContain("startsWith(inputs.shard, '1/')");

		const nativeToolchainText = actions.find(entry => entry.name === "actions/native-toolchain")?.text ?? "";
		const nativeToolchain = parse(nativeToolchainText) as {
			inputs?: Record<string, unknown>;
			runs: { steps: { uses?: string; with?: Record<string, unknown> }[] };
		};
		expect(nativeToolchain.inputs).toHaveProperty("shared-key");
		const rustCache = nativeToolchain.runs.steps.find(step => step.uses?.startsWith("Swatinem/rust-cache@"));
		expect(rustCache?.with?.["cache-on-failure"]).toBe(true);
		// biome-ignore lint/suspicious/noTemplateCurlyInString: GitHub Actions expression matched as written
		expect(rustCache?.with?.["shared-key"]).toBe("${{ inputs.shared-key }}");
		// Root Cargo.toml, .cargo/config.toml and tauri/preview Cargo.tomls invalidate Swatinem/rust-cache via prefix-key.
		expect(String(rustCache?.with?.["prefix-key"] ?? "")).toContain("native/momo/Cargo.toml");
		expect(String(rustCache?.with?.["prefix-key"] ?? "")).toContain("native/momo/.cargo/config.toml");
		expect(String(rustCache?.with?.["prefix-key"] ?? "")).toContain("native/momo/crates/tauri-shell/Cargo.toml");
		expect(String(rustCache?.with?.["prefix-key"] ?? "")).toContain("native/momo/crates/shell-preview/Cargo.toml");

		// tauri-shell derives its cache key from build-tauri.ts --source-sha256 (immune to tauri-build's generated gen/).
		const tauriShellText = actions.find(entry => entry.name === "actions/tauri-shell")?.text ?? "";
		expect(tauriShellText).toContain("bun scripts/build-tauri.ts --source-sha256");
		expect(tauriShellText).not.toContain("hashFiles(");
		// `cargo clean -p` fails the whole build on a package the shell no longer depends on (v0.13.3, momo-sysproxy
		// after #223): every package it names is one of tauri-shell's path dependencies.
		const cleaned = [
			...(tauriShellText.match(/cargo clean((?: -p [\w-]+)+)/)?.[1] ?? "").matchAll(/-p ([\w-]+)/g),
		].map(match => match[1]);
		expect(cleaned.length).toBeGreaterThan(0);
		const tauriShellToml = fs.readFileSync(
			path.join(PACKAGE_ROOT, "native/momo/crates/tauri-shell/Cargo.toml"),
			"utf8",
		);
		const pathPackages = [...tauriShellToml.matchAll(/^([\w-]+)\s*=\s*\{([^}\n]*\bpath\s*=[^}\n]*)\}/gm)].map(
			match => match[2].match(/\bpackage\s*=\s*"([\w-]+)"/)?.[1] ?? match[1],
		);
		for (const name of cleaned) expect(pathPackages, name).toContain(name);

		// release.yml splits Linux, Windows (including 2-shard unit) and macOS arm64 native checks across parallel
		// legs, keeps Wave-1 macOS jobs <= 8, centralizes `momo-bin` in one producer per OS (`bins-linux`, `bins-mac`,
		// `bins-win (windows, core)`), defers packaging `momo-bin` restore behind pre-staging, splits `mac-smoke` and
		// `win-smoke` after packaging, and cancels duplicate in-flight `mac-main.yml` runs in `prepare`.
		const release = parse(workflows.find(entry => entry.name === "release.yml")?.text ?? "") as {
			jobs: Record<
				string,
				{
					name?: string;
					"runs-on"?: string;
					"timeout-minutes"?: number;
					needs?: string | string[];
					permissions?: Record<string, string>;
					steps?: Array<{
						name?: string;
						if?: string;
						uses?: string;
						run?: string;
						with?: Record<string, unknown>;
					}>;
					strategy?: {
						matrix?: {
							shard?: number[];
							include?: Array<{
								os?: string;
								name?: string;
								kind?: string;
								checks?: string;
								shard?: string;
								mode?: string;
								test_automation?: string;
							}>;
						};
					};
				}
			>;
		};
		const nativeLinuxChecks = (release.jobs.native?.strategy?.matrix?.include ?? [])
			.filter(entry => entry.os === "ubuntu-latest")
			.map(entry => entry.checks)
			.sort();
		expect(nativeLinuxChecks).toEqual(["clippy", "integration", "unit"]);
		const nativeMacChecks = (release.jobs.native?.strategy?.matrix?.include ?? [])
			.filter(entry => entry.os === "macos-latest")
			.map(entry => entry.checks)
			.sort();
		expect(nativeMacChecks).toEqual(["clippy-lib-test", "clippy-targets", "integration", "unit"]);
		const nativeWinEntries = (release.jobs.native?.strategy?.matrix?.include ?? []).filter(
			entry => entry.os === "windows-latest",
		);
		expect(nativeWinEntries.map(entry => `${entry.checks}${entry.shard ? `:${entry.shard}` : ""}`).sort()).toEqual([
			"clippy",
			"integration",
			"unit:1/2",
			"unit:2/2",
		]);
		expect(release.jobs.native?.["timeout-minutes"]).toBeLessThanOrEqual(25);
		const tauriLegs = (release.jobs.tauri?.strategy?.matrix?.include ?? [])
			.map(entry => `${entry.os}:${entry.mode}`)
			.sort();
		expect(tauriLegs).toEqual([
			"macos-latest:clippy",
			"macos-latest:test",
			"windows-latest:clippy",
			"windows-latest:test",
		]);
		expect(release.jobs.tauri?.["timeout-minutes"]).toBeLessThanOrEqual(25);
		expect(
			release.jobs.tauri?.steps?.some(
				step => step.uses?.startsWith("actions/cache@") && String(step.with?.key ?? "").startsWith("pw-chromium-"),
			),
		).toBe(true);

		// Packaging jobs defer `momo-bin` until after pre-staging (`stage-preview-browser`, `build:memory`,
		// `build:agent-desktop`, `ci-fetch-out.sh`) and wait on their OS's single `momo-bin` producer first.
		for (const [pkgJob, producerName] of [
			["mac", "bins-mac"],
			["win", "bins-win (windows, core)"],
		] as const) {
			const steps = release.jobs[pkgJob]?.steps ?? [];
			const installSteps = steps
				.map((step, index) => ({ step, index }))
				.filter(({ step }) => step.uses === "./.github/actions/install");
			expect(installSteps, pkgJob).toHaveLength(2);
			expect(installSteps[0]?.step.with?.electron, pkgJob).toBe("false");
			expect(installSteps[0]?.step.with?.native, pkgJob).toBe("false");
			expect(installSteps[1]?.step.with?.packages, pkgJob).toBe("false");
			expect(installSteps[1]?.step.with?.electron, pkgJob).toBe("false");
			expect(installSteps[1]?.step.with?.native, pkgJob).toBe("true");
			const waitIdx = steps.findIndex(step => step.run?.includes(`scripts/ci-wait-job.sh "${producerName}"`));
			const previewIdx = steps.findIndex(step => step.uses === "./.github/actions/stage-preview-browser");
			const fetchOutIdx = steps.findIndex(step => step.run?.includes("scripts/ci-fetch-out.sh"));
			const packIdx = steps.findIndex(step => step.name === "Package");
			expect(waitIdx, pkgJob).toBeGreaterThan(previewIdx);
			expect(waitIdx, pkgJob).toBeGreaterThan(fetchOutIdx);
			expect(installSteps[1]?.index, pkgJob).toBe(waitIdx + 1);
			expect(packIdx, pkgJob).toBeGreaterThan(installSteps[1]?.index ?? -1);
			expect(release.jobs[pkgJob]?.["timeout-minutes"], pkgJob).toBeLessThanOrEqual(30);
		}
		expect(release.jobs["mac-smoke"]?.needs).toEqual(["prepare", "mac"]);
		expect(release.jobs["win-smoke"]?.needs).toEqual(["prepare", "win"]);
		const releaseNodeShards = (release.jobs.check?.strategy?.matrix?.include ?? []).filter(entry =>
			entry.name?.startsWith("node "),
		);
		expect(releaseNodeShards).toHaveLength(4);
		expect(release.jobs["win-platform"]?.strategy?.matrix?.shard).toEqual([1, 2, 3, 4, 5]);
		expect(release.jobs["mac-native"]?.strategy?.matrix?.shard).toEqual([1, 2]);
		expect(release.jobs["mac-native"]?.needs).toEqual(["prepare", "bins-mac"]);
		expect(release.jobs["bins-mac-test"]?.needs).toEqual(["prepare", "bins-mac"]);

		// Single `momo-bin` producer per OS: `bins-linux`, `bins-mac`, `bins-win (windows, core)` are the only Wave-1
		// jobs that invoke `install` with `native` enabled directly; every consumer waits on its OS producer via
		// `ci-wait-job.sh` (with `packages: "false"`) or `needs: [prepare, bins-mac]` before restoring `momo-bin`.
		const directWave1NativeProducers = Object.entries(release.jobs)
			.filter(([, job]) => {
				const needs = typeof job.needs === "string" ? [job.needs] : (job.needs ?? []);
				if (needs.some(dep => dep !== "prepare")) return false;
				return (job.steps ?? []).some(step => {
					if (step.uses !== "./.github/actions/install") return false;
					if (step.with?.packages === "false") return false;
					const native = step.with?.native;
					const electron = step.with?.electron;
					if (native === "false") return false;
					if (native === undefined && electron === "false") return false;
					return true;
				});
			})
			.map(([id]) => id)
			.sort();
		expect(directWave1NativeProducers).toEqual(["bins-linux", "bins-mac", "bins-win"]);
		expect(release.jobs["bins-linux"]?.["runs-on"]).toBe("ubuntu-latest");
		expect(release.jobs["bins-mac"]?.["runs-on"]).toBe("macos-latest");
		const binsWinLegs = (release.jobs["bins-win"]?.strategy?.matrix?.include ?? []).map(
			entry => `${entry.kind}:${entry.name}`,
		);
		expect(binsWinLegs.sort()).toEqual([
			"core:windows, core",
			"tauri:windows, release",
			"tauri:windows, test-automation",
		]);
		for (const [consumer, producer] of [
			["check", "bins-linux"],
			["readers", "bins-linux"],
			["win-platform", "bins-win (windows, core)"],
		] as const) {
			const steps = release.jobs[consumer]?.steps ?? [];
			const waitIdx = steps.findIndex(step => step.run?.includes(`scripts/ci-wait-job.sh "${producer}"`));
			const firstInstall = steps.findIndex(step => step.uses === "./.github/actions/install");
			const secondInstall = steps.findIndex(
				(step, idx) => idx > firstInstall && step.uses === "./.github/actions/install",
			);
			expect(firstInstall, consumer).toBeGreaterThan(-1);
			expect(steps[firstInstall]?.with?.native, consumer).toBe("false");
			expect(waitIdx, consumer).toBeGreaterThan(firstInstall);
			expect(secondInstall, consumer).toBe(waitIdx + 1);
			expect(steps[secondInstall]?.with?.packages, consumer).toBe("false");
			expect(steps[secondInstall]?.with?.native, consumer).toBe("true");
		}

		// Every `ci-wait-job.sh "<name>"` target in release.yml must match an actual job display name in release.yml.
		const releaseJobNames = new Set<string>();
		for (const [id, job] of Object.entries(release.jobs)) {
			const include = job.strategy?.matrix?.include;
			const shards = job.strategy?.matrix?.shard;
			if (Array.isArray(include) && include.length > 0) {
				for (const item of include) {
					const rendered = (job.name ?? id).replace(/\$\{\{\s*matrix\.([A-Za-z0-9_]+)\s*\}\}/g, (_, k: string) =>
						String((item as Record<string, unknown>)[k] ?? ""),
					);
					releaseJobNames.add(rendered);
				}
			} else if (Array.isArray(shards) && shards.length > 0) {
				for (const shard of shards) {
					releaseJobNames.add((job.name ?? id).replace(/\$\{\{\s*matrix\.shard\s*\}\}/g, String(shard)));
				}
			} else {
				releaseJobNames.add(job.name ?? id);
			}
		}
		for (const [id, job] of Object.entries(release.jobs)) {
			for (const step of job.steps ?? []) {
				for (const [, target] of (step.run ?? "").matchAll(/scripts\/ci-wait-job\.sh\s+"([^"]+)"/g)) {
					expect(releaseJobNames.has(target ?? ""), `${id} waits on unknown job "${target}"`).toBe(true);
				}
			}
		}

		// macOS Wave-1 burst cap: at most 8 macOS jobs may start directly after `prepare` (avoids MacCloud's 300 s
		// >8-runner backoff seen in run 48110341272).
		let macWave1Count = 0;
		for (const job of Object.values(release.jobs)) {
			const needs = typeof job.needs === "string" ? [job.needs] : (job.needs ?? []);
			const isWave1 = needs.length === 0 || needs.every(dep => dep === "prepare");
			if (!isWave1) continue;
			const runsOn = String(job["runs-on"] ?? "");
			if (runsOn.startsWith("macos")) {
				const shards = job.strategy?.matrix?.shard;
				const include = job.strategy?.matrix?.include;
				macWave1Count += Array.isArray(shards) ? shards.length : Array.isArray(include) ? include.length : 1;
			} else if (runsOn.includes("matrix.os") && Array.isArray(job.strategy?.matrix?.include)) {
				macWave1Count += job.strategy.matrix.include.filter(entry =>
					String(entry.os ?? "").startsWith("macos"),
				).length;
			}
		}
		expect(macWave1Count).toBeLessThanOrEqual(8);

		// `prepare` cancels duplicate active `mac-main.yml` runs so macOS runners stay free for `release.yml`.
		expect(release.jobs.prepare?.permissions?.actions).toBe("write");
		const cancelMacMainStep = release.jobs.prepare?.steps?.find(
			step => step.name === "Cancel duplicate mac-main runs",
		);
		expect(cancelMacMainStep?.run).toContain("actions/workflows/mac-main.yml/runs");
		expect(cancelMacMainStep?.run).toContain("/cancel");

		// mac-checks.yml splits native checks across clippy (tests), clippy (targets), unit, and integration,
		// and shards mac-native across 2 runners.
		const macChecks = parse(workflows.find(entry => entry.name === "mac-checks.yml")?.text ?? "") as {
			jobs: Record<
				string,
				{
					env?: Record<string, string>;
					strategy?: { matrix?: { shard?: number[]; include?: Array<{ checks?: string }> } };
					steps?: { uses?: string; with?: Record<string, unknown> }[];
				}
			>;
		};
		expect(macChecks.jobs.native?.env).toBeUndefined();
		const macChecksLegs = (macChecks.jobs.native?.strategy?.matrix?.include ?? []).map(entry => entry.checks).sort();
		expect(macChecksLegs).toEqual(["clippy-lib-test", "clippy-targets", "integration", "unit"]);
		expect(macChecks.jobs["mac-native"]?.strategy?.matrix?.shard).toEqual([1, 2]);
		const nativeStep = macChecks.jobs.native?.steps?.find(step => step.uses === "./.github/actions/native-check");
		expect(nativeStep).toBeDefined();
		// biome-ignore lint/suspicious/noTemplateCurlyInString: GitHub Actions expression matched as written
		expect(nativeStep?.with?.checks).toBe("${{ matrix.checks }}");
	});

	it("deduplicates only the 5 CI-verified job groups in release.yml with a strictly fail-closed publish gate", () => {
		const release = parse(workflows.find(entry => entry.name === "release.yml")?.text ?? "") as {
			jobs: Record<
				string,
				{
					if?: string;
					needs?: string | string[];
					outputs?: Record<string, string>;
					steps?: { id?: string; run?: string }[];
				}
			>;
		};

		expect(release.jobs.prepare?.outputs).toHaveProperty("ci_verified");
		expect(release.jobs.prepare?.outputs).toHaveProperty("ci_verified_via");
		// The verifier diffs the release commit against its parent, so prepare's checkout holds both.
		const prepareCheckout = release.jobs.prepare?.steps?.[0] as { uses?: string; with?: Record<string, unknown> };
		expect(prepareCheckout?.uses).toMatch(/^actions\/checkout@[0-9a-f]{40}$/);
		expect(prepareCheckout?.with?.["fetch-depth"]).toBe(2);
		const metaRun = release.jobs.prepare?.steps?.find(step => step.id === "meta")?.run ?? "";
		expect(metaRun).toContain("node scripts/release-ci-verify.mjs --result-file");
		expect(metaRun).toContain('--via-file "$CI_VIA_FILE"');
		expect(metaRun).toContain('echo "ci_verified=false" >> "$GITHUB_OUTPUT"');
		// `via` is set only beside a verified run and only to the verifier's `exact` or `parent`; otherwise it stays "".
		expect(metaRun).toContain('[ "$CI_VIA" = "exact" ] || [ "$CI_VIA" = "parent" ]');
		expect(metaRun).toContain('echo "ci_verified_via=$CI_VIA" >> "$GITHUB_OUTPUT"');
		expect(metaRun).toContain('echo "ci_verified_via=" >> "$GITHUB_OUTPUT"');

		const deduped = ["static", "check", "win-platform", "native", "mac-native"] as const;
		const alwaysRun = [
			"build",
			"tauri",
			"mac",
			"mac-smoke",
			"win",
			"win-smoke",
			"release-update-mac",
			"win-update-real",
			"prune",
		] as const;
		for (const job of deduped) {
			expect(release.jobs[job]?.if, job).toContain("needs.prepare.outputs.ci_verified != 'true'");
		}
		for (const job of alwaysRun) {
			expect(release.jobs[job]?.if ?? "", job).not.toContain("ci_verified");
		}
		// What the commit itself can still change under its parent's run: the tests reading the release files.
		expect(release.jobs.readers?.if).toContain("needs.prepare.outputs.ci_verified == 'true'");
		expect(release.jobs.readers?.if).toContain("needs.prepare.outputs.ci_verified_via == 'parent'");
		expect(release.jobs.publish?.needs).toContain("readers");
		expect(release.jobs.prune?.needs).toEqual(["prepare", "publish"]);

		// Evaluate the actual `publish.if` and `prune.if` expressions from release.yml across their truth tables.
		const publishIf = release.jobs.publish?.if ?? "";
		expect(publishIf).toContain("always()");
		expect(publishIf).toContain("!cancelled()");
		// dry_run=true must still run publish's asset/checksum/metadata verification and prune's dry-run preview;
		// only the actual tag/GitHub Release write step is guarded by `inputs.dry_run != true`.
		expect(publishIf).not.toContain("dry_run");
		const createReleaseStep = release.jobs.publish?.steps?.find(
			step => (step as { name?: string }).name === "Create tag and release",
		) as { if?: string; run?: string } | undefined;
		expect(createReleaseStep?.if).toBe("inputs.dry_run != true");
		expect(createReleaseStep?.run).toContain("gh release create");

		const pruneIf = release.jobs.prune?.if ?? "";
		expect(pruneIf).toContain("always()");
		expect(pruneIf).toContain("!cancelled()");
		expect(pruneIf).toContain("needs.publish.result == 'success'");

		type GateCtx = {
			cancelled: boolean;
			dryRun: boolean | null;
			prepareResult: string;
			release: string;
			ciVerified: string;
			ciVerifiedVia: string;
			hasPriorRelease: string;
			version: string;
			results: Record<string, string>;
		};

		function evalWorkflowIf(expr: string, ctx: GateCtx): boolean {
			const tokens = expr.match(/&&|\|\||==|!=|!|\(|\)|'[^']*'|[A-Za-z_][A-Za-z0-9_.-]*(?:\(\))?/g) ?? [];
			let pos = 0;
			const lookup = (tok: string): string | boolean | null => {
				if (tok === "always()") return true;
				if (tok === "cancelled()") return ctx.cancelled;
				if (tok === "true") return true;
				if (tok === "false") return false;
				if (tok.startsWith("'") && tok.endsWith("'")) return tok.slice(1, -1);
				if (tok === "inputs.dry_run") return ctx.dryRun;
				if (tok === "needs.prepare.result") return ctx.prepareResult;
				if (tok === "needs.prepare.outputs.release") return ctx.release;
				if (tok === "needs.prepare.outputs.ci_verified") return ctx.ciVerified;
				if (tok === "needs.prepare.outputs.ci_verified_via") return ctx.ciVerifiedVia;
				if (tok === "needs.prepare.outputs.has_prior_release") return ctx.hasPriorRelease;
				if (tok === "needs.prepare.outputs.version") return ctx.version;
				const match = /^needs\.([A-Za-z0-9_-]+)\.result$/.exec(tok);
				if (match?.[1]) return ctx.results[match[1]] ?? "";
				throw new Error(`Unexpected token in workflow if: ${tok}`);
			};
			const parseOr = (): boolean => {
				let left = parseAnd();
				while (tokens[pos] === "||") {
					pos++;
					const right = parseAnd();
					left = left || right;
				}
				return left;
			};
			const parseAnd = (): boolean => {
				let left = parseUnary();
				while (tokens[pos] === "&&") {
					pos++;
					const right = parseUnary();
					left = left && right;
				}
				return left;
			};
			const parseUnary = (): boolean => {
				if (tokens[pos] === "!") {
					pos++;
					return !parseUnary();
				}
				return parsePrimary();
			};
			const parsePrimary = (): boolean => {
				if (tokens[pos] === "(") {
					pos++;
					const value = parseOr();
					expect(tokens[pos]).toBe(")");
					pos++;
					return value;
				}
				const lhs = lookup(tokens[pos++] ?? "");
				if (tokens[pos] === "==" || tokens[pos] === "!=") {
					const op = tokens[pos++];
					const rhs = lookup(tokens[pos++] ?? "");
					return op === "==" ? lhs === rhs : lhs !== rhs;
				}
				return Boolean(lhs);
			};
			const result = parseOr();
			expect(pos).toBe(tokens.length);
			return result;
		}
		const evalPublishIf = (ctx: GateCtx) => evalWorkflowIf(publishIf, ctx);
		const evalReadersIf = (ctx: GateCtx) => evalWorkflowIf(release.jobs.readers?.if ?? "", ctx);
		const evalPruneIf = (ctx: GateCtx) => evalWorkflowIf(pruneIf, ctx);

		const base = (overrides: Partial<GateCtx> = {}): GateCtx => ({
			cancelled: false,
			dryRun: null,
			prepareResult: "success",
			release: "true",
			ciVerified: "false",
			ciVerifiedVia: "",
			hasPriorRelease: "true",
			version: "0.2.0",
			results: {
				build: "success",
				tauri: "success",
				mac: "success",
				"mac-smoke": "success",
				win: "success",
				"win-smoke": "success",
				static: "success",
				check: "success",
				"win-platform": "success",
				native: "success",
				"mac-native": "success",
				"release-update-mac": "success",
				"win-update-real": "success",
				readers: "skipped",
				publish: "success",
			},
			...overrides,
		});

		const dedupedSkipped = {
			static: "skipped",
			check: "skipped",
			"win-platform": "skipped",
			native: "skipped",
			"mac-native": "skipped",
			readers: "success",
		};
		const updatersSkipped = {
			"release-update-mac": "skipped",
			"win-update-real": "skipped",
		};

		// Valid publish paths (including dry_run=true asset/metadata verification):
		expect(evalPublishIf(base())).toBe(true);
		expect(evalPublishIf(base({ dryRun: true }))).toBe(true);
		expect(
			evalPublishIf(
				base({ ciVerified: "true", ciVerifiedVia: "parent", results: { ...base().results, ...dedupedSkipped } }),
			),
		).toBe(true);
		expect(
			evalPublishIf(
				base({
					ciVerified: "true",
					ciVerifiedVia: "parent",
					hasPriorRelease: "false",
					version: "0.1.0",
					results: { ...base().results, ...dedupedSkipped, ...updatersSkipped },
				}),
			),
		).toBe(true);
		expect(
			evalPublishIf(
				base({
					ciVerified: "false",
					hasPriorRelease: "false",
					version: "0.1.0",
					results: { ...base().results, ...updatersSkipped },
				}),
			),
		).toBe(true);

		// Fail-closed publish rejections:
		expect(evalPublishIf(base({ cancelled: true }))).toBe(false);
		expect(evalPublishIf(base({ release: "false" }))).toBe(false);
		expect(evalPublishIf(base({ prepareResult: "failure" }))).toBe(false);

		// Core jobs cannot be skipped or failed even when ci_verified is true:
		for (const coreJob of ["build", "tauri", "mac", "mac-smoke", "win", "win-smoke"]) {
			for (const bad of ["failure", "cancelled", "skipped"]) {
				expect(
					evalPublishIf(
						base({
							ciVerified: "true",
							ciVerifiedVia: "parent",
							results: { ...base().results, ...dedupedSkipped, [coreJob]: bad },
						}),
					),
					`${coreJob}=${bad}`,
				).toBe(false);
			}
		}

		// Deduped jobs cannot be skipped when ci_verified != 'true', and cannot fail/cancel when ci_verified == 'true':
		for (const job of deduped) {
			expect(
				evalPublishIf(base({ ciVerified: "false", results: { ...base().results, [job]: "skipped" } })),
				`ci_verified=false ${job}=skipped`,
			).toBe(false);
			expect(
				evalPublishIf(
					base({
						ciVerified: "true",
						ciVerifiedVia: "parent",
						results: { ...base().results, ...dedupedSkipped, [job]: "failure" },
					}),
				),
				`ci_verified=true ${job}=failure`,
			).toBe(false);
			expect(
				evalPublishIf(
					base({
						ciVerified: "true",
						ciVerifiedVia: "parent",
						results: { ...base().results, ...dedupedSkipped, [job]: "cancelled" },
					}),
				),
				`ci_verified=true ${job}=cancelled`,
			).toBe(false);
		}

		// Under a verified run the release-file readers must pass; without one they never stand in for the full groups:
		for (const bad of ["failure", "cancelled", "skipped"]) {
			expect(
				evalPublishIf(
					base({
						ciVerified: "true",
						ciVerifiedVia: "parent",
						results: { ...base().results, ...dedupedSkipped, readers: bad },
					}),
				),
				`ci_verified=true readers=${bad}`,
			).toBe(false);
		}
		expect(
			evalPublishIf(base({ ciVerified: "false", results: { ...base().results, ...dedupedSkipped } })),
			"ci_verified=false with the groups skipped",
		).toBe(false);

		// The exact SHA's own run already ran the readers' tests on this commit: readers is skipped, and must be.
		const exactSkipped = { ...base().results, ...dedupedSkipped, readers: "skipped" };
		expect(evalReadersIf(base({ ciVerified: "true", ciVerifiedVia: "exact" }))).toBe(false);
		expect(evalReadersIf(base({ ciVerified: "true", ciVerifiedVia: "parent" }))).toBe(true);
		expect(evalReadersIf(base({ ciVerified: "false", ciVerifiedVia: "" }))).toBe(false);
		expect(evalReadersIf(base({ ciVerified: "false", ciVerifiedVia: "parent" }))).toBe(false);
		expect(evalReadersIf(base({ ciVerified: "true", ciVerifiedVia: "parent", release: "false" }))).toBe(false);
		expect(evalPublishIf(base({ ciVerified: "true", ciVerifiedVia: "exact", results: exactSkipped }))).toBe(true);
		for (const bad of ["success", "failure", "cancelled"]) {
			expect(
				evalPublishIf(
					base({ ciVerified: "true", ciVerifiedVia: "exact", results: { ...exactSkipped, readers: bad } }),
				),
				`via=exact readers=${bad}`,
			).toBe(false);
		}
		// The parent's run never stands in without readers green, nor a verified run with no or an unknown `via`.
		expect(evalPublishIf(base({ ciVerified: "true", ciVerifiedVia: "parent", results: exactSkipped }))).toBe(false);
		for (const via of ["", "other"]) {
			for (const readers of ["success", "skipped"]) {
				expect(
					evalPublishIf(base({ ciVerified: "true", ciVerifiedVia: via, results: { ...exactSkipped, readers } })),
					`via=${via} readers=${readers}`,
				).toBe(false);
			}
		}

		// Updater gates remain strict:
		expect(
			evalPublishIf(
				base({
					hasPriorRelease: "false",
					version: "0.2.0",
					results: { ...base().results, ...updatersSkipped },
				}),
			),
		).toBe(false);
		expect(
			evalPublishIf(
				base({
					hasPriorRelease: "true",
					results: { ...base().results, "release-update-mac": "skipped" },
				}),
			),
		).toBe(false);
		expect(
			evalPublishIf(
				base({
					hasPriorRelease: "true",
					results: { ...base().results, "win-update-real": "failure" },
				}),
			),
		).toBe(false);

		// prune.if truth table (runs after publish succeeds, even when transitive ancestors were skipped, and in dry_run):
		expect(evalPruneIf(base())).toBe(true);
		expect(evalPruneIf(base({ dryRun: true }))).toBe(true);
		expect(
			evalPruneIf(
				base({
					ciVerified: "true",
					ciVerifiedVia: "parent",
					hasPriorRelease: "false",
					version: "0.1.0",
					results: { ...base().results, ...dedupedSkipped, ...updatersSkipped, publish: "success" },
				}),
			),
		).toBe(true);
		expect(evalPruneIf(base({ cancelled: true }))).toBe(false);
		expect(evalPruneIf(base({ release: "false" }))).toBe(false);
		expect(evalPruneIf(base({ prepareResult: "failure" }))).toBe(false);
		for (const badPublish of ["failure", "cancelled", "skipped"]) {
			expect(
				evalPruneIf(base({ results: { ...base().results, publish: badPublish } })),
				`prune publish=${badPublish}`,
			).toBe(false);
		}
	});
});

/**
 * The shipped CSP is the only thing between model output and an outbound
 * request, and nothing in the renderer enforces it — so it is read back off the
 * HTML head that actually ships.
 */
describe("renderer content security policy", () => {
	function sources(directive: string): string[] {
		const html = fs.readFileSync(path.join(PACKAGE_ROOT, "src/renderer/index.html"), "utf8");
		const content = /http-equiv="Content-Security-Policy"[^>]*content="([^"]+)"/.exec(html)?.[1];
		if (!content) throw new Error("index.html declares no Content-Security-Policy");
		const entry = content
			.split(";")
			.map(part => part.trim())
			.find(part => part.split(" ")[0] === directive);
		if (!entry) throw new Error(`CSP declares no ${directive}`);
		return entry.split(" ").slice(1);
	}

	it("cannot fetch a remote image for markdown a model wrote", () => {
		// Explicit, not inherited: without img-src the policy falls back to
		// default-src, and a later relaxation there would silently re-open this.
		expect(sources("img-src")).toEqual(["'self'", "data:", "blob:"]);
	});

	it("keeps script execution and network calls inside the app", () => {
		expect(sources("script-src")).toEqual(["'self'"]);
		expect(sources("connect-src")).toEqual(["'self'"]);
	});

	it("plays media only from the app, blobs and main's token-gated momo-media streams", () => {
		expect(sources("media-src")).toEqual(["'self'", "blob:", "momo-media:"]);
	});
});

describe("the Tauri host's version", () => {
	it("is the app's version, so Windows shows Momo.exe's ProductVersion as the release", () => {
		// v0.132.1 shipped Momo.exe with FileVersion 0.132.1 (electron-builder's rcedit) and ProductVersion 0.1.0
		// (tauri.conf.json's own version, which tauri-build writes into the version resource).
		const tauriDir = path.join(__dirname, "../../native/momo/crates/tauri-shell");
		const config = JSON.parse(fs.readFileSync(path.join(tauriDir, "tauri.conf.json"), "utf8")) as { version: string };
		expect(path.resolve(tauriDir, config.version)).toBe(path.resolve(__dirname, "../../package.json"));
		expect(fs.readFileSync(path.join(tauriDir, "build.rs"), "utf8")).toContain(
			"cargo:rerun-if-changed=../../../../package.json",
		);
	});
});

describe("native-check unit shards (.github/actions/native-check/unit-shard.mjs)", () => {
	const names = (count: number) =>
		Array.from({ length: count }, (_, i) => `module_${i % 7}::tests::case_${String(i).padStart(4, "0")}`).sort();

	it("deals every listed test to exactly one shard for any shard count", () => {
		for (const count of [0, 1, 2, 35, 556, 1117]) {
			const tests = names(count);
			for (const total of [1, 2, 3, 5]) {
				const dealt = Array.from({ length: total }, (_, i) => selectShard(tests, i + 1, total)).flat();
				expect(dealt.sort()).toEqual(tests);
				expect(new Set(dealt).size).toBe(tests.length);
			}
		}
	});

	it("rejects malformed shard specifiers", () => {
		expect(parseShardSpec("2/2")).toEqual({ shard: 2, total: 2 });
		for (const bad of ["", "0/2", "3/2", "1", "a/b", undefined]) expect(() => parseShardSpec(bad)).toThrow();
	});

	it("batches names under the Windows command-line limit without dropping or reordering any", () => {
		const tests = Array.from(
			{ length: 3000 },
			(_, i) => `a::very::long::module::path::tests::case_${i}_${"x".repeat(40)}`,
		);
		const batches = batchNames(tests);
		expect(batches.length).toBeGreaterThan(1);
		expect(batches.flat()).toEqual(tests);
		for (const batch of batches)
			expect(batch.reduce((sum, name) => sum + name.length + 3, 0)).toBeLessThanOrEqual(MAX_BATCH_CHARS);
		expect(batchNames([])).toEqual([]);
	});

	it("reads test executables from cargo's JSON and the test names from libtest's terse list", () => {
		const artifact = (name: string, manifest: string, executable: string | null, test = true) =>
			JSON.stringify({
				reason: "compiler-artifact",
				profile: { test },
				target: { name },
				manifest_path: manifest,
				executable,
			});
		const stdout = [
			artifact("serde", "/r/serde/Cargo.toml", null, false),
			artifact("momo_core", "/w/crates/core/Cargo.toml", "/w/target/debug/deps/momo_core-1.exe"),
			artifact("momo_agent", "/w/crates/agent/Cargo.toml", "/w/target/debug/deps/momo_agent-2.exe"),
			artifact("momo_agent", "/w/crates/agent/Cargo.toml", "/w/target/debug/deps/momo_agent-2.exe"),
			JSON.stringify({ reason: "build-finished", success: true }),
			"",
		].join("\r\n");
		expect(discoverTestBinaries(stdout)).toEqual([
			{
				name: "momo_agent",
				manifestPath: "/w/crates/agent/Cargo.toml",
				executable: "/w/target/debug/deps/momo_agent-2.exe",
			},
			{
				name: "momo_core",
				manifestPath: "/w/crates/core/Cargo.toml",
				executable: "/w/target/debug/deps/momo_core-1.exe",
			},
		]);
		expect(parseTestList("b::tests::two: test\r\na::one: test\nsome_bench: benchmark\n")).toEqual([
			"a::one",
			"b::tests::two",
		]);
	});

	it("fails the shard when a workspace lib crate built no unit-test binary", () => {
		const metadata = JSON.stringify({
			workspace_members: ["agent", "core", "cli", "nolibtest"],
			packages: [
				{ id: "agent", manifest_path: "/w/crates/agent/Cargo.toml", targets: [{ kind: ["lib"] }] },
				{ id: "core", manifest_path: "/w/crates/core/Cargo.toml", targets: [{ kind: ["lib"] }, { kind: ["bin"] }] },
				{ id: "cli", manifest_path: "/w/crates/cli/Cargo.toml", targets: [{ kind: ["bin"] }] },
				{ id: "nolibtest", manifest_path: "/w/crates/x/Cargo.toml", targets: [{ kind: ["lib"], test: false }] },
				{ id: "dep", manifest_path: "/r/dep/Cargo.toml", targets: [{ kind: ["lib"] }] },
			],
		});
		const libs = workspaceLibManifests(metadata);
		expect(libs).toEqual(["/w/crates/agent/Cargo.toml", "/w/crates/core/Cargo.toml"]);
		const core = { name: "momo_core", manifestPath: "/w/crates/core/Cargo.toml", executable: "core" };
		expect(missingLibBinaries(libs, [core])).toEqual(["/w/crates/agent/Cargo.toml"]);
		expect(missingLibBinaries(libs, [core, { ...core, manifestPath: "/w/crates/agent/Cargo.toml" }])).toEqual([]);
	});

	it("runs every pooled task once with at most the given concurrency", async () => {
		let running = 0;
		let peak = 0;
		const results = await runPool(
			Array.from({ length: 7 }, (_, i) => async () => {
				running++;
				peak = Math.max(peak, running);
				await new Promise(resolve => setTimeout(resolve, 5));
				running--;
				return i;
			}),
			2,
		);
		expect(results).toEqual([0, 1, 2, 3, 4, 5, 6]);
		expect(peak).toBe(2);
	});

	it("covers every workspace crate with a lib: no member opts its lib out of unit tests", () => {
		const nativeRoot = path.join(PACKAGE_ROOT, "native", "momo");
		const workspace = fs.readFileSync(path.join(nativeRoot, "Cargo.toml"), "utf8");
		expect(workspace).toMatch(/^members = \["crates\/\*"\]$/m);
		const excluded = new Set(
			[...(/^exclude = \[(.*)\]$/m.exec(workspace)?.[1] ?? "").matchAll(/"crates\/([^"]+)"/g)].map(m => m[1]),
		);
		const libCrates = fs
			.readdirSync(path.join(nativeRoot, "crates"))
			.filter(name => !excluded.has(name) && fs.existsSync(path.join(nativeRoot, "crates", name, "src", "lib.rs")));
		expect(libCrates.length).toBeGreaterThanOrEqual(9);
		for (const name of libCrates) {
			const manifest = fs.readFileSync(path.join(nativeRoot, "crates", name, "Cargo.toml"), "utf8");
			const libSection = /^\[lib\]\s*\n([\s\S]*?)(?=^\[|(?![\s\S]))/m.exec(manifest)?.[1] ?? "";
			expect(libSection, `${name} must keep its lib unit tests in the native unit leg`).not.toMatch(
				/^\s*test\s*=\s*false/m,
			);
		}
	});
});
