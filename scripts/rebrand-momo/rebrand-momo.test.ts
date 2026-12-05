import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import { applyRebrand, assertSafeRepoTarget, formatHumanReport, planRebrand } from "./apply";
import {
	BLUEPRINT_STEPS,
	CONTENT_RULES,
	EXTERNAL_OMP_ADAPTER_PATHS,
	PATH_DELETIONS,
	PATH_RENAMES,
	POST_DELETION_TRANSFORMS,
	PROTECTED_LITERALS,
} from "./manifest";
import { formatVerifyReport, verifyRebrand } from "./verify";

const tempRoots: string[] = [];

const legacyGuiNamespace = "OMP_GUI";

function makeTempDir(prefix: string): string {
	const dir = fs.mkdtempSync(path.join(os.tmpdir(), prefix));
	tempRoots.push(dir);
	return dir;
}

function writeFixtureFiles(root: string, files: Record<string, string | Buffer>): void {
	for (const [rel, content] of Object.entries(files)) {
		const full = path.join(root, rel);
		fs.mkdirSync(path.dirname(full), { recursive: true });
		if (Buffer.isBuffer(content)) {
			fs.writeFileSync(full, content);
		} else {
			fs.writeFileSync(full, content, "utf8");
		}
	}
}

function snapshotTree(root: string): Record<string, string> {
	const out: Record<string, string> = {};
	const walk = (dir: string): void => {
		for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
			const full = path.join(dir, entry.name);
			if (entry.isDirectory()) {
				walk(full);
			} else {
				const rel = path.relative(root, full).replaceAll("\\", "/");
				out[rel] = fs.readFileSync(full).toString("base64");
			}
		}
	};
	walk(root);
	return out;
}

/** Realistic miniature OMPdesk repository covering Steps 1-12 + external omp adapters + KEEP anchors. */
function buildRealisticFixture(): string {
	const root = makeTempDir("rebrand-momo-fixture-");
	const pngStub = Buffer.from([
		0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x6f, 0x6d, 0x70, 0x64, 0x65, 0x73, 0x6b,
	]);

	writeFixtureFiles(root, {
		// Step 1: structured resets & legacy/omp-compat deletions
		"package.json": JSON.stringify(
			{
				name: "ompdesk",
				version: "0.155.0",
				author: "SeuPut (https://github.com/SeuPut0705)",
				description: "ompdesk: an unofficial desktop app for the omp coding agent",
				repository: "github:seuput-inc/ompdesk",
			},
			null,
			2,
		),
		".github/release-keep.json": JSON.stringify({ latest: 3, keep: { "v0.131.0": "old electron" } }, null, 2),
		".ai-memory.toml": 'workspace = "default"\nproject = "seuput0705-ompdesk"\n',
		"CHANGELOG.md": "# Changelog\n\n## v0.154.0\n- OMPdesk release notes\n",

		// Legacy migration files (MUST be deleted)
		"native/ompdesk/crates/tauri-shell/src/legacy_user_data.rs":
			'let legacy = user_data.with_file_name("seucode");\n',
		"src/main/legacy-user-data.test.ts": 'expect(legacy).toContain("seucode");\n',
		"native/ompdesk/crates/shell/last-electron.json": '{"tag":"v0.131.0"}\n',
		"scripts/shell-move/webkit-store-mac.sh": "#!/usr/bin/env bash\necho v0.132.0\n",
		".github/workflows/shell-batch-checks.yml": "name: shell-batch-checks\n",

		// Retired omp-compat files (MUST be deleted)
		".github/workflows/omp-latest.yml": "name: omp-latest\n# writes omp-compat\n",
		"scripts/omp-bump/compat.ts": 'export const BRANCH = "omp-compat";\n',
		"src/shared/omp-compat.ts": 'export const OMP_COMPAT_FILE = "omp-compat.json";\n',
		"native/ompdesk/crates/core/src/tools/omp/compat.rs":
			'pub const URL: &str = "https://raw.githubusercontent.com/seuput-inc/ompdesk/omp-compat/omp-compat.json";\n',
		"native/ompdesk/crates/core/src/setup/compat.rs": 'pub const FILE: &str = "omp-compat.json";\n',

		// Old crate notices (MUST be deleted)
		"LICENSES/ompdesk-native-dependencies.txt": "OMPdesk native deps\n",
		"LICENSES/ompdesk-tauri-dependencies.txt": "OMPdesk tauri deps\n",

		// Step 2: Rust workspace, crates, binaries, vendored ai-memory hooks
		"native/ompdesk/Cargo.toml": '[workspace]\nmembers = ["crates/core", "crates/cli"]\n',
		"native/ompdesk/crates/core/Cargo.toml": '[package]\nname = "ompdesk-core"\n',
		"native/ompdesk/crates/core/src/lib.rs": "pub use ompdesk_checks::run;\n",
		"native/ompdesk/crates/shell/src/launcher.rs":
			'pub const REPO: &str = "SeuPut0705/ompdesk";\npub const ASSET: &str = "ompdesk-mac-arm64.dmg";\n',
		"native/ompdesk/crates/shell/src/conn.rs":
			'let args = ["OMPDesk.exe", "omp://open?x=1"];\nlet header = "X-Ompdesk-Import";\n',
		"native/ompdesk/crates/shell/src/startup.rs":
			'const KEYCHAIN: &str = "ompdesk Safe Storage";\nconst SCHEME: &str = "omp://";\nconst ORIGIN: &str = "app://ompdesk/";\n',
		"native/memory/ompdesk.json": '{"product":"OMPdesk"}\n',
		"native/memory/crates/ai-memory-hooks/src/payload.rs":
			'const TAG: &str = "<ompdesk-agent-message>";\nconst END: &str = "</ompdesk-agent-message>";\n',
		"native/memory/crates/ai-memory-store/src/v85_backup.rs": 'let backup = std::env::var("OMPDESK_BACKUP_PATH");\n',

		// Step 3: Identity, paths, schemes, env vars, packaging
		"src/shared/product-repo.ts": 'export const PRODUCT_REPO = "seuput-inc/ompdesk";\n',
		"scripts/mac-bundle-info.cjs": [
			'const APP_ID = "com.seuput.ompdesk";',
			'const PRODUCT = "OMPdesk";',
			'const SHELL = "ompdesk-shell";',
			'const info = { CFBundleURLTypes: [{ CFBundleURLName: APP_ID, CFBundleURLSchemes: ["omp"] }] };',
		].join("\n"),
		"electron-builder.win.yml": [
			"appId: com.seuput.ompdesk",
			"productName: OMPdesk",
			"electronDist: resources/ompdesk-tauri/win32-x64",
			"protocols:",
			"  - name: omp",
			"    schemes:",
			"      - omp",
			"# Installs into %LOCALAPPDATA%\\Programs\\ompdesk and %APPDATA%\\ompdesk and $APPDATA\\ompdesk",
		].join("\n"),
		"src/main/packaging-config.test.ts": [
			'expect(win.protocols?.flatMap(p => p.schemes ?? [])).toContain("omp");',
			'expect(urlTypes.flatMap(t => t.CFBundleURLSchemes)).toContain("omp");',
		].join("\n"),
		"src/renderer/web/sw-core.ts": [
			'const CACHE_PREFIX = "omp-shell-";',
			'const RUNTIME_PREFIX = "omp-assets-";',
			'const DB_NAME = "ompdesk-device";',
			'const PROTO = "ompdesk.v1";',
			'const COOKIE = "__Host-ompdesk";',
		].join("\n"),
		"src/renderer/lib/media.ts": 'const URL = "omp-media://blob/123";\n',
		".ompdesk/worktree-setup": "#!/usr/bin/env bash\n# .ompdesk/worktree-setup\n",

		// Step 4: Agent tools, bridge role files, builtin skills
		"resources/gui-bridge/ompdesk-role-contracts.ts": `export const ENV = "${legacyGuiNamespace}_OMPDESK_ROLES";\nexport const OTHER = "OMPDESK_ROLES_FILE";\n`,
		"resources/gui-bridge/ompdesk-roles.ts":
			'import { ENV } from "./ompdesk-role-contracts";\nexport const TOOL = "ompdesk_session_open";\nexport const KEY = "ompdesk.auto-title";\n',
		"src/main/bridge-ompdesk-roles-stock.test.ts": `import { ENV } from "../../resources/gui-bridge/ompdesk-role-contracts";\nexpect(ENV).toBe("${legacyGuiNamespace}_OMPDESK_ROLES");\n`,
		"src/main/ompdesk-check.test.ts": 'const dir = ".ompdesk";\nconst mcp = "ompdesk-memory-recall";\n',
		"resources/momo-builtin/skills/ompdesk/SKILL.md":
			"---\nname: ompdesk\n---\nUse `ompdesk_session_open` and `<ompdesk-mail>` inside OMPdesk.\n",
		"resources/momo-builtin/skills/ompdesk-mobile-emulator/SKILL.md":
			"---\nname: ompdesk-mobile-emulator\n---\nMobile emulator for OMPdesk.\n",
		"resources/momo-builtin/formal/skills/ompdesk-formal-verify/assets/toolchain.json": JSON.stringify(
			{
				repo: "seuput-inc/ompdesk-formal-tools",
				cache: "~/.cache/ompdesk/formal",
				env: "OMPDESK_FORMAL_CACHE",
			},
			null,
			2,
		),

		// Step 7: UI themes & locales
		"src/shared/theme-names.ts": 'export const THEME_SETS = [{ id: "ompdesk", light: "light", dark: "dark" }];\n',
		"src/renderer/locales/en.ts":
			'export const en = { title: "OMPdesk", light: "OMPdesk Light", key: "themePicker.set.ompdesk" };\n',
		"src/renderer/locales/ko.ts": 'export const ko = { title: "OMPdesk가 준비됐어요", light: "OMPdesk Light" };\n',

		// External stock `omp` adapters & KEEP anchors (MUST remain intact!)
		"src/main/omp-runtime.ts": [
			"// Runs stock omp for OMPdesk.",
			'export const PKG = "@oh-my-pi/pi-coding-agent";',
			'export const CLI = "omp --mode rpc-ui";',
			'export const USER_DIR = "~/.omp/";',
			`export const HEADLESS = process.env.${legacyGuiNamespace}_HEADLESS;`,
			"// See omp://rpc.md and omp://sdk.md#idle-maintenance",
		].join("\n"),
		"src/shared/omp-api.ts": "export const GLOBAL_KEY = 'window.omp';\n",
		"resources/gui-bridge/omp/sdk.ts": 'export * from "@oh-my-pi/pi-coding-agent/sdk";\n',
		"LICENSES/MIT-momobot.txt": "MIT License\nCopyright (c) 2026 CopilotKit\n",
		"src/renderer/components/common/BotFace.tsx":
			"// Adapted from momobot (MIT, CopilotKit) for OMPdesk.\nexport const author = '@SeuPut0705';\n",
		"e2e/fixtures/work-verdict-corpus.json": '{"transcript":"historical ompdesk session log"}\n',

		// Binary file containing ASCII "ompdesk" bytes (MUST be skipped cleanly)
		"resources/brand/app-icon.png": pngStub,
	});

	return root;
}

afterEach(() => {
	while (tempRoots.length > 0) {
		const dir = tempRoots.pop()!;
		fs.rmSync(dir, { recursive: true, force: true });
	}
});

describe("rebrand-momo manifest", () => {
	it("covers all 12 blueprint steps with unique IDs and valid rules", () => {
		expect(BLUEPRINT_STEPS.map(s => s.step)).toEqual([1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12]);

		const ruleIds = CONTENT_RULES.map(r => r.id);
		expect(new Set(ruleIds).size).toBe(ruleIds.length);

		const literalIds = PROTECTED_LITERALS.map(l => l.id);
		expect(new Set(literalIds).size).toBe(literalIds.length);

		const deletionPaths = PATH_DELETIONS.map(d => d.path);
		expect(new Set(deletionPaths).size).toBe(deletionPaths.length);

		const renameSources = PATH_RENAMES.map(r => r.from);
		expect(new Set(renameSources).size).toBe(renameSources.length);

		const transformIds = POST_DELETION_TRANSFORMS.map(t => t.id);
		expect(new Set(transformIds).size).toBe(transformIds.length);

		expect(EXTERNAL_OMP_ADAPTER_PATHS).toContain("src/main/omp-runtime.ts");
		expect(EXTERNAL_OMP_ADAPTER_PATHS).toContain("src/shared/agent-backends.ts");
		expect(EXTERNAL_OMP_ADAPTER_PATHS).toContain("native/momo/crates/core/src/agent/omp_adapter.rs");
		expect(EXTERNAL_OMP_ADAPTER_PATHS).toContain("native/momo/crates/core/src/agent/omp_contract.rs");
		expect(EXTERNAL_OMP_ADAPTER_PATHS).toContain("resources/gui-bridge/omp/");
		expect(EXTERNAL_OMP_ADAPTER_PATHS).not.toContain("resources/momo-builtin/");
		expect(PATH_DELETIONS.some(d => d.category === "omp-compat")).toBe(true);
		expect(PATH_DELETIONS.some(d => d.category === "legacy-migration")).toBe(true);
	});
});

describe("rebrand-momo apply & verify", () => {
	it("dry-run produces accurate summary without modifying a single byte on disk", () => {
		const root = buildRealisticFixture();
		const before = snapshotTree(root);

		const report = planRebrand(root);
		const after = snapshotTree(root);

		expect(report.mode).toBe("dry-run");
		expect(after).toEqual(before);

		expect(report.summary.deletionEntries).toBe(12);
		expect(report.summary.moveEntries).toBe(10);
		expect(report.summary.structuredResets).toBe(4);
		expect(report.summary.binaryFilesSkipped).toBe(1);
		expect(report.summary.skippedContentPaths).toBe(2); // MIT-momobot.txt + work-verdict-corpus.json
		expect(report.summary.externalOmpAdapterFiles).toBe(3);
		expect(report.summary.protectedLiteralPreservations).toBeGreaterThanOrEqual(6);
		expect(report.summary.filesToEdit).toBeGreaterThan(15);

		const human = formatHumanReport(report);
		expect(human).toContain("Momo Rebrand Report (DRY-RUN)");
		expect(human).toContain("Summary JSON:");
	});

	it("apply executes full rebrand cleanly, preserves external omp adapters & KEEP anchors, and passes verify", () => {
		const root = buildRealisticFixture();
		const iconBefore = fs.readFileSync(path.join(root, "resources/brand/app-icon.png"));

		const report = applyRebrand(root);
		expect(report.mode).toBe("apply");

		// Legacy & omp-compat files deleted
		expect(fs.existsSync(path.join(root, "native/momo/crates/tauri-shell/src/legacy_user_data.rs"))).toBe(false);
		expect(fs.existsSync(path.join(root, "src/main/legacy-user-data.test.ts"))).toBe(false);
		expect(fs.existsSync(path.join(root, ".github/workflows/omp-latest.yml"))).toBe(false);
		expect(fs.existsSync(path.join(root, "src/shared/omp-compat.ts"))).toBe(false);
		expect(fs.existsSync(path.join(root, "native/momo/crates/core/src/tools/omp/compat.rs"))).toBe(false);
		expect(fs.existsSync(path.join(root, "LICENSES/ompdesk-native-dependencies.txt"))).toBe(false);

		// Directories and files renamed
		expect(fs.existsSync(path.join(root, "native/ompdesk"))).toBe(false);
		expect(fs.existsSync(path.join(root, "native/momo/Cargo.toml"))).toBe(true);
		expect(fs.existsSync(path.join(root, "native/memory/momo.json"))).toBe(true);
		expect(fs.existsSync(path.join(root, ".momo/worktree-setup"))).toBe(true);
		expect(fs.existsSync(path.join(root, "resources/gui-bridge/momo-role-contracts.ts"))).toBe(true);
		expect(fs.existsSync(path.join(root, "resources/gui-bridge/momo-roles.ts"))).toBe(true);
		expect(fs.existsSync(path.join(root, "src/main/bridge-momo-roles-stock.test.ts"))).toBe(true);
		expect(fs.existsSync(path.join(root, "src/main/momo-check.test.ts"))).toBe(true);
		expect(fs.existsSync(path.join(root, "resources/momo-builtin/skills/momo/SKILL.md"))).toBe(true);
		expect(fs.existsSync(path.join(root, "resources/momo-builtin/skills/momo-mobile-emulator/SKILL.md"))).toBe(true);
		expect(
			fs.existsSync(
				path.join(root, "resources/momo-builtin/formal/skills/momo-formal-verify/assets/toolchain.json"),
			),
		).toBe(true);

		// Structured resets applied
		const pkg = JSON.parse(fs.readFileSync(path.join(root, "package.json"), "utf8"));
		expect(pkg.name).toBe("momo");
		expect(pkg.version).toBe("0.1.0");
		expect(pkg.repository).toBe("github:seuput-inc/momo");
		expect(pkg.author).toBe("SeuPut (https://github.com/SeuPut0705)");

		expect(JSON.parse(fs.readFileSync(path.join(root, ".github/release-keep.json"), "utf8"))).toEqual({
			latest: 3,
			keep: {},
		});
		expect(fs.readFileSync(path.join(root, ".ai-memory.toml"), "utf8")).toContain('project = "momo"');
		expect(fs.readFileSync(path.join(root, "CHANGELOG.md"), "utf8")).toContain("## v0.1.0");

		// Content rewrites verified
		const launcher = fs.readFileSync(path.join(root, "native/momo/crates/shell/src/launcher.rs"), "utf8");
		expect(launcher).toContain('REPO: &str = "seuput-inc/momo"');
		expect(launcher).toContain('"momo-mac-arm64.dmg"');

		const conn = fs.readFileSync(path.join(root, "native/momo/crates/shell/src/conn.rs"), "utf8");
		expect(conn).toContain('"Momo.exe"');
		expect(conn).toContain('"momo://open?x=1"');
		expect(conn).toContain('"X-Momo-Import"');

		const macBundle = fs.readFileSync(path.join(root, "scripts/mac-bundle-info.cjs"), "utf8");
		expect(macBundle).toContain('CFBundleURLSchemes: ["momo"]');
		expect(macBundle).toContain("com.seuput.momo");

		const winBuilder = fs.readFileSync(path.join(root, "electron-builder.win.yml"), "utf8");
		expect(winBuilder).toContain("- name: momo\n    schemes:\n      - momo");
		expect(winBuilder).toContain("%LOCALAPPDATA%\\Programs\\momo");
		expect(winBuilder).toContain("%APPDATA%\\momo");
		expect(winBuilder).toContain("$APPDATA\\momo");

		const swCore = fs.readFileSync(path.join(root, "src/renderer/web/sw-core.ts"), "utf8");
		expect(swCore).toContain('"momo-shell-"');
		expect(swCore).toContain('"momo-assets-"');
		expect(swCore).toContain('"momo-device"');
		expect(swCore).toContain('"momo.v1"');
		expect(swCore).toContain('"__Host-momo"');

		const memoryPayload = fs.readFileSync(
			path.join(root, "native/memory/crates/ai-memory-hooks/src/payload.rs"),
			"utf8",
		);
		expect(memoryPayload).toContain("<momo-agent-message>");
		expect(memoryPayload).toContain("</momo-agent-message>");

		const memoryBackup = fs.readFileSync(
			path.join(root, "native/memory/crates/ai-memory-store/src/v85_backup.rs"),
			"utf8",
		);
		expect(memoryBackup).toContain("MOMO_BACKUP_PATH");

		const roles = fs.readFileSync(path.join(root, "resources/gui-bridge/momo-roles.ts"), "utf8");
		expect(roles).toContain('from "./momo-role-contracts"');
		expect(roles).toContain('"momo_session_open"');
		expect(roles).toContain('"momo.auto-title"');

		const contracts = fs.readFileSync(path.join(root, "resources/gui-bridge/momo-role-contracts.ts"), "utf8");
		expect(contracts).toContain('"MOMO_MOMO_ROLES"');
		expect(contracts).toContain('"MOMO_ROLES_FILE"');

		// External stock `omp` adapters & KEEP anchors preserved verbatim!
		const ompRuntime = fs.readFileSync(path.join(root, "src/main/omp-runtime.ts"), "utf8");
		expect(ompRuntime).toContain("// Runs stock omp for Momo.");
		expect(ompRuntime).toContain('"@oh-my-pi/pi-coding-agent"');
		expect(ompRuntime).toContain('"omp --mode rpc-ui"');
		expect(ompRuntime).toContain('"~/.omp/"');
		expect(ompRuntime).toContain("MOMO_HEADLESS");
		expect(ompRuntime).toContain("omp://rpc.md");
		expect(ompRuntime).toContain("omp://sdk.md#idle-maintenance");

		expect(fs.readFileSync(path.join(root, "src/shared/omp-api.ts"), "utf8")).toContain("window.omp");
		expect(fs.readFileSync(path.join(root, "resources/gui-bridge/omp/sdk.ts"), "utf8")).toContain(
			"@oh-my-pi/pi-coding-agent/sdk",
		);

		const toolchain = JSON.parse(
			fs.readFileSync(
				path.join(root, "resources/momo-builtin/formal/skills/momo-formal-verify/assets/toolchain.json"),
				"utf8",
			),
		);
		expect(toolchain.repo).toBe("seuput-inc/ompdesk-formal-tools");
		expect(toolchain.cache).toBe("~/.cache/momo/formal");
		expect(toolchain.env).toBe("MOMO_FORMAL_CACHE");

		const botFace = fs.readFileSync(path.join(root, "src/renderer/components/common/BotFace.tsx"), "utf8");
		expect(botFace).toContain("momobot (MIT, CopilotKit) for Momo.");
		expect(botFace).toContain("@SeuPut0705");
		expect(fs.readFileSync(path.join(root, "LICENSES/MIT-momobot.txt"), "utf8")).toContain("CopilotKit");
		expect(fs.readFileSync(path.join(root, "e2e/fixtures/work-verdict-corpus.json"), "utf8")).toContain(
			"historical ompdesk session log",
		);

		// Binary file preserved byte-for-byte
		expect(fs.readFileSync(path.join(root, "resources/brand/app-icon.png"))).toEqual(iconBefore);

		// Post-cutover audit passes with ZERO findings!
		const audit = verifyRebrand({ root });
		expect(audit.findings).toEqual([]);
		expect(audit.ok).toBe(true);
		expect(formatVerifyReport(audit)).toContain("PASS");
	});

	it("is strictly idempotent on a second --apply pass", () => {
		const root = buildRealisticFixture();
		applyRebrand(root);
		const afterFirst = snapshotTree(root);

		const secondReport = applyRebrand(root);
		const afterSecond = snapshotTree(root);

		expect(secondReport.summary.deletionEntries).toBe(0);
		expect(secondReport.summary.moveEntries).toBe(0);
		expect(secondReport.summary.structuredResets).toBe(0);
		expect(secondReport.summary.filesToEdit).toBe(0);
		expect(secondReport.summary.totalReplacements).toBe(0);
		expect(afterSecond).toEqual(afterFirst);
	});

	it("verify.ts catches every category of intentional leak and damaged KEEP anchor", () => {
		const root = buildRealisticFixture();
		applyRebrand(root);

		// Inject one leak per category
		writeFixtureFiles(root, {
			"src/main/leak-brand.ts": 'export const name = "OMPdesk";\nexport const id = "ompdesk";\n',
			"src/main/leak-repo.ts":
				'export const repo = "seuput-inc/ompdesk";\nexport const old = "SeuPut0705/ompdesk";\n',
			"src/main/leak-bundle.ts": 'export const appId = "com.seuput.ompdesk";\n',
			"src/main/leak-seucode.ts": 'export const legacy = "seucode";\n',
			"src/main/leak-compat.ts":
				'export const compat = "https://raw.githubusercontent.com/seuput-inc/momo/omp-compat/omp-compat.json";\n',
			"src/main/leak-env.ts": `export const env = "${legacyGuiNamespace}_OMPDESK_ROLES";\n`,
			"src/main/leak-scheme.ts":
				'export const a = "omp-media://x";\nexport const b = "omp://new";\nexport const c = "app://ompdesk/";\n',
			"src/main/ompdesk-stray-file.ts": "export const ok = true;\n",
			"src/shared/omp-compat.ts": "export const retired = true;\n",
			"LICENSES/MIT-momobot.txt": "MIT License\nCopyright (c) 2026 Stripped\n",
			"resources/momo-builtin/formal/skills/momo-formal-verify/assets/toolchain.json":
				'{"repo":"seuput-inc/momo-formal-tools"}\n',
			"src/main/omp-runtime.ts":
				'export const broken = "@oh-my-momo/pi-coding-agent";\nexport const bad = "window.momo";\n',
		});

		const audit = verifyRebrand({ root });
		expect(audit.ok).toBe(false);

		const categories = new Set(audit.findings.map(f => f.category));
		expect(categories.has("stray-ompdesk")).toBe(true);
		expect(categories.has("stray-old-repo")).toBe(true);
		expect(categories.has("stray-bundle-id")).toBe(true);
		expect(categories.has("stray-seucode")).toBe(true);
		expect(categories.has("stray-omp-compat")).toBe(true);
		expect(categories.has("stray-env-var")).toBe(true);
		expect(categories.has("stray-scheme-or-protocol")).toBe(true);
		expect(categories.has("forbidden-path")).toBe(true);
		expect(categories.has("retired-path")).toBe(true);
		expect(categories.has("damaged-keep-anchor")).toBe(true);
	});

	it("CLI entrypoints return JSON output and expected exit codes", () => {
		const root = buildRealisticFixture();
		const applyScript = path.resolve(__dirname, "apply.ts");
		const verifyScript = path.resolve(__dirname, "verify.ts");

		// 1. CLI dry-run returns exit 0 and valid JSON
		const dryOut = execFileSync("bun", [applyScript, "--dry-run", "--root", root, "--json"], {
			encoding: "utf8",
		});
		const dryJson = JSON.parse(dryOut);
		expect(dryJson.mode).toBe("dry-run");
		expect(dryJson.summary.moveEntries).toBe(10);

		// 2. CLI verify before apply returns exit code 1 with findings JSON
		let failedStatus = 0;
		let failStdout = "";
		try {
			execFileSync("bun", [verifyScript, "--root", root, "--json"], { encoding: "utf8" });
		} catch (err) {
			const e = err as { status?: number; stdout?: string };
			failedStatus = e.status ?? -1;
			failStdout = e.stdout ?? "";
		}
		expect(failedStatus).toBe(1);
		const preAudit = JSON.parse(failStdout);
		expect(preAudit.ok).toBe(false);
		expect(preAudit.summary.totalFindings).toBeGreaterThan(0);

		// 3. CLI apply then verify returns exit code 0
		execFileSync("bun", [applyScript, "--apply", "--root", root, "--json"], { encoding: "utf8" });
		const postOut = execFileSync("bun", [verifyScript, "--root", root, "--json"], { encoding: "utf8" });
		const postAudit = JSON.parse(postOut);
		expect(postAudit.ok).toBe(true);
		expect(postAudit.summary.totalFindings).toBe(0);
	});

	it("[P0-5] removes dangling Rust/TS callers and retired fixtures cleanly and idempotently on --apply", () => {
		const root = buildRealisticFixture();
		writeFixtureFiles(root, {
			"native/ompdesk/crates/core/src/setup/mod.rs": [
				"pub(crate) mod archives;",
				"pub(crate) mod compat;",
				"pub(crate) mod runtime;",
				"pub fn register(registry: &mut Registry) {",
				"    compat::register(registry);",
				"    launcher::register(registry);",
				"}",
				"",
			].join("\n"),
			"native/ompdesk/crates/core/src/tools/omp/mod.rs": [
				"mod compat;",
				"mod hold;",
				"use compat::{Entry, Fetched, follow_target, is_newer, major_of};",
				"pub trait Deps {",
				"    /// One read of the verified list's address.",
				"    fn fetch_compat(&self, tools: &Rc<Tools>) -> LocalFuture<Fetched>;",
				"}",
				"impl Deps for Real {",
				"    fn fetch_compat(&self, tools: &Rc<Tools>) -> LocalFuture<Fetched> {",
				"        let tools = Rc::clone(tools);",
				"        Box::pin(async move { compat::fetch(&tools).await })",
				"    }",
				"",
				"}",
				"pub struct Part {",
				"    compat: compat::Source,",
				"}",
				"impl Default for Part {",
				"    fn default() -> Part {",
				"        Part {",
				"            compat: compat::Source::default(),",
				"        }",
				"    }",
				"}",
				"",
			].join("\n"),
			"native/ompdesk/crates/core/src/tools/omp/tests.rs": [
				"//! `omp-compat-source.test.ts`, `omp-hold-notice.test.ts`; `src/shared/omp-compat.test.ts`'s rules through the shared",
				"//! vectors).",
				"use super::compat::{self, Fetched};",
				"struct Set {",
				"    latest: String,",
				"}",
				"struct World {",
				"    compat_gate: RefCell<Option<oneshot::Receiver<()>>>,",
				"    compat_replies: RefCell<Option<VecDeque<Fetched>>>,",
				"    compat_reads: Cell<u32>,",
				"}",
				"",
				"// ---- OmpCompatSource (omp-compat-source.test.ts) ----",
				'const VECTORS: &str = include_str!("../../../../../../../src/shared/omp-compat-vectors.json");',
				"",
			].join("\n"),
			"native/ompdesk/crates/tauri-shell/src/main.rs": [
				"mod launch_protection;",
				"mod legacy_user_data;",
				"fn run() {",
				"    let (user_data, migrate_legacy) = match startup::user_data_override(",
				"        &args,",
				"        std::env::var_os(startup::USER_DATA_ENV).as_deref(),",
				"    ) {",
				"        Some(path) => (path, false),",
				"        None => (",
				"            startup::default_user_data(&app_data),",
				"            app_data.is_absolute(),",
				"        ),",
				"    };",
				"    let migration = if migrate_legacy {",
				"        legacy_user_data::migrate(&user_data)",
				"    } else {",
				"        None",
				"    };",
				"    open_start_log()?;",
				"    if let Some(message) = &migration {",
				'        log::log("user-data-migration", json!({ "message": message }));',
				"    }",
				"    if let Some(message) = migration {",
				'        facts["legacyUserDataMigration"] = Value::String(message);',
				"    }",
				"}",
				"",
			].join("\n"),
			"native/ompdesk/crates/shell/build/last_electron.rs":
				'pub fn emit(file: &str) { panic!("{file}"); println!("cargo:rustc-env=OMPDESK_LAST_ELECTRON_TAG="); }\n',
			"scripts/shell-move/constants.ts": [
				'import { UUID } from "builder-util-runtime";',
				'import lastElectron from "../../native/ompdesk/crates/shell/last-electron.json";',
				"/** Keep both historical update contracts and the pinned final Electron release. */",
				"export const RELEASED_TAG = process.env.OMP_MOVE_RELEASED_TAG ?? lastElectron.tag;",
				'if (!["v0.127.0", "v0.128.0", lastElectron.tag].includes(RELEASED_TAG))',
				`\tthrow new Error(\`Unsupported released Electron baseline: \${RELEASED_TAG}\`);`,
				"",
			].join("\n"),
			"scripts/omp-bump/latest.ts": [
				'import { OMP_COMPAT_BRANCH, OMP_COMPAT_FILE, type OmpCompatList, parseOmpCompat } from "../../src/shared/omp-compat";',
				'import { gitIn, readCompat } from "./compat";',
				'import { DAILY_CRON, planTargets } from "./compat-run";',
				'export const ok = "latest";',
				"",
			].join("\n"),
			"src/main/update-compatibility.test.ts":
				'import { releaseUpdateProvider } from "./update-release.fixtures/v0.131.0/update-provider";\n',
			"scripts/omp-bump/workflow.test.ts": 'import { DAILY_CRON } from "./compat-run";\n',
			"docs/design/follow-omp.md": "# Follow omp via omp-compat\n",
		});

		const first = applyRebrand(root);
		expect(first.summary.postDeletionTransforms).toBeGreaterThanOrEqual(7);

		// Retired test/doc files deleted
		expect(fs.existsSync(path.join(root, "src/main/update-compatibility.test.ts"))).toBe(false);
		expect(fs.existsSync(path.join(root, "scripts/omp-bump/workflow.test.ts"))).toBe(false);
		expect(fs.existsSync(path.join(root, "docs/design/follow-omp.md"))).toBe(false);

		// Zero dangling mod/use/import statements in Rust & TS callers
		const setupMod = fs.readFileSync(path.join(root, "native/momo/crates/core/src/setup/mod.rs"), "utf8");
		expect(setupMod).not.toContain("mod compat");
		expect(setupMod).not.toContain("compat::register");

		const ompMod = fs.readFileSync(path.join(root, "native/momo/crates/core/src/tools/omp/mod.rs"), "utf8");
		expect(ompMod).not.toContain("mod compat");
		expect(ompMod).not.toContain("use compat::");
		expect(ompMod).not.toContain("fetch_compat");
		expect(ompMod).toContain("fn is_exact(");
		expect(ompMod).toContain("fn is_newer(");
		expect(ompMod).toContain("fn pinned_target(");

		const ompTests = fs.readFileSync(path.join(root, "native/momo/crates/core/src/tools/omp/tests.rs"), "utf8");
		expect(ompTests).not.toContain("super::compat");
		expect(ompTests).not.toContain("omp-compat");

		const tauriMain = fs.readFileSync(path.join(root, "native/momo/crates/tauri-shell/src/main.rs"), "utf8");
		expect(tauriMain).not.toContain("legacy_user_data");
		expect(tauriMain).toContain("open_start_log()?;");

		const lastElectronRs = fs.readFileSync(
			path.join(root, "native/momo/crates/shell/build/last_electron.rs"),
			"utf8",
		);
		expect(lastElectronRs).toContain("cargo:rustc-env=MOMO_LAST_ELECTRON_TAG=");
		expect(lastElectronRs).not.toContain("panic!");

		const shellMoveConstants = fs.readFileSync(path.join(root, "scripts/shell-move/constants.ts"), "utf8");
		expect(shellMoveConstants).not.toContain("last-electron.json");
		expect(shellMoveConstants).toContain('DEFAULT_RELEASED_TAG = "v0.1.0"');

		const ompBumpLatest = fs.readFileSync(path.join(root, "scripts/omp-bump/latest.ts"), "utf8");
		expect(ompBumpLatest).not.toContain("omp-compat");
		expect(ompBumpLatest).not.toContain("./compat");

		// Strictly idempotent on second apply + clean verify
		const second = applyRebrand(root);
		expect(second.summary.postDeletionTransforms).toBe(0);
		expect(second.summary.filesToEdit).toBe(0);

		const audit = verifyRebrand({ root });
		expect(audit.findings).toEqual([]);
		expect(audit.ok).toBe(true);
	});

	it("[P1-7] scans untracked non-ignored files in a git repo after --apply (before git add) and skips ignored files", () => {
		const root = buildRealisticFixture();
		writeFixtureFiles(root, {
			".gitignore": "target/\nnode_modules/\n",
		});

		execFileSync("git", ["init", "-q"], { cwd: root });
		execFileSync("git", ["config", "core.autocrlf", "false"], { cwd: root });
		execFileSync("git", ["config", "user.email", "test@example.com"], { cwd: root });
		execFileSync("git", ["config", "user.name", "Test"], { cwd: root });
		execFileSync("git", ["add", "-A"], { cwd: root });
		execFileSync("git", ["commit", "-q", "-m", "initial"], { cwd: root });

		// Apply WITHOUT running `git add` — moved native/momo/** files are completely untracked!
		applyRebrand(root);

		const cleanAudit = verifyRebrand({ root });
		expect(cleanAudit.discoveryMethod).toBe("git");
		expect(cleanAudit.ok).toBe(true);
		expect(cleanAudit.findings).toEqual([]);
		expect(cleanAudit.summary.filesScanned).toBeGreaterThan(20);

		// Inject untracked leak inside moved native/momo/ and at src/, plus a gitignored file.
		writeFixtureFiles(root, {
			"native/momo/crates/core/src/untracked_leak.rs": 'pub const BAD: &str = "ompdesk";\n',
			"src/main/untracked-leak.ts": 'export const leaked = "OMPdesk";\n',
			"target/ignored-ompdesk.txt": "ompdesk in gitignored target dir\n",
		});

		const leakAudit = verifyRebrand({ root });
		expect(leakAudit.discoveryMethod).toBe("git");
		expect(leakAudit.ok).toBe(false);

		const leakedFiles = new Set(leakAudit.findings.map(f => f.file));
		expect(leakedFiles.has("native/momo/crates/core/src/untracked_leak.rs")).toBe(true);
		expect(leakedFiles.has("src/main/untracked-leak.ts")).toBe(true);
		expect(leakedFiles.has("target/ignored-ompdesk.txt")).toBe(false);
	});

	it("[P1-8] atomically migrates omp-media & omp: registrations, hosts, and parsers while preserving external omp adapters", () => {
		const root = buildRealisticFixture();
		writeFixtureFiles(root, {
			"src/main/media-stream.ts": [
				'export const MEDIA_SCHEME = "omp-media";',
				`const URL_PREFIX = \`\${MEDIA_SCHEME}://stream/\`;`,
				"",
			].join("\n"),
			"native/ompdesk/crates/tauri-shell/src/preview/media.rs": [
				'const ORIGINAL: &str = "omp-media://stream/";',
				'const WINDOWS: &str = "http://omp-media.localhost/stream/";',
				'if uri.scheme_str() == Some("omp-media") && host.as_str() == "omp-media.localhost" {}',
				'builder.register_asynchronous_uri_scheme_protocol("omp-media", |_, _, _| {});',
				"",
			].join("\n"),
			"native/ompdesk/crates/tauri-shell/src/preview_protocol/tests.rs":
				'let tampered = mapped_media.replace("url=omp-media", "url=omp-mediB");\n',
			"src/renderer/web/deep-link.ts": [
				"export function parseOmpUrl(url: string) {",
				"	const parsed = new URL(url);",
				'	if (parsed.protocol !== "omp:") return null;',
				"	return parsed.hostname;",
				"}",
				"",
			].join("\n"),
			"scripts/after-pack.cjs": `if (!schemes.includes("omp")) throw new Error(\`\${file} registers no omp:// scheme\`);\n`,
			"scripts/tauri-native-smoke.ts": "<key>CFBundleURLSchemes</key><array><string>omp</string></array>\n",
			".github/workflows/release.yml":
				'plutil -extract CFBundleURLTypes.0.CFBundleURLSchemes.0 raw -o - "$APP/Contents/Info.plist" | grep -Fx omp\n',
			"scripts/shell-move/guard.ts": 'const CLASSES_OMP = "HKCU\\\\Software\\\\Classes\\\\omp";\n',
		});

		applyRebrand(root);

		const mediaStream = fs.readFileSync(path.join(root, "src/main/media-stream.ts"), "utf8");
		expect(mediaStream).toContain('export const MEDIA_SCHEME = "momo-media";');

		const previewMedia = fs.readFileSync(
			path.join(root, "native/momo/crates/tauri-shell/src/preview/media.rs"),
			"utf8",
		);
		expect(previewMedia).toContain('"momo-media://stream/"');
		expect(previewMedia).toContain('"http://momo-media.localhost/stream/"');
		expect(previewMedia).toContain('Some("momo-media")');
		expect(previewMedia).toContain('"momo-media.localhost"');
		expect(previewMedia).toContain('register_asynchronous_uri_scheme_protocol("momo-media"');

		const previewProtoTests = fs.readFileSync(
			path.join(root, "native/momo/crates/tauri-shell/src/preview_protocol/tests.rs"),
			"utf8",
		);
		expect(previewProtoTests).toContain('"url=momo-media", "url=momo-mediB"');

		const deepLink = fs.readFileSync(path.join(root, "src/renderer/web/deep-link.ts"), "utf8");
		expect(deepLink).toContain('if (parsed.protocol !== "momo:") return null;');

		const afterPack = fs.readFileSync(path.join(root, "scripts/after-pack.cjs"), "utf8");
		expect(afterPack).toContain('if (!schemes.includes("momo"))');
		expect(afterPack).toContain("registers no momo:// scheme");

		const tauriSmoke = fs.readFileSync(path.join(root, "scripts/tauri-native-smoke.ts"), "utf8");
		expect(tauriSmoke).toContain("<key>CFBundleURLSchemes</key><array><string>momo</string></array>");

		const releaseYml = fs.readFileSync(path.join(root, ".github/workflows/release.yml"), "utf8");
		expect(releaseYml).toContain("grep -Fx momo");

		const guardTs = fs.readFileSync(path.join(root, "scripts/shell-move/guard.ts"), "utf8");
		expect(guardTs).toContain("HKCU\\\\Software\\\\Classes\\\\momo");

		// External stock `omp` adapter code remains untouched
		const ompRuntime = fs.readFileSync(path.join(root, "src/main/omp-runtime.ts"), "utf8");
		expect(ompRuntime).toContain('"@oh-my-pi/pi-coding-agent"');
		expect(ompRuntime).toContain('"omp --mode rpc-ui"');
		expect(ompRuntime).toContain("omp://rpc.md");
		expect(ompRuntime).toContain("MOMO_HEADLESS");

		// Verify passes cleanly
		const clean = verifyRebrand({ root });
		expect(clean.findings).toEqual([]);
		expect(clean.ok).toBe(true);

		// Verify catches any un-migrated bare media registration or deep-link protocol check
		writeFixtureFiles(root, {
			"src/main/media-stream.ts": 'export const MEDIA_SCHEME = "omp-media";\n',
			"src/renderer/web/deep-link.ts": 'if (parsed.protocol !== "omp:") return null;\n',
		});
		const leaked = verifyRebrand({ root });
		expect(leaked.ok).toBe(false);
		const schemeFindings = leaked.findings.filter(f => f.category === "stray-scheme-or-protocol");
		expect(schemeFindings.map(f => f.file).sort()).toEqual([
			"src/main/media-stream.ts",
			"src/renderer/web/deep-link.ts",
		]);
	});

	it("[R2-P1-3] cleans retired shell-batch-checks & verified compat assertions in TS and Rust tests", () => {
		const root = buildRealisticFixture();
		writeFixtureFiles(root, {
			"scripts/shell-move/shell-move.test.ts": [
				'import lastElectron from "../../native/ompdesk/crates/shell/last-electron.json";',
				'import { TEST_GUID, TEST_SHORTCUT } from "./constants";',
				'for (const tag of ["v0.127.0", "v0.128.0", lastElectron.tag]) {}',
				'await expect(import("./constants")).rejects.toThrow("Unsupported released Electron baseline");',
				"\t\t// Every job of the subset runs both modes against a setup the job downloaded, never one it built under a test identity.",
				'\t\tconst workflow = read(".github/workflows/shell-batch-checks.yml");',
				'\t\texpect(workflow).toContain("mode: [installer, feed]");',
				"\t\texpect(workflow).toContain(\"only == 'win-update-real'\");",
				"",
			].join("\n"),
			"scripts/ci-run.ts": [
				"const WORKFLOWS = {",
				"\tci: () => false,",
				'\t"shell-batch-checks": () => true,',
				"\tformal: () => false,",
				"};",
				"",
			].join("\n"),
			"src/main/ci-queue.test.ts": [
				"\t\texpect(found).toEqual([",
				'\t\t\t"ci.yml:mac",',
				'\t\t\t"flake-probe.yml:probe",',
				'\t\t\t"shell-batch-checks.yml:keychain",',
				'\t\t\t"shell-batch-checks.yml:tauri-native",',
				"\t\t]);",
				'\tit("keeps distinct shell gates on one ref in separate groups and compares their own receipts for reuse", () => {',
				'\t\tconst shell = workflows.get("shell-batch-checks.yml") as Workflow;',
				"\t\tvoid shell;",
				"\t});",
				"",
				'\texpect(run(["shell-batch-checks", "--ref", "unlisted"]).status).toBe(0);',
				'\texpect(run(["shell-batch-checks.yml", "--ref", "main"]).status).toBe(0);',
				"",
			].join("\n"),
			"native/ompdesk/crates/core/src/tools/omp/tests.rs": [
				'const TESTED: &str = "18.22.2";',
				"use super::compat::{self, Fetched};",
				"struct Set {",
				"    latest: String,",
				"}",
				"struct World {",
				"    compat_reads: Cell<u32>,",
				"}",
				"fn strings(list: &[&str]) -> Vec<String> {",
				"    list.iter().map(|s| (*s).to_owned()).collect()",
				"}",
				"",
				'assert_eq!(held_of(&newer.state()), Some(held("18.9.0-canary.3", "verifying")));',
				"",
				"// ---- OmpUpdater and the verified list ----",
				"#[test]",
				"fn an_unverified_omp_is_held_verifying_and_each_check_says_so() {}",
				"",
				"// ---- The hold notice (omp-hold-notice.test.ts) ----",
				"#[test]",
				"fn a_failed_hold_is_told_once_then_after_a_day_then_never() {}",
				"",
				"#[test]",
				"fn a_failed_hold_a_pass_finds_is_told_once_through_main() {",
				"    // retired compat holding test",
				"}",
				"",
				"// ---- OmpCompatSource ----",
				'const VECTORS: &str = include_str!("../../../../../../../src/shared/omp-compat-vectors.json");',
				"",
			].join("\n"),
		});

		applyRebrand(root);

		const shellMoveTest = fs.readFileSync(path.join(root, "scripts/shell-move/shell-move.test.ts"), "utf8");
		expect(shellMoveTest).not.toContain("shell-batch-checks.yml");
		expect(shellMoveTest).not.toContain("last-electron.json");

		const ciRun = fs.readFileSync(path.join(root, "scripts/ci-run.ts"), "utf8");
		expect(ciRun).not.toContain("shell-batch-checks");

		const ciQueueTest = fs.readFileSync(path.join(root, "src/main/ci-queue.test.ts"), "utf8");
		expect(ciQueueTest).not.toContain("shell-batch-checks");
		expect(ciQueueTest).toContain('"ci.yml:mac"');
		expect(ciQueueTest).toContain('"flake-probe.yml:probe"');
		expect(ciQueueTest).toContain('run(["ci", "--ref", "unlisted", "-f", "mac=true"])');

		const ompTests = fs.readFileSync(path.join(root, "native/momo/crates/core/src/tools/omp/tests.rs"), "utf8");
		expect(ompTests).not.toContain("an_unverified_omp_is_held_verifying_and_each_check_says_so");
		expect(ompTests).not.toContain("a_failed_hold_a_pass_finds_is_told_once_through_main");
		expect(ompTests).not.toContain("OmpCompatSource");
		expect(ompTests).toContain('const TESTED: &str = "18.9.0";');
		expect(ompTests).toContain('Some(held("18.9.0-canary.3", "untested-major"))');
		expect(ompTests).toContain("fn an_untested_minor_in_the_same_major_is_held_and_not_installed_unasked()");
		expect(ompTests).toContain("fn a_failed_hold_is_told_once_then_after_a_day_then_never()");

		const second = applyRebrand(root);
		expect(second.summary.filesToEdit).toBe(0);
		expect(verifyRebrand({ root }).ok).toBe(true);
	});

	it("[R2-P1-15] pins transformed unattended auto-update path strictly to exact tested_omp", () => {
		const root = buildRealisticFixture();
		const syntheticPreRebrandModRs = [
			"//! Omp updater (`compat.rs`) and `compat.rs`.",
			"mod compat;",
			"mod hold;",
			"",
			"use compat::{Entry, Fetched};",
			"use hold::Hold;",
			"",
			"pub trait Deps {",
			"    /// One read of the verified list's address.",
			"    fn fetch_compat(&self, tools: &Rc<Tools>) -> LocalFuture<Fetched>;",
			"}",
			"",
			"impl Deps for Real {",
			"    fn fetch_compat(&self, tools: &Rc<Tools>) -> LocalFuture<Fetched> {",
			"        let tools = Rc::clone(tools);",
			"        Box::pin(async move { compat::fetch(&tools).await })",
			"    }",
			"",
			"}",
			"",
			"pub struct Part {",
			"    compat: compat::Source,",
			"}",
			"",
			"impl Default for Part {",
			"    fn default() -> Part {",
			"        Part {",
			"            compat: compat::Source::default(),",
			"        }",
			"    }",
			"}",
			"",
			"/// When this computer first saw `version` held for verification (`firstSeen`, the pref `ompHeldSeen`).",
			"fn first_seen(tools: &Tools, version: &str) -> String {",
			"    let _ = (tools, version);",
			"    String::new()",
			"}",
			"",
			"/// `#withinTested`: `version`'s major is known and at most the tested omp's.",
			"fn within_tested(tools: &Tools, version: &str) -> bool {",
			"    let _ = (tools, version);",
			"    true",
			"}",
			"",
			"async fn check(tools: &Rc<Tools>) {",
			"    let entry: Option<Entry> = if follow(tools) {",
			"        None",
			"    } else {",
			"        None",
			"    };",
			"    let checked_at = tools.clock.now_ms();",
			"    let verified = entry.as_ref().map(|entry| entry.verified.clone());",
			"    let followed = entry",
			"        .as_ref()",
			"        .and_then(|e| e.verified.last().cloned());",
			"    let held = match &entry {",
			"        Some(_) => None,",
			"        None => (!within_tested(tools, &latest)).then(|| Hold {",
			"            version: latest.clone(),",
			'            reason: "untested-major",',
			"            since: None,",
			"        }),",
			"    };",
			"    let mut checked = json!({",
			'        "path": path(tools, trigger),',
			'        "installed": installed,',
			'        "latest": latest,',
			'        "tested": tested,',
			"    });",
			"    if let Some(entry) = &entry {",
			'        checked["verified"] = json!(entry.verified.last());',
			"    }",
			"    if entry.is_none() {",
			'        line["tested"] = json!(tested);',
			"    }",
			"    let mut target = if entry.is_some() && !asked() {",
			"        followed.unwrap_or_else(|| installed.clone())",
			"    } else {",
			"        deps",
			"            .newest_within(tools, 19)",
			"            .await",
			"            .ok()",
			"            .flatten()",
			"            .unwrap_or_else(|| installed.clone());",
			"    }",
			"    }",
			"}",
			"",
		].join("\n");
		writeFixtureFiles(root, {
			"native/ompdesk/crates/core/src/tools/omp/mod.rs": syntheticPreRebrandModRs,
		});

		applyRebrand(root);

		const transformed = fs.readFileSync(path.join(root, "native/momo/crates/core/src/tools/omp/mod.rs"), "utf8");
		expect(transformed).not.toContain("mod compat;");
		expect(transformed).not.toContain("fetch_compat");
		expect(transformed).not.toContain("fn within_tested(");
		expect(transformed).not.toContain("deps\n            .newest_within");
		expect(transformed).toContain(
			"/// `isExactVersion`: `^(0|[1-9]\\d{0,5})\\.(0|[1-9]\\d{0,5})\\.(0|[1-9]\\d{0,5})$`.",
		);
		expect(transformed).toContain("fn pinned_target(installed: &str, latest: &str, tested: &str) -> Option<String>");
		expect(transformed).toContain("let pinned = pinned_target(&installed, &latest, &tested);");
		expect(transformed).toContain(
			"let held = (is_newer(&latest, &installed) && pinned.as_deref() != Some(&latest)).then(|| Hold {",
		);
		expect(transformed).toContain(
			"let target = if asked() {\n        latest.clone()\n    } else {\n        pinned.unwrap_or_else(|| installed.clone())\n    };",
		);

		// Idempotent on second apply and clean under verify.
		expect(applyRebrand(root).summary.filesToEdit).toBe(0);
		expect(verifyRebrand({ root }).ok).toBe(true);
	});

	it("[R2-P2-1] transforms tauri-shell/src/entry.rs LINK_SCHEME from omp to momo and catches un-migrated guards", () => {
		const root = buildRealisticFixture();
		const syntheticPreRebrandEntryRs = [
			"/// The app's custom URL scheme (`omp://`).",
			'const LINK_SCHEME: &str = "omp";',
			"",
			"pub fn parse(url: &str) -> Option<Link> {",
			"    let parsed = url::Url::parse(url).ok()?;",
			"    if parsed.scheme() != LINK_SCHEME {",
			"        return None;",
			"    }",
			"    Some(Link::Show)",
			"}",
			"",
			"#[test]",
			"fn parses_new_link() {",
			'    assert!(parse("omp://new").is_some());',
			"}",
			"",
		].join("\n");
		writeFixtureFiles(root, {
			"native/ompdesk/crates/tauri-shell/src/entry.rs": syntheticPreRebrandEntryRs,
		});

		applyRebrand(root);

		const entryRs = fs.readFileSync(path.join(root, "native/momo/crates/tauri-shell/src/entry.rs"), "utf8");
		expect(entryRs).toContain('const LINK_SCHEME: &str = "momo";');
		expect(entryRs).not.toContain('const LINK_SCHEME: &str = "omp";');
		expect(entryRs).toContain("if parsed.scheme() != LINK_SCHEME");
		expect(entryRs).toContain('"momo://new"');
		expect(verifyRebrand({ root }).ok).toBe(true);

		// verify.ts catches an un-migrated LINK_SCHEME or scheme check
		writeFixtureFiles(root, {
			"native/momo/crates/tauri-shell/src/entry.rs": 'const LINK_SCHEME: &str = "omp";\n',
		});
		const leaked = verifyRebrand({ root });
		expect(leaked.ok).toBe(false);
		expect(
			leaked.findings.some(
				f => f.category === "stray-scheme-or-protocol" && f.file === "native/momo/crates/tauri-shell/src/entry.rs",
			),
		).toBe(true);
	});

	it("[R2-P1-10] skips symlinks pointing outside a temp repo and never modifies outside targets", () => {
		const outsideDir = makeTempDir("rebrand-momo-outside-");
		const outsideFile = path.join(outsideDir, "secret.ts");
		const originalOutside = 'export const SECRET = "OMPdesk outside target";\n';
		fs.writeFileSync(outsideFile, originalOutside, "utf8");

		// 1. Git mode: untracked file symlink + directory symlink/junction pointing outside repo
		const gitRepo = buildRealisticFixture();
		execFileSync("git", ["init", "-q"], { cwd: gitRepo });
		execFileSync("git", ["config", "core.autocrlf", "false"], { cwd: gitRepo });
		execFileSync("git", ["config", "user.email", "test@example.com"], { cwd: gitRepo });
		execFileSync("git", ["config", "user.name", "Test"], { cwd: gitRepo });
		execFileSync("git", ["add", "-A"], { cwd: gitRepo });
		execFileSync("git", ["commit", "-q", "-m", "initial"], { cwd: gitRepo });

		const linkFile = path.join(gitRepo, "src/main/escaped-link.ts");
		fs.mkdirSync(path.dirname(linkFile), { recursive: true });
		let createdFileSymlink = false;
		try {
			fs.symlinkSync(outsideFile, linkFile, "file");
			createdFileSymlink = true;
		} catch (error) {
			if ((error as NodeJS.ErrnoException).code !== "EPERM") throw error;
		}
		const linkDir = path.join(gitRepo, "src/main/escaped-dir");
		fs.symlinkSync(outsideDir, linkDir, process.platform === "win32" ? "junction" : "dir");

		const gitPlan = planRebrand(gitRepo);
		expect(gitPlan.discoveryMethod).toBe("git");
		expect(gitPlan.edits.some(e => e.sourcePath.includes("escaped-"))).toBe(false);

		applyRebrand(gitRepo);
		expect(fs.readFileSync(outsideFile, "utf8")).toBe(originalOutside);
		if (createdFileSymlink) {
			expect(fs.lstatSync(linkFile).isSymbolicLink()).toBe(true);
		}
		expect(fs.lstatSync(linkDir).isSymbolicLink()).toBe(true);

		// 2. Non-git (fs walk) mode: skips symlinks and never touches outside targets
		const fsRepo = buildRealisticFixture();
		const fsLinkDir = path.join(fsRepo, "src/main/escaped-dir");
		fs.mkdirSync(path.dirname(fsLinkDir), { recursive: true });
		fs.symlinkSync(outsideDir, fsLinkDir, process.platform === "win32" ? "junction" : "dir");
		if (createdFileSymlink) {
			fs.symlinkSync(outsideFile, path.join(fsRepo, "src/main/escaped-link.ts"), "file");
		}
		applyRebrand(fsRepo);
		expect(fs.readFileSync(outsideFile, "utf8")).toBe(originalOutside);

		// 3. Direct boundary guard refuses traversal and symlinked deletion/write targets
		const canonicalRepo = fs.realpathSync(fsRepo);
		expect(() => assertSafeRepoTarget(canonicalRepo, "../outside.ts", "write")).toThrow(/outside repository root/i);
		expect(() => assertSafeRepoTarget(canonicalRepo, "src/main/escaped-dir/secret.ts", "write")).toThrow(
			/through symlink/i,
		);

		// 4. Replacing a PATH_DELETIONS target with a symlink outside the repo is refused without deleting outside target
		const poisonRepo = makeTempDir("rebrand-momo-poison-");
		const poisonLink = path.join(poisonRepo, "src/shared/omp-compat.ts");
		fs.mkdirSync(path.dirname(poisonLink), { recursive: true });
		if (createdFileSymlink) {
			fs.symlinkSync(outsideFile, poisonLink, "file");
			expect(() => applyRebrand(poisonRepo)).toThrow(/through symlink/i);
			expect(fs.readFileSync(outsideFile, "utf8")).toBe(originalOutside);
		} else {
			const poisonDirLink = path.join(poisonRepo, "src/main/update-release.fixtures/v0.131.0");
			fs.mkdirSync(path.dirname(poisonDirLink), { recursive: true });
			fs.symlinkSync(outsideDir, poisonDirLink, "junction");
			expect(() => applyRebrand(poisonRepo)).toThrow(/through symlink/i);
			expect(fs.readFileSync(outsideFile, "utf8")).toBe(originalOutside);
		}
	});
});
